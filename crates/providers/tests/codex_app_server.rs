// SPDX-License-Identifier: Apache-2.0

//! The Codex app-server adapter driven against the scripted `fake-codex` WebSocket mode.
//! The wire shapes are SYNTHETIC: written from the documented method names, not recorded.
#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use coda_protocol::events::{AccountBilling, Event, ToolCallStatus};
use coda_protocol::types::{
    ContextFill, PermissionDecision, RequestId, SessionId, TokenUsage, TurnId,
};
use coda_providers::account::{Account, AccountStatus};
use coda_providers::claude_session::{CancelHandle, ENV_ALLOWLIST, TurnOutcome};
use coda_providers::codex_app_server::{AppServerError, AppServerSpec, CodexAppServerSession};
use coda_providers::codex_exec::SandboxMode;
use coda_providers::gate::PermissionGate;
use coda_providers::steer::SteerHandle;
use coda_providers::tool_request::{Tool, ToolRequest};
use serde_json::{Value, json};

const TURN_TIMEOUT: Duration = Duration::from_secs(30);
const GONE_TIMEOUT: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const CONTROL_FILE: &str = "fake-codex-control.json";
const REPORT_FILE: &str = "report.json";
const PID_FILE: &str = "grandchild.pid";
const UNIX_SOCKET_PATH_LIMIT: usize = 104;
/// Set by the LLVM profiling runtime inside a coverage-instrumented child on Linux, not by the
/// adapter.
const COVERAGE_RUNTIME_ENV: &[&str] = &["__LLVM_PROFILE_RT_INIT_ONCE"];

struct FixedGate {
    decision: PermissionDecision,
    seen: Mutex<Vec<ToolRequest>>,
}

impl FixedGate {
    fn new(decision: PermissionDecision) -> Self {
        Self {
            decision,
            seen: Mutex::new(Vec::new()),
        }
    }
}

impl PermissionGate for FixedGate {
    fn request(&self, request: &ToolRequest) -> impl Future<Output = PermissionDecision> + Send {
        self.seen.lock().unwrap().push(request.clone());
        std::future::ready(self.decision)
    }
}

/// Holds the decision until the fake reports `key`, proving the adapter kept reading meanwhile.
struct WaitForReportGate {
    report: PathBuf,
    key: &'static str,
}

impl PermissionGate for WaitForReportGate {
    fn request(&self, _request: &ToolRequest) -> impl Future<Output = PermissionDecision> + Send {
        let (report, key) = (self.report.clone(), self.key);
        async move {
            let deadline = tokio::time::Instant::now() + GONE_TIMEOUT;
            while tokio::time::Instant::now() < deadline {
                let seen = fs::read_to_string(&report)
                    .ok()
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .is_some_and(|value| value[key] == true);
                if seen {
                    return PermissionDecision::AllowOnce;
                }
                tokio::time::sleep(POLL_INTERVAL).await;
            }
            PermissionDecision::Deny
        }
    }
}

/// Never answers, like a user who walked away.
struct PendingGate;

impl PermissionGate for PendingGate {
    fn request(&self, _request: &ToolRequest) -> impl Future<Output = PermissionDecision> + Send {
        std::future::pending()
    }
}

struct Fixture {
    cwd: tempfile::TempDir,
}

impl Fixture {
    fn new(control: &Value) -> Self {
        let fixture = Self {
            cwd: tempfile::tempdir().unwrap(),
        };
        let mut control = control.clone();
        control["report_path"] = json!(fixture.cwd.path().join(REPORT_FILE));
        control["pid_path"] = json!(fixture.cwd.path().join(PID_FILE));
        fs::write(fixture.cwd.path().join(CONTROL_FILE), control.to_string()).unwrap();
        fixture
    }

    fn spec(&self, verified: &[&str], parent_env: &[(&str, &str)]) -> AppServerSpec {
        AppServerSpec {
            selection: coda_providers::backend::Selection::default(),
            binary: coda_testkit::paths::fake_codex_path().unwrap(),
            cwd: self.cwd.path().to_path_buf(),
            session_id: SessionId::new("s-1"),
            sandbox: SandboxMode::default(),
            ephemeral: true,
            resume_thread: None,
            verified_versions: verified.iter().map(|v| (*v).to_owned()).collect(),
            parent_env: parent_env
                .iter()
                .map(|(k, v)| (OsString::from(k), OsString::from(v)))
                .collect(),
        }
    }

    async fn start_persisted(&self, resume: &str) -> Result<CodexAppServerSession, AppServerError> {
        let mut spec = self.spec(&["0.0.0-fake"], &[]);
        spec.ephemeral = false;
        spec.resume_thread = Some(resume.to_owned());
        tokio::time::timeout(TURN_TIMEOUT, CodexAppServerSession::start(spec, None))
            .await
            .expect("start did not finish in time")
    }

    async fn session(&self) -> CodexAppServerSession {
        self.start(&["0.0.0-fake"], &[]).await.unwrap()
    }

