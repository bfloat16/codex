//! TUI model and collaboration inventories; refreshing models preserves the server mode catalog.

use codex_protocol::config_types::CollaborationModeMask;
use codex_protocol::openai_models::ModelPreset;
use codex_protocol::openai_models::ReasoningEffort;
use std::convert::Infallible;

pub(crate) const LUNA_RESERVE_MODEL: &str = "gpt-reserve";
pub(crate) const LUNA_MODEL: &str = "gpt-5.6-luna";

/// Keep model switching and the effort slider on the same advertised level.
pub(crate) fn effort_for_model(
    preset: &ModelPreset,
    current: Option<ReasoningEffort>,
) -> Option<ReasoningEffort> {
    let levels = &preset.supported_reasoning_efforts;
    current
        .into_iter()
        .chain(std::iter::once(preset.default_reasoning_effort.clone()))
        .find(|effort| levels.iter().any(|level| level.effort == *effort))
        .or_else(|| levels.first().map(|level| level.effort.clone()))
}

pub(crate) fn supports_persistent(model: &ModelPreset) -> bool {
    model.show_in_picker
        && model.model != LUNA_RESERVE_MODEL
        && model.supported_reasoning_efforts.iter().any(|option| {
            option.effort == codex_protocol::openai_models::ReasoningEffort::Persistent
        })
}

pub(crate) fn model_display_name(model: &str) -> &str {
    if model.eq_ignore_ascii_case(LUNA_RESERVE_MODEL) {
        "Luna Reserve"
    } else {
        model
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ModelCatalog {
    pub(crate) models: Vec<ModelPreset>,
    pub(crate) collaboration_modes: Vec<CollaborationModeMask>,
}

impl ModelCatalog {
    pub(crate) fn new(models: Vec<ModelPreset>) -> Self {
        Self {
            models,
            collaboration_modes: Vec::new(),
        }
    }

    pub(crate) fn with_collaboration_modes(mut self, modes: Vec<CollaborationModeMask>) -> Self {
        self.collaboration_modes = modes;
        self
    }

    pub(crate) fn try_list_models(&self) -> Result<Vec<ModelPreset>, Infallible> {
        Ok(self.models.clone())
    }
}
