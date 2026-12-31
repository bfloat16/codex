//! Settings-adjacent popup surfaces for `ChatWidget`.
//!
//! This keeps theme, personality, and experimental-feature UI out of the main
//! orchestration module without changing their event wiring.

use super::*;
use crate::bottom_pane::EffortSlider;
use crate::bottom_pane::EffortSliderParams;
use crate::model_catalog::LUNA_RESERVE_MODEL;

#[cfg(test)]
#[path = "workflow_settings_tests.rs"]
mod workflow_settings_tests;

impl ChatWidget {
    pub(super) fn ultracode_available(&self) -> bool {
        self.config.workflows.enabled
            && self.config.agents_enabled
            && self.config.features.enabled(Feature::Collab)
            && !crate::bottom_pane::is_background_tasks_disabled()
    }

    pub(crate) fn sync_ultracode(&mut self, session_override: Option<bool>) {
        let workflows = &self.config.workflows;
        self.bottom_pane.set_ultracode(
            self.ultracode_available() && session_override.unwrap_or(workflows.ultracode),
        );
    }

    pub(super) fn dispatch_effort(&mut self, args: &str) {
        let mut words = args.splitn(2, char::is_whitespace);
        if words
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("ultracode"))
        {
            self.dispatch_ultracode(
                SlashCommand::Effort,
                words.next().unwrap_or_default().trim(),
            );
            return;
        }
        let model = self.current_model().to_string();
        let preset = self
            .model_catalog
            .try_list_models()
            .ok()
            .and_then(|models| models.into_iter().find(|preset| preset.model == model));
        let mut current = self.effective_reasoning_effort();
        let mut levels = Vec::new();
        if let Some(preset) = preset {
            levels = preset.supported_reasoning_efforts;
            if !levels
                .iter()
                .any(|level| Some(&level.effort) == current.as_ref())
            {
                current = Some(preset.default_reasoning_effort);
            }
        }
        let mode = if self.collaboration_modes_enabled() && model != LUNA_RESERVE_MODEL {
            self.active_mode_kind()
        } else {
            ModeKind::Default
        };
        let params = EffortSliderParams {
            model,
            levels,
            current,
            mode,
            ultra_warning: self.ultra_reasoning_concurrency_warning(&ReasoningEffortConfig::Ultra),
            ultracode: self
                .ultracode_available()
                .then(|| self.bottom_pane.ultracode()),
            app_event_tx: self.app_event_tx.clone(),
        };
        if args.is_empty() {
            self.bottom_pane
                .show_view(Box::new(EffortSlider::new(params)));
        } else if let Err(message) = params.apply_level(args) {
            self.add_error_message(message);
        }
    }

    pub(super) fn open_theme_picker(&mut self) {
        let codex_home = codex_utils_home_dir::find_codex_home().ok();
        let params = crate::theme_picker::build_theme_picker_params(
            self.local_settings.tui.theme.as_deref(),
            codex_home.as_deref(),
            self.last_rendered_width.get(),
        );
        self.bottom_pane.show_selection_view(params);
    }

    pub(crate) fn open_personality_popup(&mut self) {
        if !self.is_session_configured() {
            self.add_info_message(
                "Personality selection is disabled until startup completes.".to_string(),
                /*hint*/ None,
            );
            return;
        }
        if !self.current_model_supports_personality() {
            let current_model = self.current_model();
            self.add_error_message(format!(
                "Current model ({current_model}) doesn't support personalities. Try /model to pick a different model."
            ));
            return;
        }
        self.open_personality_popup_for_current_model();
    }

    fn open_personality_popup_for_current_model(&mut self) {
        let current_personality = self.config.personality.unwrap_or(Personality::Friendly);
        let personalities = [Personality::Friendly, Personality::Pragmatic];
        let supports_personality = self.current_model_supports_personality();

        let items: Vec<SelectionItem> = personalities
            .into_iter()
            .map(|personality| {
                let name = Self::personality_label(personality).to_string();
                let description = Some(Self::personality_description(personality).to_string());
                let actions: Vec<SelectionAction> = vec![Box::new(move |tx| {
                    tx.send(AppEvent::CodexOp(AppCommand::override_turn_context(
                        /*cwd*/ None,
                        /*approval_policy*/ None,
                        /*approvals_reviewer*/ None,
                        /*permission_profile*/ None,
                        /*active_permission_profile*/ None,
                        /*windows_sandbox_level*/ None,
                        /*model*/ None,
                        /*effort*/ None,
                        /*summary*/ None,
                        /*service_tier*/ None,
                        /*collaboration_mode*/ None,
                        Some(personality),
                    )));
                    tx.send(AppEvent::UpdatePersonality(personality));
                    tx.send(AppEvent::PersistPersonalitySelection { personality });
                })];
                SelectionItem {
                    name,
                    description,
                    is_current: current_personality == personality,
                    is_disabled: !supports_personality,
                    actions,
                    dismiss_on_select: true,
                    ..Default::default()
                }
            })
            .collect();

        let mut header = ColumnRenderable::new();
        header.push(Line::from("Select Personality".bold()));
        header.push(Line::from("Choose a communication style for Codex.".dim()));

        self.bottom_pane.show_selection_view(SelectionViewParams {
            header: Box::new(header),
            footer_hint: Some(standard_popup_hint_line()),
            items,
            ..Default::default()
        });
    }

    pub(crate) fn open_experimental_popup(&mut self) {
        let Some(thread_id) = self.thread_id() else {
            self.add_info_message(
                "Experimental features are unavailable until startup completes.".to_string(),
                /*hint*/ None,
            );
            return;
        };
        let (response_tx, response_rx) = tokio::sync::oneshot::channel();
        self.app_event_tx.send(AppEvent::FetchExperimentalFeatures {
            thread_id,
            response_tx,
        });
        let view = ExperimentalFeaturesView::new(
            Vec::new(),
            thread_id,
            Some(response_rx),
            self.app_event_tx.clone(),
            self.bottom_pane.list_keymap(),
        );
        self.bottom_pane.show_view(Box::new(view));
    }

    fn personality_label(personality: Personality) -> &'static str {
        match personality {
            Personality::None => "None",
            Personality::Friendly => "Friendly",
            Personality::Pragmatic => "Pragmatic",
        }
    }

    fn personality_description(personality: Personality) -> &'static str {
        match personality {
            Personality::None => "No personality instructions.",
            Personality::Friendly => "Warm, collaborative, and helpful.",
            Personality::Pragmatic => "Concise, task-focused, and direct.",
        }
    }
}
