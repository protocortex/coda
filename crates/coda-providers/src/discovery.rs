// SPDX-License-Identifier: Apache-2.0

//! Query the CLI control channels without starting a conversation.

use crate::{claude_session::allowlisted_with, detect::DEFAULT_PROBE_TIMEOUT};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path, process::Stdio};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

const MAX_RESPONSE: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
pub enum Protocol {
    Claude,
    Codex,
}

/// Return only usable model IDs. Child output can contain account information.
pub async fn models(
    binary: &Path,
    protocol: Protocol,
    passthrough: &[String],
) -> Option<Vec<String>> {
    tokio::time::timeout(DEFAULT_PROBE_TIMEOUT, query(binary, protocol, passthrough))
        .await
        .ok()
        .flatten()
}

async fn query(binary: &Path, protocol: Protocol, passthrough: &[String]) -> Option<Vec<String>> {
    let env: Vec<_> = std::env::vars_os().collect();
    let (args, init): (&[&str], Value) = match protocol {
        Protocol::Claude => (
            &[
                "-p",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
                "--strict-mcp-config",
                "--setting-sources",
                "",
                "--disable-slash-commands",
                "--no-session-persistence",
            ],
            json!({"type":"control_request","request_id":"models","request":{"subtype":"initialize"}}),
        ),
        Protocol::Codex => (
            &["app-server"],
            json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"coda","version":env!("CARGO_PKG_VERSION")}}}),
        ),
    };
    let mut child = Command::new(binary)
        .args(args)
        .env_clear()
        .envs(allowlisted_with(&env, passthrough))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut input = child.stdin.take()?;
    let mut lines = BufReader::new(child.stdout.take()?.take(MAX_RESPONSE)).lines();
    input.write_all(format!("{init}\n").as_bytes()).await.ok()?;
    let mut ids = BTreeSet::new();
    let mut id = 1;
    while let Some(line) = lines.next_line().await.ok()? {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let (entries, cursor) = match protocol {
            Protocol::Claude => {
                if msg["type"] != "control_response" || msg["response"]["request_id"] != "models" {
                    continue;
                }
                (&msg["response"]["response"]["models"], None)
            }
            Protocol::Codex => {
                if msg["id"] != id || msg.get("method").is_some() {
                    continue;
                }
                let result = msg.get("result")?;
                if id == 1 {
                    input
                        .write_all(b"{\"method\":\"initialized\"}\n")
                        .await
                        .ok()?;
                    (&Value::Null, None)
                } else {
                    (&result["data"], result["nextCursor"].as_str())
                }
            }
        };
        if id != 1 || matches!(protocol, Protocol::Claude) {
            for item in entries.as_array()? {
                if item["hidden"] == true {
                    continue;
                }
                if let Some(name) = ["value", "model", "id"]
                    .iter()
                    .find_map(|field| item[*field].as_str())
                {
                    if !name.is_empty()
                        && !name.starts_with('-')
                        && !name.contains(|c: char| c.is_control() || c.is_whitespace())
                    {
                        ids.insert(name.to_owned());
                    }
                }
            }
            if cursor.is_none_or(str::is_empty) {
                break;
            }
        }
        id += 1;
        let request = json!({"id":id,"method":"model/list","params":{"cursor":cursor}});
        input
            .write_all(format!("{request}\n").as_bytes())
            .await
            .ok()?;
    }
    let _ = child.kill().await;
    (!ids.is_empty()).then(|| ids.into_iter().collect())
}
