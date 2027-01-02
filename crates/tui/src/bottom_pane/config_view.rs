//! Claude Code-style unified `/config` settings panel.
//!
//! Renders a searchable two-column list of settings (`label` on the left, live
//! `value` on the right) where boolean toggles and enums persist directly to
//! `config.toml` and submenu rows open dedicated pickers.

mod render;

use codex_config::types::AltScreenMode;
use codex_config::types::Notifications;
use codex_config::types::TuiNotificationSettings;
use codex_config::types::WorkflowSize;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use ratatui::text::Line;
use std::cell::Cell;

use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::keymap::ListAction;
use crate::keymap::ListKeymap;

use super::BottomPane;
use super::CancellationEvent;
use super::bottom_pane_view::BottomPaneView;
use super::scroll_state::ScrollState;
use super::textarea::TextArea;

/// Identifies each setting row in the unified `/config` view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ConfigSettingId {
    AutoCompactContext,
    Animations,
    VimMode,
    ShowTooltips,
    ApprovalBell,
    ApprovalNativeNotifications,
    AutoRecap,
    AutoResumeOnUsageLimit,
    StatusLineColors,
    AlternateScreen,
    Model,
    Effort,
    WorkflowSize,
    Provider,
    Permissions,
    Personality,
    Theme,
    StatusLine,
    TerminalTitle,
    Keymap,
    ExperimentalFeatures,
    #[cfg(target_os = "windows")]
    SandboxAddReadDir,
}

