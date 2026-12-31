// SPDX-License-Identifier: Apache-2.0

//! Merge configured model IDs with the delegated backends' control replies.

use crate::{
    cli::LoginBackend,
    context::{Context, Io},
    daemon_cmd::load_config,
    error::CliError,
    login::locate_binary,
};
use coda_config::config::Config;
use coda_providers::discovery::{Protocol, models};
use std::{collections::BTreeSet, process::ExitCode};

async fn probe(config: &Config, backend: LoginBackend) -> Vec<String> {
    let Some(section) = config.providers.get(backend.key()).filter(|p| p.enabled) else {
        return vec![];
    };
    let owned = config.clone();
    let Ok(Ok(path)) = tokio::task::spawn_blocking(move || locate_binary(backend, &owned)).await
    else {
        return vec![];
    };
    let (protocol, pass) = match backend {
        LoginBackend::ClaudeCode => (Protocol::Claude, section.env_passthrough.as_slice()),
        LoginBackend::Codex => (Protocol::Codex, &[][..]),
    };
    models(&path, protocol, pass).await.unwrap_or_default()
}

pub(crate) async fn catalog(config: &Config) -> Vec<String> {
    let (claude, codex) = tokio::join!(
        probe(config, LoginBackend::ClaudeCode),
        probe(config, LoginBackend::Codex)
    );
    let mut lines = vec![];
    for (key, found) in [
        ("claude_code", claude),
        ("codex", codex),
        ("anthropic", vec![]),
        ("openai_compat", vec![]),
    ] {
        let Some(section) = config.providers.get(key).filter(|p| p.enabled) else {
            continue;
        };
        let mut ids: BTreeSet<_> = found.into_iter().collect();
        ids.extend(section.model.iter().cloned());
        ids.extend(
            config
                .models
                .values()
                .filter(|m| m.provider == key)
                .map(|m| m.model.clone()),
        );
        if ids.is_empty() {
            lines.push(format!("{key} (no model IDs reported)"));
        }
        for id in ids {
            lines.push(format!("{key}:{id}"));
        }
    }
    lines
}

pub async fn list(ctx: &Context, io: &mut Io<'_>) -> Result<ExitCode, CliError> {
    let config = load_config(&ctx.dirs)?;
    let lines = catalog(&config).await;
    if lines.is_empty() {
        writeln!(
            io.out,
            "No providers detected. Configure providers in config.toml."
        )?;
    }
    for line in lines {
        writeln!(io.out, "{}", line.escape_default())?;
    }
    Ok(ExitCode::SUCCESS)
}
