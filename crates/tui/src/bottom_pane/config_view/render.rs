//! Settings fill the terminal. Only the rows between the header and hints scroll.
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Widget;
use unicode_segmentation::UnicodeSegmentation;

use super::ConfigItemKind;
use super::ConfigTab;
use super::ConfigView;
use super::Focus;
use super::TABS;
use crate::bottom_pane::full_screen;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::render::renderable::Renderable;
use crate::width::display_width;
use crate::wrapping::word_wrap_lines;

impl ConfigView {
    fn header(&self, width: usize) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        let mut line = Line::from("Settings".bold());
        for tab in TABS {
            let title = match tab {
                ConfigTab::Status => " Status ",
                ConfigTab::Config => " Config ",
                ConfigTab::Usage => " Usage ",
                ConfigTab::Stats => " Stats ",
            };
            if line.width() + 1 + title.len() > width {
                lines.push(line);
                line = Line::default();
            } else {
                line.push_span(" ");
            }
            line.push_span(if tab != self.tab() {
                Span::from(title)
            } else if self.focus == Focus::Tabs {
                title.cyan().bold().reversed()
            } else {
                title.bold().reversed()
            });
        }
        lines.push(line);
        lines
    }

    fn search_line(&self, width: usize) -> Line<'static> {
        let text = self.search.text();
        if self.focus != Focus::Search {
            let label = if text.is_empty() {
                "Search settings…"
            } else {
                text
            };
            return Line::from(format!("⌕ {label}").dim());
        }
        if text.is_empty() {
            return vec!["⌕ ".cyan(), "S".reversed(), "earch settings…".dim()].into();
        }
        let (before, after) = text.split_at(self.search.cursor());
        let cursor = after.graphemes(/*is_extended*/ true).next().unwrap_or(" ");
        let mut used = 2 + display_width(cursor);
        let mut start = before.len();
        for (index, grapheme) in before.grapheme_indices(/*is_extended*/ true).rev() {
            used += display_width(grapheme);
            if used > width {
                break;
            }
            start = index;
        }
        vec![
            "⌕ ".cyan(),
            before[start..].to_owned().into(),
            cursor.to_owned().reversed(),
            after
                .get(cursor.len()..)
                .unwrap_or_default()
                .to_owned()
                .into(),
        ]
        .into()
    }

    fn hints(&self, width: usize, height: usize) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        let keys = match self.focus {
            Focus::Tabs => {
                let action = if self.tab() == ConfigTab::Config {
                    ("↓", "navigate")
                } else {
                    ("↑/↓", "scroll")
                };
                vec![("←/→ or Tab", "switch"), action, ("Esc", "close")]
            }
            Focus::Search => {
                let escape = if self.search.text().is_empty() {
                    "go back"
                } else {
                    "clear"
                };
                vec![("↑", "switch tabs"), ("↓", "navigate"), ("Esc", escape)]
            }
            Focus::List => {
                let mut keys = vec![("↑/↓", "navigate")];
                if let Some(index) = self.selected_item_index() {
                    let item = &self.items[index];
                    if let Some(reason) = item.disabled_reason {
                        lines = word_wrap_lines([Line::from(reason.dim())], width);
                    } else {
                        keys.push(match item.kind {
                            ConfigItemKind::Bool(_) => ("Space", "toggle"),
                            ConfigItemKind::Enum { .. } => ("←/→", "adjust"),
                            _ => ("Enter", "open"),
                        });
                    }
                }
                keys.extend([("/", "search"), ("Esc", "close")]);
                keys
            }
        };
        let remaining = height.saturating_sub(lines.len());
        lines.extend(full_screen::shortcuts(keys, "Esc", width, remaining));
        lines
    }

    fn setting_lines(&self, width: usize, height: usize) -> Vec<Line<'static>> {
        let total = self.filtered_indices.len();
        if total == 0 {
            return vec![
                format!("No settings match \"{}\"", self.search.text())
                    .dim()
                    .into(),
            ];
        }
        let labels = self
            .filtered_indices
            .iter()
            .map(|&i| display_width(self.items[i].label))
            .max()
            .unwrap_or_default();
        let stacked = width < labels + 16 && height >= 2;
        let row_height = if stacked { 2 } else { 1 };
        let overflow = total * row_height > height && height >= row_height * 2 + 2;
        let rows = (height - 2 * usize::from(overflow)) / row_height;
        self.page_size.set(rows.max(1));
        let mut state = self.state;
        state.ensure_visible(total, rows);
        let top = state.scroll_top.min(total.saturating_sub(rows));
        let mut lines = Vec::new();
        if overflow {
            lines.push(if top > 0 {
                format!("  ↑ {top} more").dim().into()
            } else {
                Line::default()
            });
        }
        for (pos, &index) in self
            .filtered_indices
            .iter()
            .enumerate()
            .skip(top)
            .take(rows)
        {
            let item = &self.items[index];
            let active = self.focus == Focus::List && state.selected_idx == Some(pos);
            let pointer = if active {
                "› "
            } else if !overflow && pos == top && top > 0 {
                "↑ "
            } else if !overflow && pos + 1 == top + rows && pos + 1 < total {
                "↓ "
            } else {
                "  "
            };
            let mut label = Line::from(format!("{pointer}{}", item.label));
            let mut value = Line::from(item.display_value());
            if item.disabled_reason.is_some() {
                label = label.dim();
                value = value.dim();
            } else {
                match item.kind {
                    ConfigItemKind::Enum { .. } if active => {
                        value.spans.insert(0, "‹ ".dim());
                        value.push_span(" ›".dim());
                    }
                    ConfigItemKind::Bool(_) | ConfigItemKind::Enum { .. } => {}
                    _ => value.push_span(" ›".dim()),
                }
                if active {
                    label = label.cyan();
                    value = value.cyan();
                }
            }
            if stacked {
                lines.push(truncate_line_with_ellipsis_if_overflow(label, width));
                value.spans.insert(0, "    ".into());
                lines.push(truncate_line_with_ellipsis_if_overflow(value, width));
            } else {
                label.push_span(" ".repeat(labels + 4 - label.width()));
                label.spans.extend(value.spans);
                lines.push(truncate_line_with_ellipsis_if_overflow(label, width));
            }
        }
        let below = total.saturating_sub(top + rows);
        if overflow && below > 0 {
            lines.push(format!("  ↓ {below} more").dim().into());
        }
        lines
    }
}