/// Persisted inline setting updates emitted directly from `/config`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConfigSettingUpdate {
    Animations(bool),
    VimModeDefault(bool),
    ShowTooltips(bool),
    ApprovalBell(bool),
    ApprovalNativeNotifications(bool),
    AutoRecap(bool),
    AutoResumeOnUsageLimit(bool),
    StatusLineColors(bool),
    AlternateScreen(AltScreenMode),
    WorkflowSize(WorkflowSize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConfigItemKind {
    Bool(bool),
    Enum {
        selected: usize,
        options: Vec<&'static str>,
    },
    Submenu {
        value: String,
    },
    #[cfg(target_os = "windows")]
    TextPrompt {
        value: String,
        placeholder: &'static str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfigSettingItem {
    pub(crate) id: ConfigSettingId,
    pub(crate) label: &'static str,
    pub(crate) keywords: &'static str,
    /// Unavailable rows stay searchable and focusable so the footer can explain why.
    pub(crate) disabled_reason: Option<&'static str>,
    pub(crate) kind: ConfigItemKind,
}

const WORKFLOW_SIZES: [(WorkflowSize, &str); 4] = [
    (WorkflowSize::Unrestricted, "unrestricted"),
    (WorkflowSize::Small, "small (aim for <5 agents)"),
    (WorkflowSize::Medium, "medium (aim for <10 agents)"),
    (WorkflowSize::Large, "large (aim for <50 agents)"),
];

impl ConfigSettingItem {
    pub(crate) fn workflow_size(size: WorkflowSize) -> Self {
        Self {
            id: ConfigSettingId::WorkflowSize,
            label: "Dynamic workflow size",
            keywords: "ultracode agents scale guideline",
            disabled_reason: None,
            kind: ConfigItemKind::Enum {
                selected: WORKFLOW_SIZES
                    .iter()
                    .position(|(option, _)| *option == size)
                    .unwrap_or_default(),
                options: WORKFLOW_SIZES.iter().map(|(_, label)| *label).collect(),
            },
        }
    }

    pub(crate) fn approval_notifications(settings: &TuiNotificationSettings) -> [Self; 2] {
        let enabled = match &settings.notifications {
            Notifications::Enabled(enabled) => *enabled,
            Notifications::Custom(events) => {
                events.iter().any(|event| event == "approval-requested")
            }
        };
        let disabled_reason =
            (!enabled).then_some("Approval alerts are disabled by tui.notifications.");
        [
            Self {
                id: ConfigSettingId::ApprovalBell,
                label: "Approval bell",
                keywords: "approval_bell terminal sound beep notifications",
                disabled_reason,
                kind: ConfigItemKind::Bool(settings.approval_bell),
            },
            Self {
                id: ConfigSettingId::ApprovalNativeNotifications,
                label: "Native approval notifications",
                keywords: "approval_native_notifications desktop alerts",
                disabled_reason,
                kind: ConfigItemKind::Bool(settings.approval_native_notifications),
            },
        ]
    }

    fn display_value(&self) -> String {
        match &self.kind {
            ConfigItemKind::Bool(value) => if *value { "on" } else { "off" }.to_string(),
            ConfigItemKind::Enum { selected, options } => options
                .get(*selected)
                .copied()
                .unwrap_or_default()
                .to_string(),
            ConfigItemKind::Submenu { value } => value.clone(),
            #[cfg(target_os = "windows")]
            ConfigItemKind::TextPrompt { value, .. } => value.clone(),
        }
    }

    fn matches_query(&self, query: &str) -> bool {
        let query = query.trim();
        if query.is_empty() {
            return true;
        }
        let needle = query.to_ascii_lowercase();
        self.label.to_ascii_lowercase().contains(&needle)
            || self.keywords.to_ascii_lowercase().contains(&needle)
            || self.display_value().to_ascii_lowercase().contains(&needle)
            || matches!(&self.kind, ConfigItemKind::Enum { options, .. } if options.iter().any(|option| option.contains(&needle)))
    }
}

#[cfg(target_os = "windows")]
struct ActiveTextPrompt {
    item_id: ConfigSettingId,
    label: &'static str,
    placeholder: &'static str,
    input: String,
    error: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConfigTab {
    Status,
    Config,
    Usage,
    Stats,
}

const TABS: [ConfigTab; 4] = [
    ConfigTab::Status,
    ConfigTab::Config,
    ConfigTab::Usage,
    ConfigTab::Stats,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    Tabs,
    Search,
    List,
}

impl BottomPane {
    // Child pickers share the screen until the parent settings view is popped.
    pub(crate) fn config_is_open(&self) -> bool {
        self.view_stack
            .iter()
            .any(|view| view.view_id() == Some("config"))
    }

    pub(crate) fn active_config_mut(&mut self) -> Option<&mut ConfigView> {
        self.view_stack.last_mut()?.as_any_mut()?.downcast_mut()
    }
}

pub(crate) struct ConfigView {
    items: Vec<ConfigSettingItem>,
    filtered_indices: Vec<usize>,
    search: TextArea,
    focus: Focus,
    tab: usize,
    pub(crate) info: Vec<Line<'static>>,
    pub(crate) refresh_pending: bool,
    offset: Cell<usize>,
    page_size: Cell<usize>,
    state: ScrollState,
    complete: bool,
    app_event_tx: AppEventSender,
    keymap: ListKeymap,
    #[cfg(target_os = "windows")]
    text_prompt: Option<ActiveTextPrompt>,
}

impl ConfigView {
    pub(crate) fn new(
        items: Vec<ConfigSettingItem>,
        app_event_tx: AppEventSender,
        keymap: ListKeymap,
    ) -> Self {
        let filtered_indices = (0..items.len()).collect();
        let mut state = ScrollState::new();
        if !items.is_empty() {
            state.selected_idx = Some(0);
        }
        Self {
            items,
            filtered_indices,
            search: TextArea::new(),
            focus: Focus::Search,
            tab: ConfigTab::Config as usize,
            info: Vec::new(),
            refresh_pending: false,
            offset: Cell::default(),
            page_size: Cell::new(1),
            state,
            complete: false,
            app_event_tx,
            keymap,
            #[cfg(target_os = "windows")]
            text_prompt: None,
        }
    }

    pub(crate) fn tab(&self) -> ConfigTab {
        TABS[self.tab]
    }

    pub(crate) fn refresh_items(&mut self, items: Vec<ConfigSettingItem>, keymap: ListKeymap) {
        self.refresh_pending = false;
        self.keymap = keymap;
        if self.items != items {
            #[cfg(target_os = "windows")]
            if let Some(prompt) = &self.text_prompt
                && !items
                    .iter()
                    .any(|item| item.id == prompt.item_id && item.disabled_reason.is_none())
            {
                self.text_prompt = None;
            }
            let selected = self.selected_item_index().map(|i| self.items[i].id);
            self.items = items;
            self.refilter();
            if let Some(index) = self
                .filtered_indices
                .iter()
                .position(|&i| Some(self.items[i].id) == selected)
            {
                self.state.selected_idx = Some(index);
            }
        }
    }

    fn refilter(&mut self) {
        self.filtered_indices = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| item.matches_query(self.search.text()).then_some(idx))
            .collect();
        self.state
            .jump_top(self.filtered_indices.len(), self.page_size.get());
    }

    fn selected_item_index(&self) -> Option<usize> {
        self.state
            .selected_idx
            .and_then(|idx| self.filtered_indices.get(idx).copied())
    }

    fn activate_selected(&mut self, step: isize) {
        let Some(item_idx) = self.selected_item_index() else {
            return;
        };
        let item = &mut self.items[item_idx];
        if item.disabled_reason.is_some() {
            return;
        }
        let item_id = item.id;
        #[cfg(target_os = "windows")]
        let item_label = item.label;
        match &mut item.kind {
            ConfigItemKind::Bool(value) => {
                *value = !*value;
                if let Some(update) = setting_update_for_bool(item_id, *value) {
                    self.app_event_tx
                        .send(AppEvent::PersistConfigSetting(update));
                }
            }
            ConfigItemKind::Enum { selected, options } => {
                if options.is_empty() {
                    return;
                }
                let len = options.len() as isize;
                *selected = ((*selected as isize + step).rem_euclid(len)) as usize;
                let chosen = options[*selected];
                if let Some(update) = setting_update_for_enum(item_id, chosen) {
                    self.app_event_tx
                        .send(AppEvent::PersistConfigSetting(update));
                }
            }
            ConfigItemKind::Submenu { .. } if step > 0 => {
                self.app_event_tx.send(AppEvent::OpenConfigSubmenu(item_id));
            }
            ConfigItemKind::Submenu { .. } => {}
            #[cfg(target_os = "windows")]
            ConfigItemKind::TextPrompt { placeholder, .. } => {
                if step < 0 {
                    return;
                }
                self.text_prompt = Some(ActiveTextPrompt {
                    item_id,
                    label: item_label,
                    placeholder,
                    input: String::new(),
                    error: None,
                });
            }
        }
    }

    #[cfg(target_os = "windows")]
    fn handle_text_prompt_key(&mut self, key_event: KeyEvent) {
        let Some(prompt) = self.text_prompt.as_mut() else {
            return;
        };
        match key_event {
            KeyEvent {
                code: KeyCode::Esc, ..
            } => {
                self.text_prompt = None;
            }
            KeyEvent {
                code: KeyCode::Enter,
                ..
            } => {
                let trimmed = prompt.input.trim();
                if trimmed.is_empty() {
                    prompt.error = Some("Enter an absolute directory path.");
                    return;
                }
                let path = trimmed.to_string();
                let item_id = prompt.item_id;
                self.text_prompt = None;
                self.complete = true;
                if matches!(item_id, ConfigSettingId::SandboxAddReadDir) {
                    self.app_event_tx
                        .send(AppEvent::BeginWindowsSandboxGrantReadRoot { path });
                }
            }
            KeyEvent {
                code: KeyCode::Backspace,
                ..
            } => {
                prompt.input.pop();
                prompt.error = None;
            }
            KeyEvent {
                code: KeyCode::Char(ch),
                modifiers,
                ..
            } if !modifiers.contains(KeyModifiers::CONTROL)
                && !modifiers.contains(KeyModifiers::ALT) =>
            {
                prompt.input.push(ch);
                prompt.error = None;
            }
            _ => {}
        }
    }
}

fn setting_update_for_bool(id: ConfigSettingId, value: bool) -> Option<ConfigSettingUpdate> {
    match id {
        ConfigSettingId::Animations => Some(ConfigSettingUpdate::Animations(value)),
        ConfigSettingId::VimMode => Some(ConfigSettingUpdate::VimModeDefault(value)),
        ConfigSettingId::ShowTooltips => Some(ConfigSettingUpdate::ShowTooltips(value)),
        ConfigSettingId::ApprovalBell => Some(ConfigSettingUpdate::ApprovalBell(value)),
        ConfigSettingId::ApprovalNativeNotifications => {
            Some(ConfigSettingUpdate::ApprovalNativeNotifications(value))
        }
        ConfigSettingId::AutoRecap => Some(ConfigSettingUpdate::AutoRecap(value)),
        ConfigSettingId::AutoResumeOnUsageLimit => {
            Some(ConfigSettingUpdate::AutoResumeOnUsageLimit(value))
        }
        ConfigSettingId::StatusLineColors => Some(ConfigSettingUpdate::StatusLineColors(value)),
        _ => None,
    }
}

fn setting_update_for_enum(id: ConfigSettingId, value: &str) -> Option<ConfigSettingUpdate> {
    match id {
        ConfigSettingId::WorkflowSize => WORKFLOW_SIZES.iter().find_map(|(size, label)| {
            (*label == value).then_some(ConfigSettingUpdate::WorkflowSize(*size))
        }),
        ConfigSettingId::AlternateScreen => {
            let mode = match value {
                "always" => AltScreenMode::Always,
                "never" => AltScreenMode::Never,
                _ => AltScreenMode::Auto,
            };
            Some(ConfigSettingUpdate::AlternateScreen(mode))
        }
        _ => None,
    }
}

impl BottomPaneView for ConfigView {
    fn handle_key_event(&mut self, key_event: KeyEvent) {
        #[cfg(target_os = "windows")]
        if self.text_prompt.is_some() {
            self.handle_text_prompt_key(key_event);
            return;
        }

        if self.focus != Focus::Search && key_event.code == KeyCode::Esc {
            self.complete = true;
            return;
        }
        match self.focus {
            Focus::Tabs => self.handle_tabs(key_event),
            Focus::Search => self.handle_search(key_event),
            Focus::List => self.handle_list(key_event),
        }
    }

    fn handle_paste(&mut self, pasted: String) -> bool {
        #[cfg(target_os = "windows")]
        if let Some(prompt) = &mut self.text_prompt {
            prompt.input.push_str(pasted.trim());
            prompt.error = None;
            return true;
        }
        if self.focus != Focus::Tabs
            && let Some(query) = crate::clipboard_paste::normalize_pasted_search_query(&pasted)
        {
            if self.focus != Focus::Search {
                self.search.set_text_clearing_elements("");
            }
            self.focus = Focus::Search;
            self.search.insert_str(&query);
            self.refilter();
            return true;
        }
        false
    }

    fn keymap_contexts(&self) -> crate::keymap::KeymapContextSet {
        if self.focus == Focus::Search {
            return crate::keymap::KeymapContextSet::default();
        }
        crate::keymap::KeymapContextSet::new(crate::keymap::KeymapContext::List)
    }

    fn view_id(&self) -> Option<&'static str> {
        Some("config")
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn prefer_esc_to_handle_key_event(&self) -> bool {
        true
    }

    fn is_complete(&self) -> bool {
        self.complete
    }

    fn on_ctrl_c(&mut self) -> CancellationEvent {
        self.complete = true;
        CancellationEvent::Handled
    }
}

impl ConfigView {
    fn handle_search(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up => self.focus = Focus::Tabs,
            KeyCode::Down | KeyCode::Enter => {
                if !self.filtered_indices.is_empty() {
                    self.focus = Focus::List;
                    self.state
                        .jump_top(self.filtered_indices.len(), self.page_size.get());
                }
            }
            KeyCode::Esc | KeyCode::Backspace if self.search.text().is_empty() => {
                self.focus = Focus::List
            }
            KeyCode::Esc => {
                self.search.set_text_clearing_elements("");
                self.refilter();
            }
            KeyCode::Tab | KeyCode::BackTab => {}
            _ => {
                self.search.input(key);
                self.refilter();
            }
        }
    }

    fn handle_list(&mut self, key: KeyEvent) {
        let len = self.filtered_indices.len();
        let rows = self.page_size.get();
        match self.keymap.action_for(key) {
            Some(ListAction::MoveUp) if self.state.selected_idx == Some(0) => {
                self.focus = Focus::Search
            }
            Some(ListAction::MoveUp) => self.state.move_up_wrap(len),
            Some(ListAction::MoveDown) => self.state.move_down_wrap(len),
            Some(ListAction::PageUp) => self.state.page_up_clamped(len, rows),
            Some(ListAction::PageDown) => self.state.page_down_clamped(len, rows),
            Some(ListAction::JumpTop) => self.state.jump_top(len, rows),
            Some(ListAction::JumpBottom) => self.state.jump_bottom(len, rows),
            Some(ListAction::Cancel) => self.complete = true,
            Some(ListAction::MoveLeft) => self.activate_selected(/*step*/ -1),
            Some(ListAction::MoveRight | ListAction::Accept) => {
                self.activate_selected(/*step*/ 1)
            }
            None if key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('u') => {
                self.state.page_up_clamped(len, rows.div_ceil(2));
            }
            None if key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('d') => {
                self.state.page_down_clamped(len, rows.div_ceil(2));
            }
            None => {
                if let KeyCode::Char(ch) = key.code
                    && !crate::key_hint::has_ctrl_or_alt(key.modifiers)
                {
                    if ch == ' ' {
                        self.activate_selected(/*step*/ 1);
                    } else {
                        self.focus = Focus::Search;
                        self.search.set_text_clearing_elements("");
                        if ch != '/' {
                            self.search.input(key);
                        }
                        self.refilter();
                    }
                }
            }
        }
        self.state.ensure_visible(len, rows);
    }

    fn handle_tabs(&mut self, key: KeyEvent) {
        let action = self.keymap.action_for(key);
        let previous = key.code == KeyCode::BackTab
            || (key.code == KeyCode::Tab && key.modifiers.contains(KeyModifiers::SHIFT));
        if previous || action == Some(ListAction::MoveLeft) {
            self.tab = (self.tab + TABS.len() - 1) % TABS.len();
        } else if key.code == KeyCode::Tab || action == Some(ListAction::MoveRight) {
            self.tab = (self.tab + 1) % TABS.len();
        } else if self.tab() == ConfigTab::Config {
            if matches!(action, Some(ListAction::MoveDown | ListAction::Accept)) {
                self.focus = Focus::Search;
            }
            return;
        } else {
            let offset = self.offset.get();
            self.offset.set(match action {
                Some(ListAction::MoveDown) => offset.saturating_add(1),
                Some(ListAction::MoveUp) => offset.saturating_sub(1),
                Some(ListAction::PageDown) => offset.saturating_add(self.page_size.get()),
                Some(ListAction::PageUp) => offset.saturating_sub(self.page_size.get()),
                Some(ListAction::JumpTop) => 0,
                Some(ListAction::JumpBottom) => usize::MAX,
                _ => offset,
            });
            return;
        }
        self.offset.set(0);
    }
}

#[cfg(test)]
#[path = "config_view_tests.rs"]
mod tests;
