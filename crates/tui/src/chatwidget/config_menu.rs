//! Unified `/config` menu builder and submenu dispatch for `ChatWidget`.

mod pages;

use std::collections::BTreeMap;

use codex_config::types::AltScreenMode;
use codex_features::FEATURES;
use codex_protocol::config_types::Personality;

use crate::bottom_pane::AutoCompactConfigView;
use crate::bottom_pane::ConfigItemKind;
use crate::bottom_pane::ConfigSettingId;
use crate::bottom_pane::ConfigSettingItem;
use crate::bottom_pane::ConfigSettingUpdate;
use crate::bottom_pane::ConfigView;
use crate::bottom_pane::ModelAutoCompactEntry;

use super::*;

impl ChatWidget {
    pub(crate) fn open_config_menu(&mut self) {
        let items = self.build_config_setting_items();
        let view = ConfigView::new(
            items,
            self.app_event_tx.clone(),
            self.bottom_pane.list_keymap(),
        );
        self.bottom_pane.show_view(Box::new(view));
    }

    pub(crate) fn restore_config_items(&mut self) {
        let items = self.build_config_setting_items();
        let keymap = self.bottom_pane.list_keymap();
        if let Some(view) = self.bottom_pane.active_config_mut() {
            view.refresh_items(items, keymap);
        }
    }

    fn open_auto_compact_config_menu(&mut self) {
        let entries = self.build_auto_compact_model_entries();
        let view = AutoCompactConfigView::new(
            entries,
            self.config.model_auto_compact_token_limit,
            self.app_event_tx.clone(),
            self.bottom_pane.list_keymap(),
        );
        self.bottom_pane.show_view(Box::new(view));
    }

    pub(crate) fn handle_config_submenu_selected(&mut self, id: ConfigSettingId) {
        match id {
            ConfigSettingId::AutoCompactContext => self.open_auto_compact_config_menu(),
            ConfigSettingId::Model => {
                self.open_model_popup();
                self.defer_input_until_settings_applied();
            }
            ConfigSettingId::Provider => {
                self.open_provider_popup();
                self.defer_input_until_settings_applied();
            }
            ConfigSettingId::Permissions => {
                if self.remote_connection.is_some() {
                    self.app_event_tx.send(AppEvent::OpenPermissionsPopup);
                } else {
                    self.open_permissions_popup();
                }
                self.defer_input_until_settings_applied();
            }
            ConfigSettingId::Personality => self.open_personality_popup(),
            ConfigSettingId::Theme => self.open_theme_picker(),
            ConfigSettingId::StatusLine => self.open_status_line_setup(),
            ConfigSettingId::TerminalTitle => self.open_terminal_title_setup(),
            ConfigSettingId::Keymap => self.open_keymap_picker(),
            ConfigSettingId::ExperimentalFeatures => self.open_experimental_popup(),
            #[cfg(target_os = "windows")]
            ConfigSettingId::ElevateSandbox => self.trigger_elevated_windows_sandbox_setup(),
            #[cfg(target_os = "windows")]
            ConfigSettingId::SandboxAddReadDir => {}
            ConfigSettingId::Animations
            | ConfigSettingId::VimMode
            | ConfigSettingId::ShowTooltips
            | ConfigSettingId::AutoRecap
            | ConfigSettingId::AutoResumeOnUsageLimit
            | ConfigSettingId::ShowRawReasoning
            | ConfigSettingId::StatusLineColors
            | ConfigSettingId::AlternateScreen => {}
        }
    }