    async fn start(
        &self,
        verified: &[&str],
        parent_env: &[(&str, &str)],
    ) -> Result<CodexAppServerSession, AppServerError> {
        let start = CodexAppServerSession::start(self.spec(verified, parent_env), None);
        tokio::time::timeout(TURN_TIMEOUT, start)
            .await
            .expect("start did not finish in time")
    }

    fn report(&self) -> Value {
        let raw = fs::read_to_string(self.cwd.path().join(REPORT_FILE)).unwrap();
        serde_json::from_str(&raw).unwrap()
    }

    fn pid(&self, from_report: bool) -> rustix::process::Pid {
        let raw = if from_report {
            self.report()["pid"].to_string()
        } else {
            fs::read_to_string(self.cwd.path().join(PID_FILE)).unwrap()
        };
        rustix::process::Pid::from_raw(raw.trim().parse().unwrap()).unwrap()
    }
}

async fn try_turn(
    session: &mut CodexAppServerSession,
    gate: &FixedGate,
    text: &str,
) -> (Result<TurnOutcome, AppServerError>, Vec<Event>) {
    let mut events = Vec::new();
    let result = tokio::time::timeout(
        TURN_TIMEOUT,
        session.run_turn(&TurnId::new("t-1"), text, gate, &mut |e| events.push(e)),
    )
    .await
    .expect("turn did not finish in time");
    (result, events)
}

async fn turn(session: &mut CodexAppServerSession, text: &str) -> (TurnOutcome, Vec<Event>) {
    let gate = FixedGate::new(PermissionDecision::Deny);
    let (result, events) = try_turn(session, &gate, text).await;
    (result.unwrap(), events)
}

fn is_deltas(events: &[Event], expected: &str) -> bool {
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            Event::StreamDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    text == expected
}

async fn assert_gone_soon(pid: rustix::process::Pid) {
    let deadline = tokio::time::Instant::now() + GONE_TIMEOUT;
    while rustix::process::test_kill_process(pid).is_ok() {
        assert!(tokio::time::Instant::now() < deadline, "{pid:?} is alive");
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

#[tokio::test]
async fn a_turn_maps_app_server_notifications_to_coda_events() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;

    // Act
    let (outcome, events) = turn(&mut session, "say hi").await;

    // Assert
    let (session_id, turn_id) = (SessionId::new("s-1"), TurnId::new("t-1"));
    assert_eq!(outcome, TurnOutcome::Completed { is_error: false });
    assert_eq!(
        events,
        vec![
            Event::StreamDelta {
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                text: "working on it".to_owned(),
            },
            Event::Usage {
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                usage: TokenUsage {
                    input_tokens: 120,
                    output_tokens: 30,
                    cache_read_tokens: 100,
                    cache_write_tokens: 0,
                },
                context: Some(ContextFill {
                    used_tokens: 120,
                    window_tokens: 258_400,
                }),
            },
            Event::Result {
                session_id,
                turn_id,
                is_error: false
            },
        ]
    );
    let params = &fixture.report()["thread_start"];
    assert_eq!(params["sandbox"], "read-only");
    assert_eq!(params["ephemeral"], true);
    assert_eq!(params["cwd"], json!(fixture.cwd.path()));
}

#[tokio::test]
async fn a_declined_command_approval_answers_decline_and_the_turn_reports_it() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;
    let gate = FixedGate::new(PermissionDecision::Deny);

    // Act
    let (result, events) = try_turn(&mut session, &gate, "approve-command").await;

    // Assert
    assert_eq!(result.unwrap(), TurnOutcome::Completed { is_error: false });
    assert_eq!(
        fixture.report()["approval_response"],
        json!({"decision": "decline"})
    );
    assert!(events.contains(&Event::Deny {
        session_id: SessionId::new("s-1"),
        request_id: RequestId::new("approval-1"),
        tool: "bash".to_owned(),
    }));
    let seen = gate.seen.lock().unwrap();
    assert_eq!(seen[0].tool, Tool::Bash);
    assert_eq!(seen[0].command.as_deref(), Some("rm -rf build"));
}

#[tokio::test]
async fn the_reason_codex_gives_for_an_approval_reaches_the_gate() {
    // Arrange
    let fixture = Fixture::new(&json!({"reason": "May I remove the build directory?"}));
    let mut session = fixture.session().await;
    let gate = FixedGate::new(PermissionDecision::Deny);

    // Act
    try_turn(&mut session, &gate, "approve-command")
        .await
        .0
        .unwrap();

    // Assert
    let seen = gate.seen.lock().unwrap();
    assert_eq!(
        seen[0].reason.as_deref(),
        Some("May I remove the build directory?")
    );
}

/// Denies one command approval that offered `offered`; returns the answer the server saw.
async fn denial_answer(offered: Value) -> Value {
    let fixture = Fixture::new(&json!({"available_decisions": offered}));
    let mut session = fixture.session().await;
    let gate = FixedGate::new(PermissionDecision::Deny);
    let (result, _) = try_turn(&mut session, &gate, "approve-command").await;
    assert_eq!(result.unwrap(), TurnOutcome::Completed { is_error: false });
    fixture.report()["approval_response"].clone()
}

