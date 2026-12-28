//! Claude Code-style unified `/config` settings panel.
//!
//! Renders a searchable two-column list of settings (`label` on the left, live
//! `value` on the right) where boolean toggles and enums persist directly to
//! `config.toml` and submenu rows open dedicated pickers.

use codex_config::types::AltScreenMode;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Widget;

use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::key_hint;
use crate::keymap::ListAction;
use crate::keymap::ListKeymap;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::render::Insets;
use crate::render::RectExt as _;
use crate::render::renderable::ColumnRenderable;
use crate::render::renderable::Renderable;
use crate::style::accent_style;
use crate::width::display_width;

use super::CancellationEvent;
use super::bottom_pane_view::BottomPaneView;
use super::popup_consts::MAX_POPUP_ROWS;
use super::scroll_state::ScrollState;
use super::selection_popup_common::render_menu_surface;

/// Identifies each setting row in the unified `/config` view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ConfigSettingId {
    AutoCompactContext,
    Animations,
    VimMode,
    ShowTooltips,
    AutoRecap,
    ShowRawReasoning,
    StatusLineColors,
    AlternateScreen,
    Model,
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
    #[cfg(target_os = "windows")]
    ElevateSandbox,
}

/// Persisted inline setting updates emitted directly from `/config`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConfigSettingUpdate {
    Animations(bool),
    VimModeDefault(bool),
    ShowTooltips(bool),
    AutoRecap(bool),
    ShowRawReasoning(bool),
    StatusLineColors(bool),
    AlternateScreen(AltScreenMode),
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
    pub(crate) kind: ConfigItemKind,
}

impl ConfigSettingItem {
    fn display_value(&self) -> String {
        match &self.kind {
            ConfigItemKind::Bool(value) => value.to_string(),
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

pub(crate) struct ConfigView {
    items: Vec<ConfigSettingItem>,
    filtered_indices: Vec<usize>,
    search_query: String,
    search_focused: bool,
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
            search_query: String::new(),
            search_focused: false,
            state,
            complete: false,
            app_event_tx,
            keymap,
            #[cfg(target_os = "windows")]
            text_prompt: None,
        }
    }

    fn refilter(&mut self) {
        let previous_item = self
            .state
            .selected_idx
            .and_then(|idx| self.filtered_indices.get(idx).copied());
        self.filtered_indices = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| item.matches_query(&self.search_query).then_some(idx))
            .collect();
        if self.filtered_indices.is_empty() {
            self.state.selected_idx = None;
            self.state.scroll_top = 0;
        } else {
            let next_idx = previous_item
                .and_then(|prev| self.filtered_indices.iter().position(|&i| i == prev))
                .unwrap_or(0);
            self.state.selected_idx = Some(next_idx);
            let visible = MAX_POPUP_ROWS.min(self.filtered_indices.len());
            self.state
                .ensure_visible(self.filtered_indices.len(), visible);
        }
    }

    fn move_up(&mut self) {
        let len = self.filtered_indices.len();
        if len == 0 {
            return;
        }
        self.state.move_up_wrap(len);
        self.state.ensure_visible(len, MAX_POPUP_ROWS.min(len));
    }

    fn move_down(&mut self) {
        let len = self.filtered_indices.len();
        if len == 0 {
            return;
        }
        self.state.move_down_wrap(len);
        self.state.ensure_visible(len, MAX_POPUP_ROWS.min(len));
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
        let item_id = self.items[item_idx].id;
        #[cfg(target_os = "windows")]
        let item_label = self.items[item_idx].label;
        match &mut self.items[item_idx].kind {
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
            ConfigItemKind::Submenu { .. } => {
                self.complete = true;
                self.app_event_tx.send(AppEvent::OpenConfigSubmenu(item_id));
            }
            #[cfg(target_os = "windows")]
            ConfigItemKind::TextPrompt { placeholder, .. } => {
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

    fn header(&self) -> ColumnRenderable<'static> {
        let mut header = ColumnRenderable::new();
        header.push(Line::from(vec![
            "Settings".bold(),
            " · ".dim(),
            "Config".cyan().bold(),
        ]));
        header.push(Line::from(
            "Configure Codex settings (saved to config.toml).".dim(),
        ));
        header
    }

    fn search_line(&self, width: u16) -> Line<'static> {
        let line = if self.search_query.is_empty() && !self.search_focused {
            Line::from(vec!["⌕ ".dim(), "Search settings…".dim()])
        } else if self.search_query.is_empty() {
            Line::from(vec!["⌕ ".cyan(), "Type to filter…".dim()])
        } else {
            Line::from(vec![
                "⌕ ".cyan(),
                self.search_query.clone().into(),
                if self.search_focused {
                    "▏".cyan()
                } else {
                    "".into()
                },
            ])
        };
        truncate_line_with_ellipsis_if_overflow(line, usize::from(width))
    }

    fn footer_line(&self) -> Line<'static> {
        #[cfg(target_os = "windows")]
        if self.text_prompt.is_some() {
            return Line::from(vec![
                "Enter".cyan(),
                " apply".dim(),
                " · ".dim(),
                key_hint::plain(KeyCode::Esc).into(),
                " back".dim(),
            ]);
        }
        if self.search_focused || !self.search_query.is_empty() {
            Line::from(vec![
                "Type to filter".dim(),
                " · ".dim(),
                "↑/↓".cyan(),
                " select".dim(),
                " · ".dim(),
                "Enter".cyan(),
                " change".dim(),
                " · ".dim(),
                key_hint::plain(KeyCode::Esc).into(),
                " clear".dim(),
            ])
        } else {
            Line::from(vec![
                "Space/Enter".cyan(),
                " change".dim(),
                " · ".dim(),
                "←/→".cyan(),
                " cycle".dim(),
                " · ".dim(),
                "/".cyan(),
                " search".dim(),
                " · ".dim(),
                key_hint::plain(KeyCode::Esc).into(),
                " close".dim(),
            ])
        }
    }

