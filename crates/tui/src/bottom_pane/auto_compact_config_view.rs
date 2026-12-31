//! Per-model auto-compaction threshold editor opened from `/config`.
//!
//! Writes changes to `[model_auto_compact_token_limits]` in `config.toml`:
//! - positive integer: override auto-compact threshold in tokens
//! - `0`: disable auto-compaction for that model
//! - cleared (`None`): inherit global `model_auto_compact_token_limit` or catalog default

use std::cell::Cell;

use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Widget;

use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::keymap::ListAction;
use crate::keymap::ListKeymap;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::render::renderable::Renderable;
use crate::status::format_tokens_compact;
use crate::style::accent_style;
use crate::width::display_width;

use super::CancellationEvent;
use super::bottom_pane_view::BottomPaneView;
use super::full_screen;
use super::popup_consts::MAX_POPUP_ROWS;
use super::scroll_state::ScrollState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModelAutoCompactEntry {
    pub(crate) slug: String,
    pub(crate) display_name: String,
    pub(crate) is_current: bool,
    pub(crate) context_window: Option<i64>,
    pub(crate) catalog_default_limit: Option<i64>,
    pub(crate) configured_limit: Option<i64>,
}

impl ModelAutoCompactEntry {
    pub(crate) fn effective_default_limit(&self, global_limit: Option<i64>) -> Option<i64> {
        let context_limit = self.context_window.map(|window| (window * 9) / 10);
        let base_limit = global_limit.or(self.catalog_default_limit);
        match (base_limit, context_limit) {
            (Some(limit), _) if limit <= 0 => None,
            (Some(limit), Some(cap)) => Some(limit.min(cap)),
            (Some(limit), None) => Some(limit),
            (None, Some(cap)) => Some(cap),
            (None, None) => None,
        }
    }

    pub(crate) fn display_value(&self, global_limit: Option<i64>) -> String {
        match self.configured_limit {
            Some(limit) if limit <= 0 => "off".to_string(),
            Some(limit) => format!("{} tokens", format_tokens_compact(limit)),
            None => match self.effective_default_limit(global_limit) {
                Some(default_limit) => {
                    format!("default ({})", format_tokens_compact(default_limit))
                }
                None => "default".to_string(),
            },
        }
    }

    fn matches_query(&self, query: &str) -> bool {
        let query = query.trim();
        if query.is_empty() {
            return true;
        }
        let needle = query.to_ascii_lowercase();
        self.slug.to_ascii_lowercase().contains(&needle)
            || self.display_name.to_ascii_lowercase().contains(&needle)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ThresholdChoice {
    Default,
    Off,
    Tokens { label: String, value: i64 },
    Custom,
}

struct ModelEditorState {
    entry_idx: usize,
    choices: Vec<ThresholdChoice>,
    selected_choice: usize,
    custom_input: Option<String>,
    custom_error: Option<&'static str>,
}

pub(crate) struct AutoCompactConfigView {
    entries: Vec<ModelAutoCompactEntry>,
    filtered_indices: Vec<usize>,
    global_limit: Option<i64>,
    search_query: String,
    search_focused: bool,
    state: ScrollState,
    page_size: Cell<usize>,
    editor: Option<ModelEditorState>,
    complete: bool,
    app_event_tx: AppEventSender,
    keymap: ListKeymap,
}

impl AutoCompactConfigView {
    pub(crate) fn new(
        entries: Vec<ModelAutoCompactEntry>,
        global_limit: Option<i64>,
        app_event_tx: AppEventSender,
        keymap: ListKeymap,
    ) -> Self {
        let filtered_indices = (0..entries.len()).collect();
        let mut state = ScrollState::new();
        if !entries.is_empty() {
            state.selected_idx = Some(0);
        }
        Self {
            entries,
            filtered_indices,
            global_limit,
            search_query: String::new(),
            search_focused: false,
            state,
            page_size: Cell::new(MAX_POPUP_ROWS),
            editor: None,
            complete: false,
            app_event_tx,
            keymap,
        }
    }

    fn refilter(&mut self) {
        let previous = self
            .state
            .selected_idx
            .and_then(|idx| self.filtered_indices.get(idx).copied());
        self.filtered_indices = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| entry.matches_query(&self.search_query).then_some(idx))
            .collect();
        if self.filtered_indices.is_empty() {
            self.state.selected_idx = None;
            self.state.scroll_top = 0;
        } else {
            let next_idx = previous
                .and_then(|prev| self.filtered_indices.iter().position(|&i| i == prev))
                .unwrap_or(0);
            self.state.selected_idx = Some(next_idx);
            let visible = self.page_size.get().min(self.filtered_indices.len());
            self.state
                .ensure_visible(self.filtered_indices.len(), visible);
        }
    }

    fn open_editor_for_selected(&mut self) {
        let Some(entry_idx) = self
            .state
            .selected_idx
            .and_then(|idx| self.filtered_indices.get(idx).copied())
        else {
            return;
        };
        let entry = &self.entries[entry_idx];
        let choices = build_threshold_choices(entry);
        let selected_choice = match entry.configured_limit {
            None => 0,
            Some(limit) if limit <= 0 => 1,
            Some(limit) => choices
                .iter()
                .position(|choice| matches!(choice, ThresholdChoice::Tokens { value, .. } if *value == limit))
                .unwrap_or(choices.len().saturating_sub(1)),
        };
        self.editor = Some(ModelEditorState {
            entry_idx,
            choices,
            selected_choice,
            custom_input: None,
            custom_error: None,
        });
    }

    fn commit_limit(&mut self, entry_idx: usize, limit: Option<i64>) {
        let slug = self.entries[entry_idx].slug.clone();
        self.entries[entry_idx].configured_limit = limit;
        self.editor = None;
        self.app_event_tx
            .send(AppEvent::PersistModelAutoCompactLimit { model: slug, limit });
    }

    fn handle_editor_key(&mut self, key_event: KeyEvent) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };

        if let Some(input) = editor.custom_input.as_mut() {
            match key_event {
                KeyEvent {
                    code: KeyCode::Esc, ..
                } => {
                    editor.custom_input = None;
                    editor.custom_error = None;
                }
                KeyEvent {
                    code: KeyCode::Enter,
                    ..
                } => match parse_token_limit_input(input) {
                    Ok(limit) => {
                        let entry_idx = editor.entry_idx;
                        self.commit_limit(entry_idx, Some(limit));
                    }
                    Err(err) => {
                        editor.custom_error = Some(err);
                    }
                },
                KeyEvent {
                    code: KeyCode::Backspace,
                    ..
                } => {
                    input.pop();
                    editor.custom_error = None;
                }
                KeyEvent {
                    code: KeyCode::Char(ch),
                    modifiers,
                    ..
                } if !modifiers.contains(KeyModifiers::CONTROL)
                    && !modifiers.contains(KeyModifiers::ALT) =>
                {
                    input.push(ch);
                    editor.custom_error = None;
                }
                _ => {}
            }
            return;
        }

        match key_event {
            KeyEvent {
                code: KeyCode::Esc, ..
            } => {
                self.editor = None;
            }
            KeyEvent {
                code: KeyCode::Up, ..
            } => {
                if !editor.choices.is_empty() {
                    editor.selected_choice = if editor.selected_choice == 0 {
                        editor.choices.len() - 1
                    } else {
                        editor.selected_choice - 1
                    };
                }
            }
            KeyEvent {
                code: KeyCode::Down,
                ..
            } => {
                if !editor.choices.is_empty() {
                    editor.selected_choice = (editor.selected_choice + 1) % editor.choices.len();
                }
            }
            KeyEvent {
                code: KeyCode::Enter | KeyCode::Char(' '),
                ..
            } => {
                let entry_idx = editor.entry_idx;
                let choice = editor.choices.get(editor.selected_choice).cloned();
                match choice {
                    Some(ThresholdChoice::Default) => self.commit_limit(entry_idx, None),
                    Some(ThresholdChoice::Off) => self.commit_limit(entry_idx, Some(0)),
                    Some(ThresholdChoice::Tokens { value, .. }) => {
                        self.commit_limit(entry_idx, Some(value))
                    }
                    Some(ThresholdChoice::Custom) => {
                        if let Some(editor) = self.editor.as_mut() {
                            let initial = self.entries[entry_idx]
                                .configured_limit
                                .filter(|&limit| limit > 0)
                                .map(|limit| limit.to_string())
                                .unwrap_or_default();
                            editor.custom_input = Some(initial);
                            editor.custom_error = None;
                        }
                    }
                    None => {}
                }
            }
            _ => {}
        }
    }

    fn header(&self) -> Vec<Line<'static>> {
        let mut header = Vec::new();
        if let Some(editor) = &self.editor {
            let entry = &self.entries[editor.entry_idx];
            header.push(Line::from(vec![
                "Auto-compact context".bold(),
                " · ".dim(),
                entry.slug.clone().cyan().bold(),
            ]));
            let window_label = entry
                .context_window
                .map(format_tokens_compact)
                .unwrap_or_else(|| "unknown".to_string());
            let current = entry.display_value(self.global_limit);
            header.push(Line::from(
                format!("Context window: {window_label} · Current: {current}").dim(),
            ));
        } else {
            header.push(Line::from(vec![
                "Settings".bold(),
                " · ".dim(),
                "Auto-compact context".cyan().bold(),
            ]));
            header.push(Line::from(
                "Per-model auto-compact limits in config.toml (0 = off).".dim(),
            ));
        }
        header
    }

    fn build_lines(&self, width: u16, height: usize) -> Vec<Line<'static>> {
        let width_usize = usize::from(width);
        let mut lines = Vec::new();

        if let Some(editor) = &self.editor {
            if let Some(input) = &editor.custom_input {
                lines.push(Line::from(
                    "Enter token limit (e.g. 200000, 200k, 1.2m, or 0 to disable):".dim(),
                ));
                let input_line = if input.is_empty() {
                    Line::from(vec!["› ".cyan(), "200k".dim()])
                } else {
                    Line::from(vec!["› ".cyan(), input.clone().into(), "▏".cyan()])
                };
                lines.push(truncate_line_with_ellipsis_if_overflow(
                    input_line,
                    width_usize,
                ));
                if let Some(error) = editor.custom_error {
                    lines.push(Line::from(error.red()));
                }
                let skip = lines.len().saturating_sub(height);
                return lines.into_iter().skip(skip).collect();
            }

            let entry = &self.entries[editor.entry_idx];
            let default_summary = entry
                .effective_default_limit(self.global_limit)
                .map(|limit| format!("inherit ({})", format_tokens_compact(limit)))
                .unwrap_or_else(|| "inherit global / catalog".to_string());
            let start = (editor.selected_choice + 1).saturating_sub(height);
            for (idx, choice) in editor.choices.iter().enumerate().skip(start).take(height) {
                let is_selected = idx == editor.selected_choice;
                let pointer = if is_selected { "› " } else { "  " };
                let (label, detail) = match choice {
                    ThresholdChoice::Default => ("Default".to_string(), default_summary.clone()),
                    ThresholdChoice::Off => (
                        "Off (disable)".to_string(),
                        "sets 0 in config.toml".to_string(),
                    ),
                    ThresholdChoice::Tokens { label, value } => {
                        (label.clone(), format!("{value} tokens"))
                    }
                    ThresholdChoice::Custom => (
                        "Custom token limit…".to_string(),
                        "type number (e.g. 160k)".to_string(),
                    ),
                };
                let label_col_width = width_usize.saturating_sub(24).clamp(16, 30);
                let raw_label = format!("{pointer}{label}");
                let label_width = display_width(&raw_label);
                let padded_label = if label_width < label_col_width {
                    format!("{raw_label}{}", " ".repeat(label_col_width - label_width))
                } else {
                    format!("{raw_label} ")
                };
                let row = if is_selected {
                    Line::from(vec![
                        Span::styled(padded_label, accent_style()),
                        Span::styled(detail, accent_style()),
                    ])
                } else {
                    Line::from(vec![Span::from(padded_label), detail.dim()])
                };
                lines.push(truncate_line_with_ellipsis_if_overflow(row, width_usize));
            }
            return lines;
        }

        let search_line = if self.search_query.is_empty() && !self.search_focused {
            Line::from(vec!["⌕ ".dim(), "Filter models…".dim()])
        } else if self.search_query.is_empty() {
            Line::from(vec!["⌕ ".cyan(), "Type model name…".dim()])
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
        if height >= 2 || self.search_focused {
            lines.push(truncate_line_with_ellipsis_if_overflow(
                search_line,
                width_usize,
            ));
            if height >= 4 {
                lines.push(Line::default());
            }
        }
        let total = self.filtered_indices.len();
        if total == 0 {
            lines.push(Line::from(
                format!("No models match \"{}\"", self.search_query)
                    .dim()
                    .italic(),
            ));
        } else {
            let space = height.saturating_sub(lines.len());
            let overflow = total > space && space >= 4;
            let visible_cap = space.saturating_sub(2 * usize::from(overflow)).min(total);
            self.page_size.set(visible_cap.max(1));
            let mut state = self.state;
            state.ensure_visible(total, visible_cap);
            let scroll_top = state.scroll_top.min(total.saturating_sub(visible_cap));
            let label_col_width = width_usize.saturating_sub(24).clamp(18, 40);

            if overflow {
                lines.push(if scroll_top > 0 {
                    format!("  ↑ {scroll_top} more").dim().into()
                } else {
                    Line::default()
                });
            }
            for (offset, &entry_idx) in self.filtered_indices[scroll_top..scroll_top + visible_cap]
                .iter()
                .enumerate()
            {
                let visible_idx = scroll_top + offset;
                let is_selected = self.state.selected_idx == Some(visible_idx);
                let entry = &self.entries[entry_idx];
                let pointer = if is_selected { "› " } else { "  " };
                let suffix = if entry.is_current { " (current)" } else { "" };
                let raw_label = format!("{pointer}{}{suffix}", entry.slug);
                let label_width = display_width(&raw_label);
                let padded_label = if label_width < label_col_width {
                    format!("{raw_label}{}", " ".repeat(label_col_width - label_width))
                } else {
                    format!("{raw_label} ")
                };
                let value = entry.display_value(self.global_limit);
                let row = if is_selected {
                    Line::from(vec![
                        Span::styled(padded_label, accent_style()),
                        Span::styled(value, accent_style()),
                    ])
                } else {
                    Line::from(vec![Span::from(padded_label), value.dim()])
                };
                lines.push(truncate_line_with_ellipsis_if_overflow(row, width_usize));
            }
            let remaining_below = total.saturating_sub(scroll_top + visible_cap);
            if overflow && remaining_below > 0 {
                lines.push(Line::from(format!("  ↓ {remaining_below} more").dim()));
            }
        }

        lines
    }
}