#[tokio::test]
async fn a_denial_declines_when_decline_is_offered() {
    // Arrange
    let offered = json!(["accept", "decline", "cancel"]);

    // Act
    let answer = denial_answer(offered).await;

    // Assert
    assert_eq!(answer, json!({"decision": "decline"}));
}

#[tokio::test]
async fn a_denial_cancels_when_decline_is_not_offered() {
    // Arrange
    let offered = json!(["accept", {"acceptWithExecpolicyAmendment": {}}, "cancel"]);

    // Act
    let answer = denial_answer(offered).await;

    // Assert
    assert_eq!(answer, json!({"decision": "cancel"}));
}

/// Denies one approval whose `availableDecisions` is `field`; returns the fake's report.
async fn report_after_denial_with(field: Value) -> Value {
    let fixture = Fixture::new(&json!({"available_decisions": field}));
    let mut session = fixture.session().await;
    let gate = FixedGate::new(PermissionDecision::Deny);
    let (result, _) = try_turn(&mut session, &gate, "approve-command").await;
    assert_eq!(result.unwrap(), TurnOutcome::Completed { is_error: true });
    fixture.report()
}

#[tokio::test]
async fn a_decision_list_that_is_a_string_interrupts_the_turn() {
    // Arrange
    let field = json!("decline");

    // Act
    let report = report_after_denial_with(field).await;

    // Assert
    assert!(report.get("approval_response").is_none());
    assert_eq!(report["interrupt_params"]["turnId"], "turn-1");
}

#[tokio::test]
async fn a_decision_list_that_is_an_object_or_a_number_interrupts_the_turn() {
    for field in [json!({"decline": true}), json!(7), Value::Null] {
        // Arrange and Act
        let report = report_after_denial_with(field).await;

        // Assert
        assert!(report.get("approval_response").is_none());
        assert!(report["interrupt_params"].is_object());
    }
}

#[tokio::test]
async fn a_cancel_answer_the_server_never_follows_up_ends_the_turn_after_the_timeout() {
    // Arrange
    let fixture =
        Fixture::new(&json!({"available_decisions": ["cancel"], "hang_after_cancel": true}));
    let mut session = fixture.session().await;
    let gate = FixedGate::new(PermissionDecision::Deny);

    // Act
    let (result, events) = try_turn(&mut session, &gate, "approve-command").await;

    // Assert
    assert_eq!(result.unwrap(), TurnOutcome::Completed { is_error: true });
    assert!(matches!(
        events.last(),
        Some(Event::Result { is_error: true, .. })
    ));
    assert_gone_soon(fixture.pid(true)).await;
    assert_eq!(session.pid(), None);
}

#[tokio::test]
async fn a_denial_with_nothing_to_decline_with_interrupts_the_turn() {
    // Arrange
    let fixture = Fixture::new(&json!({"available_decisions": ["accept"]}));
    let mut session = fixture.session().await;
    let gate = FixedGate::new(PermissionDecision::Deny);

    // Act
    let (result, events) = try_turn(&mut session, &gate, "approve-command").await;

    // Assert
    assert_eq!(result.unwrap(), TurnOutcome::Completed { is_error: true });
    let report = fixture.report();
    assert!(report.get("approval_response").is_none());
    assert_eq!(report["interrupt_params"]["turnId"], "turn-1");
    assert!(matches!(
        events.last(),
        Some(Event::Result { is_error: true, .. })
    ));
}

#[tokio::test]
async fn a_server_that_ignores_the_interrupt_is_killed_after_the_timeout() {
    // Arrange
    let fixture = Fixture::new(&json!({"available_decisions": [], "ignore_interrupt": true}));
    let mut session = fixture.session().await;
    let gate = FixedGate::new(PermissionDecision::Deny);

    // Act
    let (result, _) = try_turn(&mut session, &gate, "approve-command").await;

    // Assert
    assert_eq!(result.unwrap(), TurnOutcome::Completed { is_error: true });
    assert_gone_soon(fixture.pid(true)).await;
    assert_eq!(session.pid(), None);
}

#[tokio::test]
async fn an_accepting_gate_still_answers_accept_whatever_is_offered() {
    // Arrange
    let fixture = Fixture::new(&json!({"available_decisions": ["decline", "cancel"]}));
    let mut session = fixture.session().await;
    let gate = FixedGate::new(PermissionDecision::AllowOnce);

    // Act
    let (result, _) = try_turn(&mut session, &gate, "approve-command").await;

    // Assert
    assert_eq!(result.unwrap(), TurnOutcome::Completed { is_error: false });
    assert_eq!(
        fixture.report()["approval_response"],
        json!({"decision": "accept"})
    );
}