    fn build_lines(&self, width: u16) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        let width_usize = usize::from(width);

        #[cfg(target_os = "windows")]
        if let Some(prompt) = &self.text_prompt {
            lines.push(Line::from(prompt.label.bold()));
            lines.push(Line::from(prompt.placeholder.dim()));
            lines.push(Line::from(""));
            let input_line = if prompt.input.is_empty() {
                Line::from(vec!["› ".cyan(), "C:\\path\\to\\dir".dim()])
            } else {
                Line::from(vec!["› ".cyan(), prompt.input.clone().into(), "▏".cyan()])
            };
            lines.push(truncate_line_with_ellipsis_if_overflow(
                input_line,
                width_usize,
            ));
            if let Some(error) = prompt.error {
                lines.push(Line::from(error.red()));
            }
            lines.push(Line::from(""));
            lines.push(self.footer_line());
            return lines;
        }

        lines.push(self.search_line(width));
        lines.push(Line::from(""));

        let total = self.filtered_indices.len();
        if total == 0 {
            lines.push(Line::from(
                format!("No settings match \"{}\"", self.search_query)
                    .dim()
                    .italic(),
            ));
            lines.push(Line::from(""));
            lines.push(self.footer_line());
            return lines;
        }

        let visible_cap = MAX_POPUP_ROWS.min(total);
        let scroll_top = self.state.scroll_top.min(total.saturating_sub(visible_cap));
        let label_col_width = width_usize.saturating_sub(22).clamp(16, 38);

        if scroll_top > 0 {
            lines.push(Line::from(format!("↑ {scroll_top} more above").dim()));
        }

        for (offset, &item_idx) in self.filtered_indices[scroll_top..scroll_top + visible_cap]
            .iter()
            .enumerate()
        {
            let visible_idx = scroll_top + offset;
            let is_selected = self.state.selected_idx == Some(visible_idx);
            let item = &self.items[item_idx];
            let pointer = if is_selected { "› " } else { "  " };
            let raw_label = format!("{pointer}{}", item.label);
            let label_width = display_width(&raw_label);
            let padded_label = if label_width < label_col_width {
                format!("{raw_label}{}", " ".repeat(label_col_width - label_width))
            } else {
                format!("{raw_label} ")
            };
            let value_text = item.display_value();
            let row_line = if is_selected {
                Line::from(vec![
                    Span::styled(padded_label, accent_style()),
                    Span::styled(value_text, accent_style()),
                ])
            } else {
                Line::from(vec![Span::from(padded_label), value_text.dim()])
            };
            lines.push(truncate_line_with_ellipsis_if_overflow(
                row_line,
                width_usize,
            ));
        }

        let remaining_below = total.saturating_sub(scroll_top + visible_cap);
        if remaining_below > 0 {
            lines.push(Line::from(format!("↓ {remaining_below} more below").dim()));
        }

        lines.push(Line::from(""));
        lines.push(self.footer_line());
        lines
    }
}

fn setting_update_for_bool(id: ConfigSettingId, value: bool) -> Option<ConfigSettingUpdate> {
    match id {
        ConfigSettingId::Animations => Some(ConfigSettingUpdate::Animations(value)),
        ConfigSettingId::VimMode => Some(ConfigSettingUpdate::VimModeDefault(value)),
        ConfigSettingId::ShowTooltips => Some(ConfigSettingUpdate::ShowTooltips(value)),
        ConfigSettingId::AutoRecap => Some(ConfigSettingUpdate::AutoRecap(value)),
        ConfigSettingId::ShowRawReasoning => Some(ConfigSettingUpdate::ShowRawReasoning(value)),
        ConfigSettingId::StatusLineColors => Some(ConfigSettingUpdate::StatusLineColors(value)),
        _ => None,
    }
}

