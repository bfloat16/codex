//! Cache-preserving effort updates and the request-effort baseline for a context window.
//!
//! Only trusted harness items establish overrides. Replay preserves startup prewarm's
//! baseline while it is retained.
//! Successful compaction retires the overrides and allows a fresh request baseline.
//! Fixed-effort workers always use their selected request-level effort.
//! Unsupported models use selected request effort without rewriting saved updates.
//! A model catalog can retire a request pin that is invalid for a new step.

use super::session::Session;
use super::step_context::StepContext;
use super::step_settings::ResolvedStepSettings;
use crate::state::ReasoningEffortPin;
use codex_history::CodexHarnessMetadata;
use codex_history::ResponseItemEnvelope;
use codex_protocol::models::ConfigurationReasoning;
use codex_protocol::models::ResponseItem;
use codex_protocol::openai_models::ReasoningEffort;

/// Sampling can establish a pin; compaction must not change live state before it succeeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequestEffortUsage {
    Sampling,
    Compaction,
}

impl Session {
    /// Only an established baseline can be shared.
    pub(crate) async fn active_reasoning_effort_pin(&self) -> Option<ReasoningEffortPin> {
        let state = self.state.lock().await;
        match &state.reasoning_effort_pin {
            pin @ ReasoningEffortPin::Active { .. } => Some(pin.clone()),
            ReasoningEffortPin::Unset | ReasoningEffortPin::UseFirstRequest => None,
        }
    }

    /// Commits a prewarmed baseline only after startup prewarm succeeds.
    pub(crate) async fn commit_prewarm_reasoning_effort_pin(
        &self,
        model: &str,
        effort: ReasoningEffort,
    ) {
        let mut state = self.state.lock().await;
        if !matches!(
            state.reasoning_effort_pin,
            ReasoningEffortPin::Active { .. }
        ) {
            state.reasoning_effort_pin.pin(model, effort);
        }
    }

    /// Establishes the selected effort in surviving history, independent of replayed settings.
    pub(crate) async fn record_reasoning_effort_override(&self, step_context: &StepContext) {
        let settings = &step_context.settings;
        let effort = self.effort_for_configuration_update(settings);
        let effort = {
            let mut state = self.state.lock().await;
            // An in-flight step may still be sampling with the previous selection.
            let selected = &state.session_configuration.step_settings.collaboration_mode;
            let refresh = selected.model() == settings.selected_collaboration_mode().model()
                && selected.settings.reasoning_effort.as_ref() == settings.reasoning_effort()
                && std::mem::take(&mut state.refresh_reasoning_effort);
            let Some(effort) = effort else {
                return;
            };
            let switched_model = matches!(
                &state.reasoning_effort_pin,
                ReasoningEffortPin::Active { model, .. } if model != &settings.model_info.slug
            );
            if matches!(
                state.reasoning_effort_pin,
                ReasoningEffortPin::UseFirstRequest
            ) || switched_model
            {
                // Compare against the effort the first request (for this thread or new model)
                // will send, unless a trusted update in history already overrides it.
                state
                    .reasoning_effort_pin
                    .pin(&settings.model_info.slug, effort.clone());
            }
            let latest_override = state
                .history
                .annotated_items()
                .iter()
                .rev()
                .enumerate()
                .find_map(|(index, envelope)| {
                    if !envelope
                        .metadata
                        .as_ref()
                        .is_some_and(|metadata| metadata.harness_authored_configuration)
                    {
                        return None;
                    }
                    match &envelope.item {
                        ResponseItem::ConfigurationUpdate { reasoning } => {
                            Some((index, &reasoning.effort))
                        }
                        _ => None,
                    }
                });
            // Recovery adds no user message. Reuse a matching trusted tail update even
            // before this runtime establishes its pin, rather than append adjacent updates.
            let already_set = latest_override
                .is_some_and(|(index, established)| index == 0 && established == &effort)
                || state
                    .reasoning_effort_pin
                    .get(&settings.model_info.slug)
                    .is_some_and(|pinned| {
                        latest_override.map_or(&pinned, |(_, established)| established) == &effort
                    });
            if already_set && !refresh && !switched_model {
                return;
            }
            effort
        };

        self.record_annotated_conversation_items(
            step_context.turn.as_ref(),
            vec![ResponseItemEnvelope {
                item: ResponseItem::ConfigurationUpdate {
                    reasoning: ConfigurationReasoning { effort },
                },
                metadata: Some(CodexHarnessMetadata {
                    harness_authored_configuration: true,
                    ..Default::default()
                }),
            }],
        )
        .await;
    }

    /// Sampling and compaction share the original request effort for this context window.
    pub(crate) async fn reasoning_effort_for_request(
        &self,
        settings: &ResolvedStepSettings,
        usage: RequestEffortUsage,
    ) -> Option<ReasoningEffort> {
        let selected_effort = settings.reasoning_effort().cloned();
        if !self
            .services
            .model_client
            .reasoning_effort_override_enabled(&settings.model_info)
        {
            if usage == RequestEffortUsage::Sampling {
                self.state.lock().await.reasoning_effort_pin = ReasoningEffortPin::Unset;
            }
            return selected_effort;
        }
        let effort = self.effort_for_configuration_update(settings);
        let mut state = self.state.lock().await;
        if let Some(pinned) = state.reasoning_effort_pin.get(&settings.model_info.slug) {
            let model = &settings.model_info;
            let disallowed = !model.supported_reasoning_levels.is_empty()
                && !model
                    .supported_reasoning_levels
                    .iter()
                    .any(|preset| model.resolve_reasoning_effort(preset.effort.clone()) == pinned);
            if disallowed {
                // Check the step's captured metadata, so a refresh cannot change a running
                // step. Failed compaction must not mutate the live request baseline.
                if usage == RequestEffortUsage::Sampling {
                    state.reasoning_effort_pin = ReasoningEffortPin::Unset;
                }
            } else if usage == RequestEffortUsage::Compaction {
                return Some(pinned);
            }
        }
        let Some(effort) = effort else {
            if usage == RequestEffortUsage::Sampling {
                state.reasoning_effort_pin = ReasoningEffortPin::Unset;
            }
            return selected_effort;
        };
        Some(match usage {
            RequestEffortUsage::Sampling => state
                .reasoning_effort_pin
                .pin(&settings.model_info.slug, effort),
            // Failed compaction and fallback-model lookups must not mutate the live pin.
            RequestEffortUsage::Compaction => effort,
        })
    }

    fn effort_for_configuration_update(
        &self,
        settings: &ResolvedStepSettings,
    ) -> Option<ReasoningEffort> {
        if !self
            .services
            .model_client
            .reasoning_effort_override_enabled(&settings.model_info)
        {
            return None;
        }
        let effort = settings
            .model_info
            .resolve_reasoning_effort(settings.effective_reasoning_effort()?);
        // Persistent normalizes to "disabled". Keep unknown custom values out of
        // durable updates so injected items stay bounded to known backend modes.
        if matches!(&effort, ReasoningEffort::Custom(value) if value != "disabled") {
            return None;
        }
        Some(effort)
    }
}