#[tokio::test]
async fn an_accepted_file_change_approval_uses_the_synthetic_accept_shape_and_item_paths() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;
    let gate = FixedGate::new(PermissionDecision::AllowOnce);

    // Act
    let (result, events) = try_turn(&mut session, &gate, "approve-file").await;

    // Assert
    assert_eq!(result.unwrap(), TurnOutcome::Completed { is_error: false });
    // SYNTHETIC: the live accept value is not recorded yet.
    assert_eq!(
        fixture.report()["approval_response"],
        json!({"decision": "accept"})
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Approve { tool, .. } if tool == "edit"))
    );
    let seen = gate.seen.lock().unwrap();
    assert_eq!(seen[0].tool, Tool::Edit);
    assert_eq!(
        seen[0].target_paths,
        vec![
            fixture.cwd.path().join("src/a.rs"),
            fixture.cwd.path().join("src/b.rs")
        ]
    );
}

#[tokio::test]
async fn a_non_101_upgrade_response_fails_the_start() {
    // Arrange
    let fixture = Fixture::new(&json!({"upgrade_status": 400}));

    // Act
    let result = fixture.start(&[], &[]).await;

    // Assert
    assert!(matches!(
        result,
        Err(AppServerError::Upgrade { status: 400 })
    ));
}

#[tokio::test]
async fn control_frames_and_fragmented_messages_are_handled() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;

    // Act
    let (ping, _) = turn(&mut session, "ping").await;
    let (fragmented, events) = turn(&mut session, "fragment").await;

    // Assert
    assert_eq!(ping, TurnOutcome::Completed { is_error: false });
    assert_eq!(fixture.report()["pong_seen"], true);
    assert_eq!(fixture.report()["pong_payload"], "hb");
    assert_eq!(fragmented, TurnOutcome::Completed { is_error: false });
    assert!(is_deltas(&events, "fragmented text"));
}

#[tokio::test]
async fn a_close_frame_or_exit_mid_turn_is_a_crash() {
    for (prompt, exit_code) in [("closemid", 0), ("crash", 3)] {
        // Arrange
        let fixture = Fixture::new(&json!({}));
        let mut session = fixture.session().await;

        // Act
        let (outcome, events) = turn(&mut session, prompt).await;

        // Assert
        assert_eq!(
            outcome,
            TurnOutcome::Crashed {
                exit_code: Some(exit_code)
            }
        );
        assert!(matches!(
            events.as_slice(),
            [Event::BackendCrashed {
                exit_code: Some(code),
                will_restart: false,
                detail: Some(_),
                ..
            }] if *code == exit_code
        ));
    }
}

#[tokio::test]
async fn an_oversized_frame_is_refused_and_the_child_stopped() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;
    let gate = FixedGate::new(PermissionDecision::Deny);

    // Act
    let (result, _) = try_turn(&mut session, &gate, "bigframe").await;

    // Assert
    assert!(matches!(result, Err(AppServerError::Protocol(_))));
    assert_gone_soon(fixture.pid(true)).await;
}

#[tokio::test]
async fn a_version_outside_the_allowlist_emits_a_drift_warning() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let verified = fixture.start(&["0.0.0-fake"], &[]).await.unwrap();
    let drifted = fixture.start(&["9.9.9"], &[]).await.unwrap();

    // Act
    let warning = drifted.drift_warning().map(str::to_owned);

    // Assert
    assert_eq!(verified.drift_warning(), None);
    assert_eq!(drifted.server_version(), "0.0.0-fake");
    assert!(warning.unwrap().contains("0.0.0-fake"));
}

#[tokio::test]
async fn the_child_gets_only_allowlisted_environment() {
    // Arrange
    let fixture = Fixture::new(&json!({}));

    // Act
    let session = fixture
        .start(
            &[],
            &[("OPENAI_API_KEY", "canary"), ("HOME", "/tmp/codex-home")],
        )
        .await
        .unwrap();

    // Assert
    let report = fixture.report();
    let names = report["env_names"].as_array().unwrap();
    let unexpected: Vec<&str> = names
        .iter()
        .map(|name| name.as_str().unwrap())
        .filter(|name| !ENV_ALLOWLIST.contains(name) && !COVERAGE_RUNTIME_ENV.contains(name))
        .collect();
    assert!(
        unexpected.is_empty(),
        "unexpected child env: {unexpected:?}"
    );
    assert_eq!(report["home"], "/tmp/codex-home");
    drop(session);
}

#[tokio::test]
async fn the_socket_lives_in_a_private_directory_with_a_short_path() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let session = fixture.session().await;

    // Act
    let socket = session.socket_path();
    let mode = fs::metadata(socket.parent().unwrap())
        .unwrap()
        .permissions()
        .mode();

    // Assert
    assert_eq!(mode & 0o777, 0o700);
    assert!(socket.as_os_str().len() < UNIX_SOCKET_PATH_LIMIT);
    drop(session);
    assert!(!socket.exists());
}

#[tokio::test]
async fn cancelling_kills_the_process_group() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;
    let handle = session.cancel_handle();
    let pid_file = fixture.cwd.path().join(PID_FILE);
    tokio::spawn(async move {
        while !pid_file.exists() {
            tokio::time::sleep(POLL_INTERVAL).await;
        }
        handle.cancel();
    });

    // Act
    let (outcome, events) = turn(&mut session, "grandchild").await;

    // Assert
    assert_eq!(outcome, TurnOutcome::Cancelled);
    assert!(matches!(events.as_slice(), [Event::TurnInterrupted { .. }]));
    assert_gone_soon(fixture.pid(false)).await;
    assert_gone_soon(fixture.pid(true)).await;
    assert_eq!(session.pid(), None);
}