    pub(crate) fn apply_config_setting_update(&mut self, update: &ConfigSettingUpdate) {
        match update {
            ConfigSettingUpdate::Animations(enabled) => {
                self.local_settings.tui.animations = *enabled;
                self.config.animations = *enabled;
                self.bottom_pane.set_animations_enabled(*enabled);
            }
            ConfigSettingUpdate::VimModeDefault(enabled) => {
                self.local_settings.tui.vim_mode_default = *enabled;
                self.config.tui_vim_mode_default = *enabled;
                self.bottom_pane.set_vim_enabled(*enabled);
            }
            ConfigSettingUpdate::ShowTooltips(enabled) => {
                self.local_settings.tui.show_tooltips = *enabled;
                self.config.show_tooltips = *enabled;
            }
            ConfigSettingUpdate::AutoRecap(enabled) => {
                self.local_settings.tui.auto_recap = *enabled;
                self.config.tui_auto_recap = *enabled;
            }
            ConfigSettingUpdate::AutoResumeOnUsageLimit(enabled) => {
                self.local_settings.tui.auto_resume_on_usage_limit = *enabled;
                self.config.tui_auto_resume_on_usage_limit = *enabled;
                if !*enabled {
                    self.cancel_quota_auto_resume(/*notify*/ false);
                }
            }
            ConfigSettingUpdate::ShowRawReasoning(enabled) => {
                self.config.show_raw_agent_reasoning = *enabled;
            }
            ConfigSettingUpdate::StatusLineColors(enabled) => {
                self.local_settings.tui.status_line_use_colors = *enabled;
                self.config.tui_status_line_use_colors = *enabled;
            }
            ConfigSettingUpdate::AlternateScreen(mode) => {
                self.local_settings.tui.alternate_screen = *mode;
                self.config.tui_alternate_screen = *mode;
            }
        }
        self.request_redraw();
    }

    pub(crate) fn apply_model_auto_compact_limit(&mut self, model: &str, limit: Option<i64>) {
        match limit {
            Some(value) => {
                self.config
                    .model_auto_compact_token_limits
                    .insert(model.to_string(), value);
            }
            None => {
                self.config.model_auto_compact_token_limits.remove(model);
            }
        }
        self.request_redraw();
    }

    #[cfg(target_os = "windows")]
    fn trigger_elevated_windows_sandbox_setup(&mut self) {
        if !crate::windows_sandbox::is_degraded_restricted_token(&self.config) {
            return;
        }
        let Some(preset) = builtin_approval_presets()
            .into_iter()
            .find(|preset| preset.id == "auto")
        else {
            self.add_error_message(
                "Internal error: missing the 'auto' approval preset.".to_string(),
            );
            return;
        };
        if let Err(err) = self
            .config
            .permissions
            .approval_policy
            .can_set(&preset.approval)
        {
            self.add_error_message(err.to_string());
            return;
        }
        self.session_telemetry.counter(
            "codex.windows_sandbox.setup_elevated_sandbox_command",
            /*inc*/ 1,
            &[],
        );
        self.app_event_tx
            .send(AppEvent::BeginWindowsSandboxElevatedSetup {
                preset,
                profile_selection: None,
            });
    }