impl Renderable for ConfigView {
    fn desired_height(&self, _width: u16) -> u16 {
        u16::MAX
    }

    fn render(&self, inner: Rect, buf: &mut Buffer) {
        if inner.is_empty() {
            return;
        }
        let width = usize::from(inner.width);
        let height = usize::from(inner.height);
        #[cfg(target_os = "windows")]
        if let Some(prompt) = &self.text_prompt {
            let mut lines = vec![
                Line::from(prompt.label.bold()),
                prompt.placeholder.dim().into(),
                Line::default(),
                vec!["› ".cyan(), prompt.input.clone().into(), "▏".cyan()].into(),
            ];
            if let Some(error) = prompt.error {
                lines.push(error.red().into());
            }
            let footer = full_screen::shortcuts(
                vec![("Enter", "apply"), ("Esc", "go back")],
                "Esc",
                width,
                height,
            );
            let lines = full_screen::with_footer(word_wrap_lines(&lines, width), footer, height);
            Widget::render(Paragraph::new(lines), inner, buf);
            return;
        }
        let mut lines = self.header(width);
        if height < lines.len() + 4 {
            lines = vec![Line::from(format!("{:?}", self.tab()).bold().reversed())];
        }
        if height >= 8 {
            lines.push(Line::default());
        }
        if self.tab() == ConfigTab::Config {
            lines.push(self.search_line(width));
            if height >= 8 {
                lines.push(Line::default());
            }
        }
        let remaining = height.saturating_sub(lines.len());
        let mut hints = self.hints(width, remaining);
        hints.truncate(remaining.saturating_sub(2));
        let body = full_screen::body_height(height, hints.len()).saturating_sub(lines.len());
        if self.tab() == ConfigTab::Config {
            lines.extend(self.setting_lines(width, body));
        } else {
            self.page_size.set(body.max(1));
            let info = word_wrap_lines(&self.info, width);
            self.offset
                .set(self.offset.get().min(info.len().saturating_sub(body)));
            lines.extend(info.into_iter().skip(self.offset.get()).take(body));
        }
        let lines = full_screen::with_footer(lines, hints, height);
        Widget::render(Paragraph::new(lines), inner, buf);
    }
}