#[tokio::test]
async fn json_that_is_not_an_object_is_ignored() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;

    // Act
    let (outcome, events) = turn(&mut session, "nonobject").await;

    // Assert
    assert_eq!(outcome, TurnOutcome::Completed { is_error: false });
    assert!(is_deltas(&events, "working on it"));
}

#[tokio::test]
async fn an_approval_with_nothing_to_show_is_declined_without_asking_the_gate() {
    for prompt in ["approve-nocmd", "approve-unknown"] {
        // Arrange
        let fixture = Fixture::new(&json!({}));
        let mut session = fixture.session().await;
        let gate = FixedGate::new(PermissionDecision::AllowOnce);

        // Act
        let (result, events) = try_turn(&mut session, &gate, prompt).await;

        // Assert
        assert_eq!(result.unwrap(), TurnOutcome::Completed { is_error: false });
        assert_eq!(
            fixture.report()["approval_response"],
            json!({"decision": "decline"})
        );
        assert!(gate.seen.lock().unwrap().is_empty());
        assert!(events.iter().any(|e| matches!(e, Event::Deny { .. })));
    }
}

#[tokio::test]
async fn a_server_request_that_is_not_an_approval_gets_method_not_found() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;

    // Act
    let (outcome, _) = turn(&mut session, "other-request").await;

    // Assert
    assert_eq!(outcome, TurnOutcome::Completed { is_error: false });
    assert_eq!(fixture.report()["other_response"]["code"], -32601);
}

#[tokio::test]
async fn a_ping_during_a_pending_approval_is_answered() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;
    let gate = WaitForReportGate {
        report: fixture.cwd.path().join(REPORT_FILE),
        key: "pong_during_approval",
    };
    let mut events = Vec::new();

    // Act
    let result = tokio::time::timeout(
        TURN_TIMEOUT,
        session.run_turn(&TurnId::new("t-1"), "approve-heartbeat", &gate, &mut |e| {
            events.push(e);
        }),
    )
    .await
    .expect("turn did not finish in time");

    // Assert
    assert_eq!(result.unwrap(), TurnOutcome::Completed { is_error: false });
    assert_eq!(fixture.report()["pong_during_approval"], true);
    assert_eq!(
        fixture.report()["approval_response"],
        json!({"decision": "accept"})
    );
}

#[tokio::test]
async fn a_close_during_a_pending_approval_ends_the_turn_without_approving() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;
    let mut events = Vec::new();

    // Act
    let result = tokio::time::timeout(
        TURN_TIMEOUT,
        session.run_turn(
            &TurnId::new("t-1"),
            "approve-close",
            &PendingGate,
            &mut |e| {
                events.push(e);
            },
        ),
    )
    .await
    .expect("turn did not finish in time");

    // Assert
    assert_eq!(result.unwrap(), TurnOutcome::Crashed { exit_code: Some(0) });
    assert!(!events.iter().any(|e| matches!(e, Event::Approve { .. })));
    assert_eq!(fixture.report()["close_reply"], true);
}

#[tokio::test]
async fn a_server_close_is_answered_with_a_close_frame() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;

    // Act
    let (outcome, _) = turn(&mut session, "closemid").await;

    // Assert
    assert_eq!(outcome, TurnOutcome::Crashed { exit_code: Some(0) });
    assert_eq!(fixture.report()["close_reply"], true);
}

#[tokio::test]
async fn a_saved_thread_is_resumed_instead_of_started() {
    // Arrange
    let fixture = Fixture::new(&json!({}));

    // Act
    let session = fixture.start_persisted("saved-thread").await.unwrap();

    // Assert
    let report = fixture.report();
    assert!(session.resumed());
    assert_eq!(session.thread_id(), "saved-thread");
    assert_eq!(report["thread_resume"]["threadId"], "saved-thread");
    assert_eq!(report["thread_resume"]["excludeTurns"], true);
    assert_eq!(report["thread_resume"]["sandbox"], "read-only");
    assert_eq!(
        report["thread_resume"]["cwd"],
        fixture.cwd.path().to_string_lossy().as_ref()
    );
    assert!(report["thread_start"].is_null(), "{report}");
}

#[tokio::test]
async fn a_refused_resume_starts_a_new_thread_that_is_kept() {
    // Arrange
    let fixture = Fixture::new(&json!({"reject_resume": true}));

    // Act
    let session = fixture.start_persisted("gone").await.unwrap();

    // Assert
    let report = fixture.report();
    assert!(!session.resumed());
    assert_eq!(session.thread_id(), "fake-thread-1");
    assert_eq!(report["thread_start"]["ephemeral"], false);
}

#[tokio::test]
async fn an_ephemeral_thread_ignores_a_saved_id() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut spec = fixture.spec(&["0.0.0-fake"], &[]);
    spec.resume_thread = Some("saved-thread".to_owned());

    // Act
    let session = CodexAppServerSession::start(spec, None).await.unwrap();

    // Assert
    assert!(!session.resumed());
    assert!(fixture.report()["thread_resume"].is_null());
}