fn build_threshold_choices(entry: &ModelAutoCompactEntry) -> Vec<ThresholdChoice> {
    let mut choices = vec![ThresholdChoice::Default, ThresholdChoice::Off];
    if let Some(window) = entry.context_window
        && window >= 8_000
    {
        for pct in [50_i64, 75, 85, 90] {
            let raw = (window * pct) / 100;
            let rounded = ((raw + 500) / 1_000) * 1_000;
            if rounded > 0
                && !choices.iter().any(|existing| {
                    matches!(existing, ThresholdChoice::Tokens { value, .. } if *value == rounded)
                })
            {
                choices.push(ThresholdChoice::Tokens {
                    label: format!("{} ({pct}%)", format_tokens_compact(rounded)),
                    value: rounded,
                });
            }
        }
    } else {
        for tokens in [64_000_i64, 128_000, 200_000, 320_000] {
            choices.push(ThresholdChoice::Tokens {
                label: format_tokens_compact(tokens),
                value: tokens,
            });
        }
    }
    choices.push(ThresholdChoice::Custom);
    choices
}

/// Parse user-entered token limit strings like `"0"`, `"200000"`, `"200k"`, `"1.5m"`.
pub(crate) fn parse_token_limit_input(input: &str) -> Result<i64, &'static str> {
    let cleaned = input.trim().replace(['_', ',', ' '], "");
    if cleaned.is_empty() {
        return Err("Enter a token count (e.g. 200k) or 0 to disable.");
    }
    let lower = cleaned.to_ascii_lowercase();
    let (number_part, multiplier) = if let Some(prefix) = lower.strip_suffix('k') {
        (prefix, 1_000.0_f64)
    } else if let Some(prefix) = lower.strip_suffix('m') {
        (prefix, 1_000_000.0_f64)
    } else {
        (lower.as_str(), 1.0_f64)
    };
    let parsed: f64 = number_part
        .parse()
        .map_err(|_| "Invalid number; try e.g. 160000, 160k, 1.2m, or 0.")?;
    if !parsed.is_finite() || parsed < 0.0 {
        return Err("Token limit must be 0 or a positive number.");
    }
    let scaled = (parsed * multiplier).round();
    if scaled > i64::MAX as f64 {
        return Err("Token limit is too large.");
    }
    Ok(scaled as i64)
}