    fn build_config_setting_items(&self) -> Vec<ConfigSettingItem> {
        let current_model = self.current_model().to_string();
        let current_effort = self
            .current_reasoning_effort()
            .map(|effort| format!(" ({effort})"))
            .unwrap_or_default();
        let current_model_compact = self.current_model_auto_compact_summary(&current_model);
        let alt_screen_idx = match self.local_settings.tui.alternate_screen {
            AltScreenMode::Auto => 0,
            AltScreenMode::Always => 1,
            AltScreenMode::Never => 2,
        };
        let sandbox_label = self
            .config
            .permissions
            .active_permission_profile()
            .map(|profile| profile.id)
            .unwrap_or_else(|| {
                self.config
                    .permissions
                    .legacy_sandbox_policy(self.config.cwd.as_path())
                    .to_string()
            });
        let permissions_value = format!(
            "{} · {sandbox_label}",
            self.config.permissions.approval_policy.value(),
        );
        let personality_value = if self.current_model_supports_personality() {
            match self.config.personality.unwrap_or(Personality::Friendly) {
                Personality::None => "none",
                Personality::Friendly => "friendly",
                Personality::Pragmatic => "pragmatic",
            }
            .to_string()
        } else {
            "unsupported".to_string()
        };
        let theme_value = self
            .local_settings
            .tui
            .theme
            .clone()
            .unwrap_or_else(|| "default".to_string());
        let status_line_value = match &self.local_settings.tui.status_line {
            None => "default".to_string(),
            Some(items) if items.is_empty() => "hidden".to_string(),
            Some(items) => format!("{} items", items.len()),
        };
        let terminal_title_value = match &self.local_settings.tui.terminal_title {
            None => "default".to_string(),
            Some(items) if items.is_empty() => "hidden".to_string(),
            Some(items) => format!("{} items", items.len()),
        };
        let enabled_experimental_count = FEATURES
            .iter()
            .filter(|spec| !spec.default_enabled && self.config.features.enabled(spec.id))
            .count();

        let items = vec![
            ConfigSettingItem {
                id: ConfigSettingId::AutoCompactContext,
                label: "Auto-compact context",
                keywords: "compact context window tokens threshold per model",
                kind: ConfigItemKind::Submenu {
                    value: current_model_compact,
                },
            },
            ConfigSettingItem {
                id: ConfigSettingId::Animations,
                label: "Animations",
                keywords: "motion shimmer spinner reduce motion",
                kind: ConfigItemKind::Bool(self.local_settings.tui.animations),
            },
            ConfigSettingItem {
                id: ConfigSettingId::VimMode,
                label: "Vim mode",
                keywords: "editor vim keybindings normal insert",
                kind: ConfigItemKind::Bool(self.bottom_pane.composer_is_vim_enabled()),
            },
            ConfigSettingItem {
                id: ConfigSettingId::ShowTooltips,
                label: "Show tips",
                keywords: "tooltips welcome hints",
                kind: ConfigItemKind::Bool(self.local_settings.tui.show_tooltips),
            },
            ConfigSettingItem {
                id: ConfigSettingId::AutoRecap,
                label: "Session recap",
                keywords: "auto recap summary unfocused",
                kind: ConfigItemKind::Bool(self.local_settings.tui.auto_recap),
            },
            ConfigSettingItem {
                id: ConfigSettingId::AutoResumeOnUsageLimit,
                label: "Auto-resume after quota reset",
                keywords: "quota usage rate limit auto resume continue reset",
                kind: ConfigItemKind::Bool(self.local_settings.tui.auto_resume_on_usage_limit),
            },
            ConfigSettingItem {
                id: ConfigSettingId::ShowRawReasoning,
                label: "Show raw reasoning",
                keywords: "thinking chain of thought raw reasoning",
                kind: ConfigItemKind::Bool(self.config.show_raw_agent_reasoning),
            },
            ConfigSettingItem {
                id: ConfigSettingId::StatusLineColors,
                label: "Status line colors",
                keywords: "statusline footer theme colors",
                kind: ConfigItemKind::Bool(self.local_settings.tui.status_line_use_colors),
            },
            ConfigSettingItem {
                id: ConfigSettingId::AlternateScreen,
                label: "Alternate screen",
                keywords: "alt screen scrollback inline",
                kind: ConfigItemKind::Enum {
                    selected: alt_screen_idx,
                    options: vec!["auto", "always", "never"],
                },
            },
            ConfigSettingItem {
                id: ConfigSettingId::Model,
                label: "Model",
                keywords: "model reasoning effort",
                kind: ConfigItemKind::Submenu {
                    value: format!("{current_model}{current_effort}"),
                },
            },
            ConfigSettingItem {
                id: ConfigSettingId::Provider,
                label: "Provider",
                keywords: "model provider api endpoint",
                kind: ConfigItemKind::Submenu {
                    value: self.config.model_provider_id.clone(),
                },
            },
            ConfigSettingItem {
                id: ConfigSettingId::Permissions,
                label: "Permissions",
                keywords: "approvals sandbox policy mode",
                kind: ConfigItemKind::Submenu {
                    value: permissions_value,
                },
            },
            ConfigSettingItem {
                id: ConfigSettingId::Personality,
                label: "Personality",
                keywords: "style tone communication friendly pragmatic",
                kind: ConfigItemKind::Submenu {
                    value: personality_value,
                },
            },
            ConfigSettingItem {
                id: ConfigSettingId::Theme,
                label: "Theme",
                keywords: "syntax highlighting color scheme",
                kind: ConfigItemKind::Submenu { value: theme_value },
            },
            ConfigSettingItem {
                id: ConfigSettingId::StatusLine,
                label: "Status line",
                keywords: "statusline footer bar items",
                kind: ConfigItemKind::Submenu {
                    value: status_line_value,
                },
            },
            ConfigSettingItem {
                id: ConfigSettingId::TerminalTitle,
                label: "Terminal title",
                keywords: "window tab title header",
                kind: ConfigItemKind::Submenu {
                    value: terminal_title_value,
                },
            },
            ConfigSettingItem {
                id: ConfigSettingId::Keymap,
                label: "Keymap",
                keywords: "shortcuts hotkeys bindings remap",
                kind: ConfigItemKind::Submenu {
                    value: "customize".to_string(),
                },
            },
            ConfigSettingItem {
                id: ConfigSettingId::ExperimentalFeatures,
                label: "Experimental features",
                keywords: "features flags beta preview",
                kind: ConfigItemKind::Submenu {
                    value: format!("{enabled_experimental_count} enabled"),
                },
            },
        ];

        #[cfg(target_os = "windows")]
        let items = {
            let mut items = items;
            items.push(ConfigSettingItem {
                id: ConfigSettingId::SandboxAddReadDir,
                label: "Add sandbox read directory",
                keywords: "sandbox read root windows directory",
                kind: ConfigItemKind::TextPrompt {
                    value: "enter path…".to_string(),
                    placeholder: "Grant the Windows sandbox read access to an absolute directory path.",
                },
            });
            if crate::windows_sandbox::is_degraded_restricted_token(&self.config) {
                items.push(ConfigSettingItem {
                    id: ConfigSettingId::ElevateSandbox,
                    label: "Set up elevated sandbox",
                    keywords: "setup default sandbox windows elevated",
                    kind: ConfigItemKind::Submenu {
                        value: "upgrade".to_string(),
                    },
                });
            }
            items
        };

        items
    }