#[tokio::test]
async fn a_thread_start_without_an_id_is_rejected() {
    // Arrange
    let fixture = Fixture::new(&json!({"no_thread_id": true}));

    // Act
    let result = fixture.start(&[], &[]).await;

    // Assert
    assert!(matches!(
        result,
        Err(AppServerError::Rejected {
            method: "thread/start"
        })
    ));
}

#[tokio::test]
async fn a_server_that_exits_before_listening_fails_the_start_quickly() {
    // Arrange
    let fixture = Fixture::new(&json!({"exit_early": true}));

    // Act
    let result = fixture.start(&[], &[]).await;

    // Assert
    // A start that kept waiting for the dead server would end as `StartTimeout`
    // instead, so the error tells the two apart without a tight wall-clock bound.
    assert!(matches!(
        result,
        Err(AppServerError::ExitedEarly { exit_code: Some(5) })
    ));
}

/// Cancels once the fake has received a prompt, so the turn is known to be running.
fn cancel_once_prompted(fixture: &Fixture, handle: CancelHandle) {
    let report = fixture.cwd.path().join(REPORT_FILE);
    tokio::spawn(async move {
        loop {
            let prompted = fs::read_to_string(&report)
                .ok()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                .is_some_and(|value| value["prompts"].is_array());
            if prompted {
                return handle.cancel();
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    });
}

#[tokio::test]
async fn two_turns_run_on_the_same_server() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;
    let pid = session.pid();

    // Act
    let (first, _) = turn(&mut session, "one").await;
    let (second, _) = turn(&mut session, "two").await;

    // Assert
    assert_eq!(first, TurnOutcome::Completed { is_error: false });
    assert_eq!(second, TurnOutcome::Completed { is_error: false });
    assert_eq!(session.pid(), pid);
    assert_eq!(fixture.report()["prompts"], json!(["one", "two"]));
}

#[tokio::test]
async fn a_cancel_interrupts_the_turn_and_the_server_takes_the_next_one() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;
    let pid = session.pid();
    cancel_once_prompted(&fixture, session.cancel_handle());

    // Act
    let (cancelled, events) = turn(&mut session, "stall").await;
    let (next, _) = turn(&mut session, "after").await;

    // Assert
    assert_eq!(cancelled, TurnOutcome::Cancelled);
    assert!(matches!(events.as_slice(), [Event::TurnInterrupted { .. }]));
    assert_eq!(fixture.report()["interrupt_params"]["turnId"], "turn-1");
    assert_eq!(next, TurnOutcome::Completed { is_error: false });
    assert_eq!(session.pid(), pid);
}

fn steer_once_prompted(fixture: &Fixture, handle: SteerHandle) -> tokio::task::JoinHandle<bool> {
    let report = fixture.cwd.path().join(REPORT_FILE);
    tokio::spawn(async move {
        loop {
            let prompted = fs::read_to_string(&report)
                .ok()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                .is_some_and(|value| value["prompts"].is_array());
            if prompted {
                return handle.steer("and use tabs");
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    })
}

#[tokio::test]
async fn a_steer_is_sent_to_the_running_turn_by_its_id() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;
    let steering = steer_once_prompted(&fixture, session.steer_handle());

    // Act
    let (outcome, _) = turn(&mut session, "stall").await;

    // Assert
    assert!(steering.await.unwrap());
    assert_eq!(outcome, TurnOutcome::Completed { is_error: false });
    let sent = &fixture.report()["steer_params"];
    assert_eq!(sent["expectedTurnId"], "turn-1");
    assert_eq!(sent["threadId"], "fake-thread-1");
    assert_eq!(sent["input"][0]["text"], "and use tabs");
}

#[tokio::test]
async fn a_steer_sent_between_turns_is_not_carried_into_the_next_one() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;
    assert!(session.steer_handle().steer("too early"));

    // Act
    let (outcome, _) = turn(&mut session, "plain").await;
    let (after, _) = turn(&mut session, "after").await;

    // Assert
    assert_eq!(outcome, TurnOutcome::Completed { is_error: false });
    assert_eq!(after, TurnOutcome::Completed { is_error: false });
    assert!(fixture.report()["steer_params"].is_null());
}

#[tokio::test]
async fn a_cancel_the_server_ignores_kills_it_after_the_timeout() {
    // Arrange
    let fixture = Fixture::new(&json!({"ignore_interrupt": true}));
    let mut session = fixture.session().await;
    cancel_once_prompted(&fixture, session.cancel_handle());

    // Act
    let (outcome, _) = turn(&mut session, "stall").await;

    // Assert
    assert_eq!(outcome, TurnOutcome::Cancelled);
    assert_gone_soon(fixture.pid(true)).await;
    assert_eq!(session.pid(), None);
}