impl BottomPaneView for AutoCompactConfigView {
    fn prefer_esc_to_handle_key_event(&self) -> bool {
        true
    }

    fn handle_key_event(&mut self, key_event: KeyEvent) {
        if self.editor.is_some() {
            self.handle_editor_key(key_event);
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
                    let len = self.filtered_indices.len();
                    if len > 0 {
                        self.state.move_up_wrap(len);
                        self.state
                            .ensure_visible(len, self.page_size.get().min(len));
                    }
                    return;
                }
                Some(ListAction::MoveDown) => {
                    let len = self.filtered_indices.len();
                    if len > 0 {
                        self.state.move_down_wrap(len);
                        self.state
                            .ensure_visible(len, self.page_size.get().min(len));
                    }
                    return;
                }
                Some(ListAction::Cancel) => {
                    self.complete = true;
                    return;
                }
                Some(ListAction::PageUp) => {
                    let len = self.filtered_indices.len();
                    self.state
                        .page_up_clamped(len, self.page_size.get().min(len));
                    return;
                }
                Some(ListAction::PageDown) => {
                    let len = self.filtered_indices.len();
                    self.state
                        .page_down_clamped(len, self.page_size.get().min(len));
                    return;
                }
                Some(ListAction::JumpTop) => {
                    let len = self.filtered_indices.len();
                    self.state.jump_top(len, self.page_size.get().min(len));
                    return;
                }
                Some(ListAction::JumpBottom) => {
                    let len = self.filtered_indices.len();
                    self.state.jump_bottom(len, self.page_size.get().min(len));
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
                let len = self.filtered_indices.len();
                if len > 0 {
                    self.state.move_up_wrap(len);
                    self.state
                        .ensure_visible(len, self.page_size.get().min(len));
                }
            }
            KeyEvent {
                code: KeyCode::Down,
                ..
            } => {
                self.search_focused = false;
                let len = self.filtered_indices.len();
                if len > 0 {
                    self.state.move_down_wrap(len);
                    self.state
                        .ensure_visible(len, self.page_size.get().min(len));
                }
            }
            KeyEvent {
                code: KeyCode::Enter,
                ..
            } => {
                self.open_editor_for_selected();
            }
            KeyEvent {
                code: KeyCode::Char(' '),
                modifiers: KeyModifiers::NONE,
                ..
            } if !self.search_focused => {
                self.open_editor_for_selected();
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

impl Renderable for AutoCompactConfigView {
    fn desired_height(&self, _width: u16) -> u16 {
        u16::MAX
    }

    fn render(&self, area: Rect, buf: &mut Buffer) {
        if area.is_empty() {
            return;
        }
        let height = usize::from(area.height);
        let keys = match &self.editor {
            Some(editor) if editor.custom_input.is_some() => {
                vec![("Enter", "save"), ("Esc", "back")]
            }
            Some(_) => vec![("Space/Enter", "select"), ("Esc", "back")],
            None => vec![("Enter", "configure"), ("/", "filter"), ("Esc", "back")],
        };
        let footer = full_screen::shortcuts(keys, "Esc", usize::from(area.width), height);
        let available = full_screen::body_height(height, footer.len());
        let mut lines = self
            .header()
            .into_iter()
            .take(available.saturating_sub(2))
            .map(|line| truncate_line_with_ellipsis_if_overflow(line, usize::from(area.width)))
            .collect::<Vec<_>>();
        if available >= 5 {
            lines.push(Line::default());
        }
        lines.extend(self.build_lines(area.width, available.saturating_sub(lines.len())));
        Paragraph::new(full_screen::with_footer(lines, footer, height)).render(area, buf);
    }
}

#[cfg(test)]
#[path = "auto_compact_config_view_tests.rs"]
mod tests;
