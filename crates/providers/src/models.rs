// SPDX-License-Identifier: Apache-2.0

//! Facts about the models Coda knows by name.

use coda_config::config::DEFAULT_MAX_OUTPUT_TOKENS;

/// Window Coda fills before it compacts a Claude model listed below, in
/// tokens. Most of them accept more; a config override can raise it.
const CLAUDE_CONTEXT_WINDOW: u32 = 200_000;
/// Default context window of `gpt-4o`, in tokens.
const GPT_4O_CONTEXT_WINDOW: u32 = 128_000;
/// Most output tokens the current Claude models accept in one reply. Thinking
/// counts toward it, so a small limit cuts a long turn off.
const CLAUDE_MAX_OUTPUT_TOKENS: u32 = 128_000;

/// What Coda knows about a model.
struct ModelFacts {
    id: &'static str,
    context_window: u32,
    max_output_tokens: u32,
    binds_thinking: bool,
}

/// A Claude model that always thinks adaptively and checks that a thinking
/// block comes back in the conversation that produced it.
const fn binding_claude(id: &'static str) -> ModelFacts {
    ModelFacts {
        id,
        context_window: CLAUDE_CONTEXT_WINDOW,
        max_output_tokens: CLAUDE_MAX_OUTPUT_TOKENS,
        binds_thinking: true,
    }
}

/// A Claude model with the large output limit and no such check.
const fn claude(id: &'static str) -> ModelFacts {
    ModelFacts {
        binds_thinking: false,
        ..binding_claude(id)
    }
}

const MODELS: &[ModelFacts] = &[
    binding_claude("claude-fable-5-2"),
    binding_claude("claude-fable-5-1"),
    binding_claude("claude-opus-5-6"),
    binding_claude("claude-opus-5-5"),
    binding_claude("claude-sonnet-5-6"),
    binding_claude("claude-sonnet-5-5"),
    binding_claude("claude-haiku-5-5"),
    claude("claude-fable-5"),
    claude("claude-opus-5"),
    claude("claude-opus-4-8"),
    claude("claude-opus-4-7"),
    claude("claude-opus-4-6"),
    claude("claude-sonnet-5"),
    claude("claude-sonnet-4-6"),
    ModelFacts {
        max_output_tokens: DEFAULT_MAX_OUTPUT_TOKENS,
        ..claude("claude-sonnet-4-5")
    },
    ModelFacts {
        id: "gpt-4o",
        context_window: GPT_4O_CONTEXT_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT_TOKENS,
        binds_thinking: false,
    },
];

fn facts(model: &str) -> Option<&'static ModelFacts> {
    MODELS.iter().find(|known| known.id == model)
}

/// The context window of `model` in tokens, or `None` for a model not in the
/// table.
#[must_use]
pub fn context_window(model: &str) -> Option<u32> {
    facts(model).map(|known| known.context_window)
}

/// The output limit to ask `model` for when the config sets none.
#[must_use]
pub fn max_output_tokens(model: &str) -> u32 {
    facts(model).map_or(DEFAULT_MAX_OUTPUT_TOKENS, |known| known.max_output_tokens)
}

/// Whether `model` rejects a thinking block whose conversation has changed.
#[must_use]
pub fn binds_thinking(model: &str) -> bool {
    facts(model).is_some_and(|known| known.binds_thinking)
}