#[tokio::test]
async fn a_server_that_died_mid_turn_is_reported_and_cannot_take_another_turn() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;

    // Act
    let (outcome, events) = turn(&mut session, "crash").await;
    let reusable = session.is_reusable();

    // Assert
    assert_eq!(outcome, TurnOutcome::Crashed { exit_code: Some(3) });
    assert!(matches!(
        events.as_slice(),
        [Event::BackendCrashed {
            detail: Some(_),
            ..
        }]
    ));
    assert!(!reusable);
}

fn tool_call(status: ToolCallStatus) -> Event {
    Event::ToolCall {
        session_id: SessionId::new("s-1"),
        turn_id: TurnId::new("t-1"),
        id: "item-7".to_owned(),
        name: "Bash".to_owned(),
        summary: Some("ls".to_owned()),
        status,
    }
}

fn tool_calls(events: &[Event]) -> Vec<Event> {
    events
        .iter()
        .filter(|e| matches!(e, Event::ToolCall { .. }))
        .cloned()
        .collect()
}

#[tokio::test]
async fn a_command_sends_a_start_and_a_finish_event() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;

    // Act
    let (_, events) = turn(&mut session, "tool-quick").await;

    // Assert
    assert_eq!(
        tool_calls(&events),
        vec![
            tool_call(ToolCallStatus::Started),
            tool_call(ToolCallStatus::Succeeded)
        ]
    );
}

#[tokio::test]
async fn a_command_that_ends_failed_finishes_as_failed() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;

    // Act
    let (_, events) = turn(&mut session, "tool-error").await;

    // Assert
    assert_eq!(
        tool_calls(&events),
        vec![
            tool_call(ToolCallStatus::Started),
            tool_call(ToolCallStatus::Failed)
        ]
    );
}

fn limit_events(events: &[Event]) -> Vec<&Event> {
    events
        .iter()
        .filter(|e| matches!(e, Event::RateLimit { .. } | Event::UsageLimit { .. }))
        .collect()
}

fn five_hour_snapshot() -> Value {
    json!({"rateLimits": {"primary": {"usedPercent": 62, "windowDurationMins": 300, "resetsAt": 1_794_000_000}}})
}

#[tokio::test]
async fn the_first_turn_reads_the_account_limits_and_reports_them() {
    // Arrange
    let fixture = Fixture::new(&json!({"rate_limits": five_hour_snapshot()}));
    let mut session = fixture.session().await;

    // Act
    let (_, first) = turn(&mut session, "say hi").await;
    let (_, second) = turn(&mut session, "say hi again").await;

    // Assert
    let expected = Event::RateLimit {
        session_id: SessionId::new("s-1"),
        limit: coda_protocol::events::RateLimit {
            status: "allowed".to_owned(),
            window_type: None,
            resets_at: None,
            windows: vec![coda_protocol::events::RateLimitWindow {
                name: "five_hour".to_owned(),
                utilization_bps: 6200,
                resets_at: Some(1_794_000_000),
            }],
            is_using_overage: false,
            overage_status: None,
            overage_resets_at: None,
            overage_disabled_reason: None,
        },
    };
    assert_eq!(limit_events(&first), vec![&expected]);
    assert_eq!(limit_events(&second), Vec::<&Event>::new());
    assert_eq!(fixture.report()["rate_limit_reads"], 1);
}

#[tokio::test]
async fn a_server_that_refuses_the_limits_read_still_runs_the_turn() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;

    // Act
    let (outcome, events) = turn(&mut session, "say hi").await;

    // Assert
    assert_eq!(outcome, TurnOutcome::Completed { is_error: false });
    assert_eq!(limit_events(&events), Vec::<&Event>::new());
    assert_eq!(fixture.report()["rate_limit_reads"], 1);
}

#[tokio::test]
async fn a_rate_limit_update_during_a_turn_is_reported() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;

    // Act
    let (outcome, events) = turn(&mut session, "limit-update").await;

    // Assert
    assert_eq!(outcome, TurnOutcome::Completed { is_error: false });
    let [Event::RateLimit { limit, .. }] = limit_events(&events)[..] else {
        panic!("expected one rate limit event, got {events:?}");
    };
    assert_eq!(limit.windows[0].utilization_bps, 7000);
}

#[tokio::test]
async fn a_turn_that_hits_the_plan_limit_reports_the_window_before_its_result() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;

    // Act
    let (outcome, events) = turn(&mut session, "limit-hit").await;

    // Assert
    assert_eq!(outcome, TurnOutcome::Completed { is_error: true });
    let tail: Vec<&Event> = events.iter().rev().take(3).rev().collect();
    assert!(matches!(tail[0], Event::RateLimit { limit, .. } if limit.status == "rejected"));
    assert_eq!(
        tail[1],
        &Event::UsageLimit {
            session_id: SessionId::new("s-1"),
            turn_id: TurnId::new("t-1"),
            window: coda_protocol::events::UsageWindowKind::SevenDay,
            reset_at: Some(1_794_500_000),
        }
    );
    assert!(matches!(tail[2], Event::Result { is_error: true, .. }));
}