    fn current_model_auto_compact_summary(&self, current_model: &str) -> String {
        let entry = self
            .build_auto_compact_model_entries()
            .into_iter()
            .find(|entry| entry.slug == current_model);
        match entry {
            Some(entry) => format!(
                "{current_model}: {}",
                entry.display_value(self.config.model_auto_compact_token_limit)
            ),
            None => "configure per model".to_string(),
        }
    }

    fn build_auto_compact_model_entries(&self) -> Vec<ModelAutoCompactEntry> {
        let current_model = self.current_model().to_string();
        let mut catalog_meta: BTreeMap<String, (Option<i64>, Option<i64>, String)> =
            BTreeMap::new();

        if let Some(catalog) = &self.config.model_catalog {
            for model in &catalog.models {
                catalog_meta.insert(
                    model.slug.clone(),
                    (
                        model.resolved_context_window(),
                        model.auto_compact_token_limit,
                        model.display_name.clone(),
                    ),
                );
            }
        }
        for preset in self.model_catalog.try_list_models().unwrap_or_default() {
            catalog_meta
                .entry(preset.model.clone())
                .or_insert_with(|| (None, None, preset.display_name));
        }
        for slug in self.config.model_auto_compact_token_limits.keys() {
            catalog_meta
                .entry(slug.clone())
                .or_insert_with(|| (None, None, slug.clone()));
        }
        catalog_meta
            .entry(current_model.clone())
            .or_insert_with(|| {
                let active_window = self.config.model_context_window.or_else(|| {
                    self.token_info
                        .as_ref()
                        .and_then(|i| i.model_context_window)
                });
                (active_window, None, current_model.clone())
            });

        let mut entries: Vec<ModelAutoCompactEntry> = catalog_meta
            .into_iter()
            .map(
                |(slug, (context_window, catalog_default_limit, display_name))| {
                    let is_current = slug == current_model;
                    let effective_window = if is_current {
                        self.config
                            .model_context_window
                            .or(context_window)
                            .or_else(|| {
                                self.token_info
                                    .as_ref()
                                    .and_then(|i| i.model_context_window)
                            })
                    } else {
                        context_window
                    };
                    let configured_limit = self
                        .config
                        .model_auto_compact_token_limits
                        .get(&slug)
                        .copied();
                    ModelAutoCompactEntry {
                        slug,
                        display_name,
                        is_current,
                        context_window: effective_window,
                        catalog_default_limit,
                        configured_limit,
                    }
                },
            )
            .collect();

        entries.sort_by(|a, b| {
            b.is_current
                .cmp(&a.is_current)
                .then_with(|| a.slug.cmp(&b.slug))
        });
        entries
    }
}
