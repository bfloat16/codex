//! `/persistent` toggle and model picker for Persistent reasoning mode.

use super::ChatWidget;
use crate::app_event::AppEvent;
use crate::bottom_pane::SelectionAction;
use crate::bottom_pane::SelectionItem;
use crate::bottom_pane::SelectionViewParams;
use crate::model_catalog::LUNA_RESERVE_MODEL;
use crate::slash_command::SlashCommand;
use codex_protocol::config_types::ModeKind;
use codex_protocol::openai_models::ModelPreset;
use codex_protocol::openai_models::ReasoningEffort as ReasoningEffortConfig;

pub(super) const PERSISTENT_MODEL_VIEW_ID: &str = "persistent-models";

impl ChatWidget {
    pub(super) fn persistent_effort_mode(&self) -> ModeKind {
        if self.collaboration_modes_enabled() && self.active_mode_kind() == ModeKind::Plan {
            ModeKind::Plan
        } else {
            ModeKind::Default
        }
    }

    pub(super) fn record_effort_before_persistent(&mut self) {
        if let Some(effort) = self.effective_reasoning_effort()
            && effort != ReasoningEffortConfig::Persistent
        {
            self.effort_before_persistent
                .insert(self.persistent_effort_mode(), effort);
        }
    }

    pub(super) fn persistent_models(&self) -> Vec<ModelPreset> {
        self.model_catalog
            .try_list_models()
            .unwrap_or_default()
            .into_iter()
            .filter(crate::model_catalog::supports_persistent)
            .collect()
    }

    pub(crate) fn persistent_mode_available(&self) -> bool {
        self.current_model() != LUNA_RESERVE_MODEL
            && (!self.persistent_models().is_empty()
                || self.effective_reasoning_effort() == Some(ReasoningEffortConfig::Persistent))
    }

    pub(super) fn persistent_command_description(&self) -> Option<&'static str> {
        self.persistent_mode_available().then(|| {
            if self.effective_reasoning_effort() == Some(ReasoningEffortConfig::Persistent) {
                "disable persistent mode"
            } else {
                SlashCommand::Persistent.description()
            }
        })
    }

    pub(super) fn toggle_persistent_mode(&mut self) {
        if !self.is_session_configured() {
            self.add_info_message(
                "Model selection is disabled until startup completes.".to_string(),
                /*hint*/ None,
            );
            return;
        }
        let current = self.current_model().to_string();
        if current == LUNA_RESERVE_MODEL {
            self.add_info_message(
                "Persistent mode is unavailable while using Reserve.".to_string(),
                /*hint*/ None,
            );
            return;
        }

        let active = self.effective_reasoning_effort() == Some(ReasoningEffortConfig::Persistent);
        let eligible_models = self.persistent_models();
        if !active && !eligible_models.iter().any(|model| model.model == current) {
            if eligible_models.is_empty() {
                self.add_info_message(
                    "No model in the current catalog supports persistent mode.".to_string(),
                    /*hint*/ None,
                );
                return;
            }
            self.open_persistent_model_picker();
            self.defer_input_until_settings_applied();
            return;
        }

        let next = if active {
            let previous = self
                .effort_before_persistent
                .get(&self.persistent_effort_mode());
            self.model_catalog
                .try_list_models()
                .ok()
                .and_then(|models| models.into_iter().find(|model| model.model == current))
                .and_then(|model| {
                    let supported = &model.supported_reasoning_efforts;
                    if let Some(previous) = previous
                        && supported.iter().any(|choice| choice.effort == *previous)
                    {
                        return Some(previous.clone());
                    }
                    std::iter::once(&model.default_reasoning_effort)
                        .chain(supported.iter().map(|choice| &choice.effort))
                        .find(|effort| **effort != ReasoningEffortConfig::Persistent)
                        .cloned()
                })
        } else {
            self.record_effort_before_persistent();
            Some(ReasoningEffortConfig::Persistent)
        };

        let Some(next) = next else {
            self.add_error_message(format!(
                "No non-persistent reasoning effort is available for {current}."
            ));
            return;
        };

        self.apply_session_effort_change(next);
    }

    pub(super) fn open_persistent_model_picker(&mut self) {
        let in_plan_mode = self.persistent_effort_mode() == ModeKind::Plan;
        let items: Vec<SelectionItem> = self
            .persistent_models()
            .into_iter()
            .map(|preset| {
                let disabled_reason = self.model_lock_disabled_reason(&preset);
                let model = preset.model.clone();
                let actions: Vec<SelectionAction> = vec![Box::new(move |tx| {
                    tx.send(AppEvent::UpdateModel(model.clone()));
                    if in_plan_mode {
                        tx.send(AppEvent::UpdatePlanModeReasoningEffort(Some(
                            ReasoningEffortConfig::Persistent,
                        )));
                    } else {
                        tx.send(AppEvent::UpdateReasoningEffort(Some(
                            ReasoningEffortConfig::Persistent,
                        )));
                    }
                })];
                SelectionItem {
                    name: preset.model,
                    description: (!preset.description.is_empty()).then_some(preset.description),
                    is_current: false,
                    is_disabled: disabled_reason.is_some(),
                    disabled_reason,
                    actions,
                    dismiss_on_select: true,
                    ..Default::default()
                }
            })
            .collect();
        if items.is_empty() {
            return;
        }
        let header = self.model_menu_header(
            "Select a Model for Persistent Mode",
            "Choose a model that supports persistent mode",
        );
        self.show_model_selection_view(SelectionViewParams {
            view_id: Some(PERSISTENT_MODEL_VIEW_ID),
            footer_hint: Some(self.bottom_pane.standard_popup_hint_line()),
            items,
            header,
            ..Default::default()
        });
    }

    fn apply_session_effort_change(&self, effort: ReasoningEffortConfig) {
        if self.persistent_effort_mode() == ModeKind::Plan {
            self.app_event_tx
                .send(AppEvent::UpdatePlanModeReasoningEffort(Some(effort)));
        } else {
            self.app_event_tx
                .send(AppEvent::UpdateReasoningEffort(Some(effort)));
        }
    }
}