#[tokio::test]
async fn a_plan_limit_error_without_a_snapshot_is_an_unknown_window() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;

    // Act
    let (_, events) = turn(&mut session, "limit-bare").await;

    // Assert
    assert!(events.contains(&Event::UsageLimit {
        session_id: SessionId::new("s-1"),
        turn_id: TurnId::new("t-1"),
        window: coda_protocol::events::UsageWindowKind::Unknown,
        reset_at: None,
    }));
}

#[tokio::test]
async fn a_completed_turn_reports_no_usage_limit() {
    // Arrange
    let fixture = Fixture::new(&json!({"rate_limits": five_hour_snapshot()}));
    let mut session = fixture.session().await;

    // Act
    let (_, events) = turn(&mut session, "say hi").await;

    // Assert
    assert!(!events.iter().any(|e| matches!(e, Event::UsageLimit { .. })));
}

#[tokio::test]
async fn a_turn_that_fails_for_another_reason_reports_no_usage_limit() {
    // Arrange
    let fixture = Fixture::new(&json!({}));
    let mut session = fixture.session().await;

    // Act
    let (outcome, events) = turn(&mut session, "limit-other").await;
    let (_, recovered) = turn(&mut session, "limit-other-recovered").await;

    // Assert
    assert_eq!(outcome, TurnOutcome::Completed { is_error: true });
    assert!(!events.iter().any(|e| matches!(e, Event::UsageLimit { .. })));
    assert!(
        !recovered
            .iter()
            .any(|e| matches!(e, Event::UsageLimit { .. }))
    );
}

fn chatgpt_account() -> Value {
    json!({"account": {"type": "chatgpt", "email": "me@example.com", "planType": "pro"}, "requiresOpenaiAuth": true})
}

fn account_events(events: &[Event]) -> Vec<&Event> {
    events
        .iter()
        .filter(|e| matches!(e, Event::Account { .. }))
        .collect()
}

#[tokio::test]
async fn the_first_turn_reports_how_the_codex_login_is_billed() {
    // Arrange
    let fixture = Fixture::new(&json!({"account": chatgpt_account()}));
    let mut session = fixture.session().await;

    // Act
    let (_, first) = turn(&mut session, "say hi").await;
    let (_, second) = turn(&mut session, "say hi again").await;

    // Assert
    let expected = Event::Account {
        session_id: SessionId::new("s-1"),
        billing: AccountBilling::Subscription,
        plan: Some("pro".to_owned()),
    };
    assert_eq!(account_events(&first), vec![&expected]);
    assert_eq!(account_events(&second), Vec::<&Event>::new());
    assert_eq!(fixture.report()["account_reads"], 1);
    assert_eq!(
        fixture.report()["account_read_params"]["refreshToken"],
        false
    );
}

#[tokio::test]
async fn a_codex_api_key_login_is_reported_as_api_billing() {
    // Arrange
    let fixture = Fixture::new(
        &json!({"account": {"account": {"type": "apiKey"}, "requiresOpenaiAuth": true}}),
    );
    let mut session = fixture.session().await;

    // Act
    let (_, events) = turn(&mut session, "say hi").await;

    // Assert
    assert!(events.contains(&Event::Account {
        session_id: SessionId::new("s-1"),
        billing: AccountBilling::ApiKey,
        plan: None,
    }));
}

#[tokio::test]
async fn a_refused_or_empty_account_read_reports_nothing_and_the_turn_runs() {
    // Arrange
    let refused = Fixture::new(&json!({}));
    let empty = Fixture::new(&json!({"account": {"account": null, "requiresOpenaiAuth": true}}));
    let mut first = refused.session().await;
    let mut second = empty.session().await;

    // Act
    let (outcome, events) = turn(&mut first, "say hi").await;
    let (_, none) = turn(&mut second, "say hi").await;

    // Assert
    assert_eq!(outcome, TurnOutcome::Completed { is_error: false });
    assert_eq!(account_events(&events), Vec::<&Event>::new());
    assert_eq!(account_events(&none), Vec::<&Event>::new());
}

#[tokio::test]
async fn the_account_probe_reads_the_login_and_stops_the_server() {
    // Arrange
    let fixture = Fixture::new(&json!({"account": chatgpt_account()}));

    // Act
    let status = tokio::time::timeout(
        TURN_TIMEOUT,
        coda_providers::codex_app_server::read_account(&fixture.spec(&[], &[])),
    )
    .await
    .expect("the probe did not finish in time")
    .unwrap();

    // Assert
    assert!(matches!(
        status,
        AccountStatus::LoggedIn(Account {
            billing: AccountBilling::Subscription,
            ..
        })
    ));
    assert_eq!(fixture.report()["thread_start"], Value::Null);
    assert_gone_soon(fixture.pid(true)).await;
}

#[tokio::test]
async fn the_account_probe_fails_when_the_server_refuses_the_read() {
    // Arrange
    let fixture = Fixture::new(&json!({}));

    // Act
    let result = tokio::time::timeout(
        TURN_TIMEOUT,
        coda_providers::codex_app_server::read_account(&fixture.spec(&[], &[])),
    )
    .await
    .expect("the probe did not finish in time");

    // Assert
    assert!(matches!(
        result,
        Err(AppServerError::Rejected {
            method: "account/read"
        })
    ));
}