fn setting_update_for_enum(id: ConfigSettingId, value: &str) -> Option<ConfigSettingUpdate> {
    match id {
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

        if matches!(key_event.code, KeyCode::Esc) {
            if !self.search_query.is_empty() {
                self.search_query.clear();
                self.search_focused = false;
                self.refilter();
            } else if self.search_focused {
                self.search_focused = false;
            } else {
                self.complete = true;
            }
            return;
        }

        if !self.search_focused {
            match self.keymap.action_for(key_event) {
                Some(ListAction::MoveUp) => {
                    self.move_up();
                    return;
                }
                Some(ListAction::MoveDown) => {
                    self.move_down();
                    return;
                }
                Some(ListAction::PageUp) => {
                    let len = self.filtered_indices.len();
                    self.state.page_up_clamped(len, MAX_POPUP_ROWS.min(len));
                    return;
                }
                Some(ListAction::PageDown) => {
                    let len = self.filtered_indices.len();
                    self.state.page_down_clamped(len, MAX_POPUP_ROWS.min(len));
                    return;
                }
                Some(ListAction::JumpTop) => {
                    let len = self.filtered_indices.len();
                    self.state.jump_top(len, MAX_POPUP_ROWS.min(len));
                    return;
                }
                Some(ListAction::JumpBottom) => {
                    let len = self.filtered_indices.len();
                    self.state.jump_bottom(len, MAX_POPUP_ROWS.min(len));
                    return;
                }
                Some(ListAction::Cancel) => {
                    self.complete = true;
                    return;
                }
                Some(ListAction::MoveLeft)
                | Some(ListAction::MoveRight)
                | Some(ListAction::Accept)
                | None => {}
            }
        }

        match key_event {
            KeyEvent {
                code: KeyCode::Up, ..
            } => {
                self.search_focused = false;
                self.move_up();
            }
            KeyEvent {
                code: KeyCode::Down,
                ..
            } => {
                self.search_focused = false;
                self.move_down();
            }
            KeyEvent {
                code: KeyCode::Enter,
                ..
            } => {
                self.activate_selected(/*step*/ 1);
            }
            KeyEvent {
                code: KeyCode::Char(' '),
                modifiers: KeyModifiers::NONE,
                ..
            } if !self.search_focused => {
                self.activate_selected(/*step*/ 1);
            }
            KeyEvent {
                code: KeyCode::Right,
                ..
            } if !self.search_focused => {
                self.activate_selected(/*step*/ 1);
            }
            KeyEvent {
                code: KeyCode::Left,
                ..
            } if !self.search_focused => {
                self.activate_selected(/*step*/ -1);
            }
            KeyEvent {
                code: KeyCode::Char('/'),
                modifiers: KeyModifiers::NONE,
                ..
            } if !self.search_focused => {
                self.search_focused = true;
            }
            KeyEvent {
                code: KeyCode::Backspace,
                ..
            } => {
                if self.search_query.pop().is_some() {
                    self.refilter();
                }
            }
            KeyEvent {
                code: KeyCode::Char(ch),
                modifiers,
                ..
            } if !modifiers.contains(KeyModifiers::CONTROL)
                && !modifiers.contains(KeyModifiers::ALT) =>
            {
                self.search_focused = true;
                self.search_query.push(ch);
                self.refilter();
            }
            _ => {}
        }
    }

    fn is_complete(&self) -> bool {
        self.complete
    }

    fn on_ctrl_c(&mut self) -> CancellationEvent {
        self.complete = true;
        CancellationEvent::Handled
    }
}

impl Renderable for ConfigView {
    fn desired_height(&self, width: u16) -> u16 {
        let inner_width = width.saturating_sub(4).max(1);
        let header_height = self.header().desired_height(inner_width);
        let body_height = self.build_lines(inner_width).len() as u16;
        // 2 rows padding from menu surface + 1 blank line between header and body.
        header_height.saturating_add(body_height).saturating_add(3)
    }

    fn render(&self, area: Rect, buf: &mut Buffer) {
        if area.height == 0 || area.width == 0 {
            return;
        }
        let content_area = render_menu_surface(area, buf);
        let inner = content_area.inset(Insets::vh(/*vertical*/ 0, /*horizontal*/ 1));
        if inner.height == 0 || inner.width == 0 {
            return;
        }

        let header = self.header();
        let header_height = header.desired_height(inner.width).min(inner.height);
        let header_rect = Rect {
            height: header_height,
            ..inner
        };
        header.render(header_rect, buf);

        let body_y = inner.y.saturating_add(header_height).saturating_add(1);
        let body_height = inner.bottom().saturating_sub(body_y);
        if body_height == 0 {
            return;
        }
        let lines = self.build_lines(inner.width);
        for (idx, line) in lines.into_iter().take(usize::from(body_height)).enumerate() {
            let row_rect = Rect {
                x: inner.x,
                y: body_y.saturating_add(idx as u16),
                width: inner.width,
                height: 1,
            };
            line.render(row_rect, buf);
        }
    }
}

#[cfg(test)]
#[path = "config_view_tests.rs"]
mod tests;
