//! Model-owned effort normalization shared by native requests and configuration update items.
//!
//! UI aliases resolve through the same model defaults and fallbacks in both paths.

use super::ModelInfo;
use super::ReasoningEffort;

impl ModelInfo {
    /// Resolves a selected effort to the value sent in an ordinary inference request.
    pub fn resolve_reasoning_effort(&self, effort: ReasoningEffort) -> ReasoningEffort {
        match effort {
            ReasoningEffort::Ultra => self
                .multi_agent_reasoning_effort
                .as_ref()
                .filter(|effort| {
                    *effort != &ReasoningEffort::Ultra
                        && self
                            .supported_reasoning_levels
                            .iter()
                            .any(|preset| &preset.effort == *effort)
                })
                .cloned()
                .or_else(|| {
                    self.supported_reasoning_levels
                        .iter()
                        .find(|preset| preset.effort == ReasoningEffort::Max)
                        .or_else(|| {
                            self.supported_reasoning_levels
                                .iter()
                                .rev()
                                .find(|preset| preset.effort != ReasoningEffort::Ultra)
                        })
                        .map(|preset| preset.effort.clone())
                })
                .unwrap_or(ReasoningEffort::Medium),
            // Keep "persistent" in local settings; the Responses API calls it "disabled".
            ReasoningEffort::Persistent => ReasoningEffort::Custom("disabled".to_string()),
            effort => effort,
        }
    }

    /// Normalizes a saved reasoning effort to an effort supported by this model.
    ///
    /// Linearly ordered efforts step down to the highest supported effort at or below
    /// the previous rank. Non-linear modes (`Ultra`, `Persistent`) fall back to the
    /// model's supported default (or the first non-mode supported effort).
    pub fn normalize_reasoning_effort(&self, effort: ReasoningEffort) -> ReasoningEffort {
        let allowed = &self.supported_reasoning_levels;
        if allowed.iter().any(|preset| preset.effort == effort) {
            return effort;
        }
        if allowed.is_empty() {
            return match effort {
                ReasoningEffort::Ultra | ReasoningEffort::Persistent => self
                    .default_reasoning_level
                    .clone()
                    .filter(|default| {
                        !matches!(
                            default,
                            ReasoningEffort::Ultra | ReasoningEffort::Persistent
                        )
                    })
                    .unwrap_or(ReasoningEffort::Medium),
                other => other,
            };
        }
        effort_rank(&effort)
            .and_then(|previous| {
                allowed
                    .iter()
                    .filter_map(|preset| {
                        effort_rank(&preset.effort)
                            .filter(|rank| *rank <= previous)
                            .map(|rank| (rank, &preset.effort))
                    })
                    .max_by_key(|(rank, _)| *rank)
                    .map(|(_, effort)| effort.clone())
            })
            .or_else(|| {
                matches!(effort, ReasoningEffort::Ultra | ReasoningEffort::Persistent)
                    .then(|| self.default_reasoning_level.as_ref())
                    .flatten()
                    .filter(|default| allowed.iter().any(|preset| &preset.effort == *default))
                    .cloned()
            })
            .or_else(|| {
                matches!(effort, ReasoningEffort::Ultra | ReasoningEffort::Persistent)
                    .then(|| {
                        allowed
                            .iter()
                            .find(|preset| {
                                !matches!(
                                    preset.effort,
                                    ReasoningEffort::Ultra | ReasoningEffort::Persistent
                                )
                            })
                            .map(|preset| preset.effort.clone())
                    })
                    .flatten()
            })
            .unwrap_or(effort)
    }
}

fn effort_rank(effort: &ReasoningEffort) -> Option<usize> {
    match effort {
        ReasoningEffort::None => Some(0),
        ReasoningEffort::Minimal => Some(1),
        ReasoningEffort::Low => Some(2),
        ReasoningEffort::Medium => Some(3),
        ReasoningEffort::High => Some(4),
        ReasoningEffort::XHigh => Some(5),
        ReasoningEffort::Max => Some(6),
        ReasoningEffort::Ultra | ReasoningEffort::Persistent | ReasoningEffort::Custom(_) => None,
    }
}

#[cfg(test)]
#[path = "../../test/openai_models_reasoning_effort_tests.rs"]
mod tests;
