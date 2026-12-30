//! Map reasoning effort to either adaptive thinking or a legacy token budget.
use super::anthropic::AnthropicThinkingReplay;
use crate::common::ResponsesApiRequest;
use codex_protocol::openai_models::ReasoningEffort;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

const DEFAULT_MAX_TOKENS: u32 = 16_384;

struct AdaptiveThinking {
    always_thinking: bool,
    supports_xhigh: bool,
}

impl AdaptiveThinking {
    /// Match only known model IDs, since unrelated models also speak Messages.
    fn from_slug(slug: &str) -> Option<Self> {
        let slug = match slug.split_once('/') {
            Some((namespace, suffix))
                if !namespace.is_empty()
                    && namespace
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') =>
            {
                suffix
            }
            _ => slug,
        };
        let model = [
            "anthropic.",
            "global.anthropic.",
            "us.anthropic.",
            "eu.anthropic.",
            "apac.anthropic.",
        ]
        .into_iter()
        .find_map(|prefix| slug.strip_prefix(prefix))
        .map(|id| id.strip_suffix("-v1:0").unwrap_or(id))
        .unwrap_or(slug);

        let modern = Self {
            always_thinking: false,
            supports_xhigh: true,
        };
        Some(match model {
            "claude-opus-5-6" | "claude-opus-5-5" | "claude-sonnet-5-6" | "claude-sonnet-5-5"
            | "claude-fable-5-2" | "claude-fable-5-1" | "claude-fable-5" | "claude-mythos-5-2"
            | "claude-mythos-5-1" | "claude-mythos-5" => Self {
                always_thinking: true,
                ..modern
            },
            "claude-opus-5" | "claude-sonnet-5" | "claude-haiku-5-5" | "claude-opus-4-8"
            | "claude-opus-4-7" => modern,
            "claude-opus-4-6" | "claude-sonnet-4-6" => Self {
                supports_xhigh: false,
                ..modern
            },
            "claude-mythos-preview" => Self {
                supports_xhigh: false,
                always_thinking: true,
            },
            _ => return None,
        })
    }
}

pub(super) fn resolve_thinking_and_max_tokens(
    request: &ResponsesApiRequest,
    replay: AnthropicThinkingReplay,
    output_config: &mut Map<String, Value>,
) -> (Option<Value>, u32) {
    let Some(effort) = request.reasoning.as_ref().and_then(|r| r.effort.as_ref()) else {
        return (None, DEFAULT_MAX_TOKENS);
    };
    // Do not infer Claude features from the endpoint protocol. Compatible providers
    // can use a different thinking policy even when serving a Claude alias.
    let model = AdaptiveThinking::from_slug(&request.model)
        .filter(|_| replay == AnthropicThinkingReplay::SignedOnly);
    if matches!(effort.as_str(), "disabled" | "none") {
        if model.is_some_and(|model| model.always_thinking) {
            output_config.insert("effort".into(), json!("low"));
            return (None, DEFAULT_MAX_TOKENS);
        }
        return (Some(json!({"type":"disabled"})), DEFAULT_MAX_TOKENS);
    }
    let (level, budget) = match effort {
        ReasoningEffort::Minimal | ReasoningEffort::Low => ("low", 2_048),
        ReasoningEffort::None | ReasoningEffort::Medium | ReasoningEffort::Custom(_) => {
            ("medium", 8_192)
        }
        ReasoningEffort::High => ("high", 16_384),
        ReasoningEffort::XHigh if model.as_ref().is_some_and(|model| model.supports_xhigh) => {
            ("xhigh", 24_576)
        }
        ReasoningEffort::XHigh
        | ReasoningEffort::Max
        | ReasoningEffort::Ultra
        | ReasoningEffort::Persistent => ("max", 24_576),
    };
    let thinking = if model.is_some() {
        output_config.insert("effort".into(), json!(level));
        json!({"type":"adaptive"})
    } else {
        json!({"type":"enabled", "budget_tokens":budget})
    };
    (Some(thinking), DEFAULT_MAX_TOKENS.max(budget + 8_192))
}
