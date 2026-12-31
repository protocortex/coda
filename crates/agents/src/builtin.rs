// SPDX-License-Identifier: Apache-2.0

//! The definitions that ship in the binary. They are parsed
//! and linted like any other, and a user or project file of the same name
//! replaces them under the usual rules.

use std::path::PathBuf;

use crate::catalog::{DefinitionFile, Kind, Snapshot};

/// File stem and text of each built-in agent.
const AGENTS: [(&str, &str); 7] = [
    ("describer", include_str!("../builtin/describer.md")),
    ("explore", include_str!("../builtin/explore.md")),
    ("implementer", include_str!("../builtin/implementer.md")),
    ("reviewer", include_str!("../builtin/reviewer.md")),
    ("scribe", include_str!("../builtin/scribe.md")),
    ("tester", include_str!("../builtin/tester.md")),
    ("verifier", include_str!("../builtin/verifier.md")),
];

const SKILLS: &[(&str, &str)] = &[
    ("audit", include_str!("../builtin/skills/audit.md")),
    ("debug", include_str!("../builtin/skills/debug.md")),
    ("handoff", include_str!("../builtin/skills/handoff.md")),
    ("research", include_str!("../builtin/skills/research.md")),
];

/// The built-in files, as if they had been read from a directory.
pub(crate) fn snapshot() -> Snapshot {
    let mut files: Vec<_> = AGENTS
        .iter()
        .map(|(stem, text)| DefinitionFile {
            kind: Kind::Agent,
            stem: (*stem).to_owned(),
            path: PathBuf::from(format!("builtin/{stem}.md")),
            text: (*text).to_owned(),
        })
        .collect();
    // Keep the model's instructions and the explicit command in sync.
    for &(name, text) in SKILLS {
        let path = PathBuf::from(format!("builtin/skills/{name}.md"));
        files.push(DefinitionFile {
            kind: Kind::Skill,
            stem: name.to_owned(),
            path: path.clone(),
            text: text.to_owned(),
        });
        files.push(DefinitionFile {
            kind: Kind::Command,
            stem: name.to_owned(),
            path,
            text: format!("{text}\n\n{}", crate::ARGUMENTS_PLACEHOLDER),
        });
    }
    Snapshot {
        files,
        ..Snapshot::default()
    }
}
