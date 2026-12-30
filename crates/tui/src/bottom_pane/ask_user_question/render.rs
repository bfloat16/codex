//! Rendering for the Claude Code-aligned `ask_user_question` overlay.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Widget;

use crate::bottom_pane::selection_popup_common::menu_surface_inset;
use crate::bottom_pane::selection_popup_common::menu_surface_padding_height;
use crate::bottom_pane::selection_popup_common::render_menu_surface;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::markdown::append_markdown;
use crate::render::renderable::Renderable;
use crate::style::accent_style;
use crate::width::display_width;

use super::AskUserQuestionOverlay;
use super::state::QuestionAnswerState;
use super::state::QuestionDisplayMode;
use super::state::QuestionFocus;
use super::state::ReviewChoice;
use super::state::footer_actions_for_request;

const MIN_OVERLAY_HEIGHT: u16 = 6;
const SIDE_BY_SIDE_MIN_WIDTH: u16 = 64;
const PREVIEW_MAX_CONTENT_LINES: usize = 14;
const TAB_HEADER_DEFAULT_MAX_CHARS: usize = 12;

impl Renderable for AskUserQuestionOverlay {
    fn desired_height(&self, width: u16) -> u16 {
        let inner = menu_surface_inset(Rect::new(0, 0, width, u16::MAX));
        let inner_width = inner.width.max(1);
        let content_lines = if self.is_review_tab() {
            self.build_review_lines(inner_width).len()
        } else if self.is_preview_question() {
            self.measure_preview_height(inner_width)
        } else {
            self.build_standard_question_lines(inner_width).len()
        };
        let total = (content_lines as u16).saturating_add(menu_surface_padding_height());
        total.max(MIN_OVERLAY_HEIGHT)
    }

    fn render(&self, area: Rect, buf: &mut Buffer) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let content_area = render_menu_surface(area, buf);
        if content_area.width == 0 || content_area.height == 0 {
            return;
        }

        if self.is_review_tab() {
            let lines = self.build_review_lines(content_area.width);
            render_lines(content_area, buf, &lines);
            return;
        }

        if self.is_preview_question() {
            self.render_preview_question(content_area, buf);
            return;
        }

        let lines = self.build_standard_question_lines(content_area.width);
        render_lines(content_area, buf, &lines);
    }

    fn cursor_pos(&self, area: Rect) -> Option<(u16, u16)> {
        if self.is_review_tab() {
            return None;
        }
        let state = self.current_state()?;
        if !state.editing_text {
            return None;
        }
        let content_area = menu_surface_inset(area);
        if content_area.width == 0 || content_area.height == 0 {
            return None;
        }

        if self.is_preview_question() {
            return self.preview_notes_cursor_pos(content_area, state);
        }

        let (_, cursor) = self.build_standard_question_lines_with_cursor(content_area.width);
        let (rel_x, rel_y) = cursor?;
        if rel_y < content_area.height && rel_x < content_area.width {
            Some((content_area.x + rel_x, content_area.y + rel_y))
        } else {
            None
        }
    }
}

impl AskUserQuestionOverlay {
    fn is_preview_question(&self) -> bool {
        self.current_state()
            .is_some_and(|state| state.mode == QuestionDisplayMode::Preview)
    }

    fn build_tab_bar_line(&self, width: u16) -> Line<'static> {
        let width_usize = width.max(1) as usize;
        let q_count = self.request.questions.len();
        let active_max = (width_usize / 2).max(TAB_HEADER_DEFAULT_MAX_CHARS);
        let inactive_max = if q_count > 3 {
            TAB_HEADER_DEFAULT_MAX_CHARS
        } else {
            18
        };

        let chips: Vec<(Span<'static>, usize)> = self
            .request
            .questions
            .iter()
            .enumerate()
            .map(|(idx, question)| {
                let answered = self
                    .states
                    .get(idx)
                    .is_some_and(QuestionAnswerState::is_answered);
                let active = self.active_tab == idx;
                let raw_label = if question.header.trim().is_empty() {
                    format!("Q{}", idx + 1)
                } else {
                    question.header.trim().to_string()
                };
                let max_w = if active { active_max } else { inactive_max };
                let label = truncate_plain(&raw_label, max_w);
                let marker = if answered { "☑" } else { "☐" };
                let chip = format!(" {marker} {label} ");
                let chip_width = display_width(&chip) + 1;
                let span = if active {
                    Span::styled(chip, accent_style().bold())
                } else if answered {
                    chip.green()
                } else {
                    chip.dim()
                };
                (span, chip_width)
            })
            .collect();

        let submit_active = self.is_review_tab();
        let submit_chip = " ✓ Submit ";
        let submit_span = if submit_active {
            Span::styled(submit_chip, accent_style().bold())
        } else {
            submit_chip.dim()
        };
        let fixed_cols = display_width("← ") + display_width(submit_chip) + display_width(" →");
        let total_chips_cols: usize = chips.iter().map(|(_, w)| *w).sum();

        let mut spans: Vec<Span<'static>> = vec!["← ".dim()];
        if fixed_cols + total_chips_cols <= width_usize || q_count == 0 {
            for (span, _) in chips {
                spans.push(span);
                spans.push(" ".into());
            }
        } else {
            // Window around the active question so active + Submit always stay visible.
            let budget = width_usize.saturating_sub(fixed_cols + 4);
            let center = self.active_tab.min(q_count.saturating_sub(1));
            let mut start = center;
            let mut end = center + 1;
            let mut used = chips[center].1;
            loop {
                let mut grew = false;
                if start > 0 && used + chips[start - 1].1 <= budget {
                    start -= 1;
                    used += chips[start].1;
                    grew = true;
                }
                if end < q_count && used + chips[end].1 <= budget {
                    used += chips[end].1;
                    end += 1;
                    grew = true;
                }
                if !grew {
                    break;
                }
            }
            if start > 0 {
                spans.push("… ".dim());
            }
            for (span, _) in chips.into_iter().skip(start).take(end - start) {
                spans.push(span);
                spans.push(" ".into());
            }
            if end < q_count {
                spans.push("… ".dim());
            }
        }

        spans.push(submit_span);
        spans.push(" →".dim());

        truncate_line_with_ellipsis_if_overflow(Line::from(spans), width_usize)
    }

    fn build_standard_question_lines(&self, width: u16) -> Vec<Line<'static>> {
        self.build_standard_question_lines_with_cursor(width).0
    }

    fn build_standard_question_lines_with_cursor(
        &self,
        width: u16,
    ) -> (Vec<Line<'static>>, Option<(u16, u16)>) {
        let mut lines = Vec::new();
        let mut cursor = None;
        let width_usize = width.max(1) as usize;

        if self.has_submit_tab() {
            lines.push(self.build_tab_bar_line(width));
            lines.push(Line::default());
        }

        let Some(question) = self.current_question() else {
            return (lines, None);
        };
        let Some(state) = self.current_state() else {
            return (lines, None);
        };

        for wrapped in textwrap::wrap(&question.question, width_usize) {
            lines.push(Line::from(wrapped.into_owned().bold()));
        }
        lines.push(Line::default());

        let options = question.options.as_deref().unwrap_or(&[]);
        for (idx, option) in options.iter().enumerate() {
            let is_focused = state.focused == QuestionFocus::Option(idx);
            let is_selected = match state.mode {
                QuestionDisplayMode::MultiSelect => {
                    state.selected_multi.get(idx).copied().unwrap_or(false)
                }
                _ => state.selected_single == Some(idx),
            };
            let prefix = if is_focused { "› " } else { "  " };
            let number = format!("{}. ", idx + 1);
            let mut spans = vec![
                if is_focused {
                    Span::styled(prefix, accent_style().bold())
                } else {
                    prefix.into()
                },
                if is_focused {
                    Span::styled(number, accent_style())
                } else {
                    number.dim()
                },
            ];

            if state.mode == QuestionDisplayMode::MultiSelect {
                let box_str = if is_selected { "[✓] " } else { "[ ] " };
                spans.push(if is_selected {
                    box_str.green().bold()
                } else {
                    box_str.dim()
                });
            }

            push_option_label_spans(&mut spans, &option.label, is_focused);

            if state.mode != QuestionDisplayMode::MultiSelect && is_selected {
                spans.push(" ✓".green().bold());
            }

            lines.push(truncate_line_with_ellipsis_if_overflow(
                Line::from(spans),
                width_usize,
            ));

            if !option.description.trim().is_empty() {
                let desc_indent = if state.mode == QuestionDisplayMode::MultiSelect {
                    "         "
                } else {
                    "     "
                };
                let desc_width = width_usize.saturating_sub(desc_indent.len()).max(8);
                for wrapped in textwrap::wrap(option.description.trim(), desc_width) {
                    lines.push(Line::from(format!("{desc_indent}{wrapped}").dim()));
                }
            }
        }

        if state.allow_other {
            let is_focused = state.focused == QuestionFocus::Other;
            let is_checked = match state.mode {
                QuestionDisplayMode::MultiSelect => !state.other_text.is_empty(),
                _ => state.selected_other && !state.other_text.is_empty(),
            };
            let prefix = if is_focused { "› " } else { "  " };
            let number = if state.mode == QuestionDisplayMode::FreeformOnly {
                String::new()
            } else {
                format!("{}. ", options.len() + 1)
            };
            let mut spans = vec![if is_focused {
                Span::styled(prefix, accent_style().bold())
            } else {
                prefix.into()
            }];
            let mut prefix_cols = display_width(prefix);
            if !number.is_empty() {
                prefix_cols += display_width(&number);
                spans.push(if is_focused {
                    Span::styled(number, accent_style())
                } else {
                    number.dim()
                });
            }
            if state.mode == QuestionDisplayMode::MultiSelect {
                let box_str = if is_checked { "[✓] " } else { "[ ] " };
                prefix_cols += display_width(box_str);
                spans.push(if is_checked {
                    box_str.green().bold()
                } else {
                    box_str.dim()
                });
            }

            if state.other_text.text().is_empty() {
                spans.push("Type something.".dim());
            } else if question.is_secret {
                let masked = "*".repeat(state.other_text.text().chars().count());
                spans.push(if is_focused {
                    Span::styled(masked, accent_style())
                } else {
                    masked.into()
                });
            } else {
                let text = state.other_text.text().to_string();
                spans.push(if is_focused {
                    Span::styled(text, accent_style())
                } else {
                    text.into()
                });
            }

            if state.mode == QuestionDisplayMode::SingleSelect && is_checked && !state.editing_text
            {
                spans.push(" ✓".green().bold());
            }

            let row_y = lines.len() as u16;
            if state.editing_text && is_focused {
                let cursor_col = if question.is_secret {
                    let prefix_chars = state.other_text.text()[..state.other_text.cursor_byte()]
                        .chars()
                        .count();
                    prefix_cols + prefix_chars
                } else {
                    prefix_cols + state.other_text.cursor_display_col()
                };
                cursor = Some((cursor_col.min(width_usize.saturating_sub(1)) as u16, row_y));
            }
            lines.push(truncate_line_with_ellipsis_if_overflow(
                Line::from(spans),
                width_usize,
            ));
        }

        if state.mode == QuestionDisplayMode::MultiSelect {
            let is_focused = state.focused == QuestionFocus::MultiAdvance;
            let button_label = if self.active_tab + 1 >= self.request.questions.len() {
                "Submit"
            } else {
                "Next"
            };
            let prefix = if is_focused { "› " } else { "  " };
            let spans = vec![
                if is_focused {
                    Span::styled(prefix, accent_style().bold())
                } else {
                    prefix.into()
                },
                if is_focused {
                    Span::styled(format!("[ {button_label} ]"), accent_style().bold())
                } else {
                    format!("[ {button_label} ]").dim()
                },
            ];
            lines.push(Line::default());
            lines.push(Line::from(spans));
        }

        self.append_footer_actions(
            &mut lines,
            width_usize,
            options.len() + usize::from(state.allow_other),
            state.focused,
        );
        lines.push(Line::default());
        lines.push(self.build_help_line(width_usize, state));

        (lines, cursor)
    }

    fn append_footer_actions(
        &self,
        lines: &mut Vec<Line<'static>>,
        width: usize,
        number_base: usize,
        focused: QuestionFocus,
    ) {
        let actions = footer_actions_for_request(&self.request, self.current_question());
        if actions.is_empty() {
            return;
        }
        let rule_len = width.min(48);
        lines.push(Line::from("─".repeat(rule_len).dim()));
        for (idx, action) in actions.into_iter().enumerate() {
            let is_focused = focused == QuestionFocus::Footer(idx);
            let prefix = if is_focused { "› " } else { "  " };
            let number = format!("{}. ", number_base + idx + 1);
            let label = action.label();
            let spans = vec![
                if is_focused {
                    Span::styled(prefix, accent_style().bold())
                } else {
                    prefix.into()
                },
                if is_focused {
                    Span::styled(number, accent_style())
                } else {
                    number.dim()
                },
                if is_focused {
                    Span::styled(label, accent_style().bold())
                } else {
                    label.dim()
                },
            ];
            lines.push(truncate_line_with_ellipsis_if_overflow(
                Line::from(spans),
                width,
            ));
        }
    }

    fn build_help_line(&self, width: usize, state: &QuestionAnswerState) -> Line<'static> {
        let text = if state.editing_text {
            match state.focused {
                QuestionFocus::Notes => "enter/esc to finish notes",
                _ => "enter to confirm · ↑/↓ move · esc to exit input",
            }
        } else if matches!(state.focused, QuestionFocus::Footer(_)) {
            "enter to select · ↑/↓ to navigate · esc to cancel"
        } else {
            match (state.mode, self.has_submit_tab()) {
                (QuestionDisplayMode::MultiSelect, true) => {
                    "space/enter to toggle · ↑/↓ to navigate · tab/←→ switch tabs · esc to cancel"
                }
                (QuestionDisplayMode::MultiSelect, false) => {
                    "space/enter to toggle · ↑/↓ to navigate · esc to cancel"
                }
                (QuestionDisplayMode::Preview, true) => {
                    "enter to select · ↑/↓ preview · n notes · tab/←→ switch tabs · esc to cancel"
                }
                (QuestionDisplayMode::Preview, false) => {
                    "enter to select · ↑/↓ preview · n notes · esc to cancel"
                }
                (_, true) => {
                    "enter to select · ↑/↓ to navigate · tab/←→ switch tabs · esc to cancel"
                }
                (_, false) => "enter to select · ↑/↓ to navigate · esc to cancel",
            }
        };
        truncate_line_with_ellipsis_if_overflow(Line::from(text.dim()), width)
    }

    fn build_review_lines(&self, width: u16) -> Vec<Line<'static>> {
        let width_usize = width.max(1) as usize;
        let mut lines = Vec::new();
        lines.push(self.build_tab_bar_line(width));
        lines.push(Line::default());
        lines.push(Line::from("Review your answers".bold()));

        let total = self.states.len();
        let answered = self
            .states
            .iter()
            .filter(|state| state.is_answered())
            .count();
        if answered < total {
            lines.push(Line::from(
                format!("{answered}/{total} answered · unanswered questions will be skipped").dim(),
            ));
        }
        lines.push(Line::default());

        let compact = total > 4;
        for (question, state) in self.request.questions.iter().zip(self.states.iter()) {
            if compact {
                let answer_text = state
                    .formatted_answer_preview(question)
                    .unwrap_or_else(|| "(skipped)".to_string());
                let label = if question.header.trim().is_empty() {
                    question.question.as_str()
                } else {
                    question.header.trim()
                };
                let is_answered = state.is_answered();
                let spans = vec![
                    "• ".dim(),
                    format!("{label}: ").into(),
                    if is_answered {
                        answer_text.green()
                    } else {
                        answer_text.dim()
                    },
                ];
                lines.push(truncate_line_with_ellipsis_if_overflow(
                    Line::from(spans),
                    width_usize,
                ));
                continue;
            }

            for wrapped in textwrap::wrap(&question.question, width_usize.saturating_sub(2).max(8))
            {
                lines.push(Line::from(vec!["• ".dim(), wrapped.into_owned().into()]));
            }
            if let Some(preview) = state.formatted_answer_preview(question) {
                for wrapped in textwrap::wrap(&preview, width_usize.saturating_sub(4).max(8)) {
                    lines.push(Line::from(vec![
                        "  → ".green(),
                        wrapped.into_owned().green(),
                    ]));
                }
            } else {
                lines.push(Line::from("  → (skipped)".dim()));
            }
            if !state.notes_text.is_empty() {
                let note = state.notes_text.text().trim();
                for wrapped in textwrap::wrap(note, width_usize.saturating_sub(8).max(8)) {
                    lines.push(Line::from(format!("    note: {wrapped}").dim()));
                }
            }
        }

        lines.push(Line::default());
        lines.push(Line::from("Ready to submit your answers?".bold()));

        for (idx, (choice, label)) in [
            (ReviewChoice::Submit, "Submit answers"),
            (ReviewChoice::Cancel, "Cancel"),
        ]
        .into_iter()
        .enumerate()
        {
            let is_focused = self.review_choice == choice;
            let prefix = if is_focused { "› " } else { "  " };
            let number = format!("{}. ", idx + 1);
            let spans = vec![
                if is_focused {
                    Span::styled(prefix, accent_style().bold())
                } else {
                    prefix.into()
                },
                if is_focused {
                    Span::styled(number, accent_style())
                } else {
                    number.dim()
                },
                if is_focused {
                    Span::styled(label, accent_style().bold())
                } else {
                    label.into()
                },
            ];
            lines.push(Line::from(spans));
        }

        lines.push(Line::default());
        lines.push(truncate_line_with_ellipsis_if_overflow(
            Line::from(
                "enter to confirm · ↑/↓ to choose · ←/shift+tab to edit · esc to cancel".dim(),
            ),
            width_usize,
        ));
        lines
    }

    fn measure_preview_height(&self, width: u16) -> usize {
        let header_lines = self.preview_header_lines(width).len();
        let footer_lines = self.preview_footer_lines(width).len();
        let body_lines = if width >= SIDE_BY_SIDE_MIN_WIDTH {
            let left_w = ((width as usize) / 3).clamp(24, 36) as u16;
            let right_w = width.saturating_sub(left_w.saturating_add(2)).max(20);
            let left_h = self.preview_left_lines(left_w).len();
            let right_h = self.preview_right_lines(right_w).len();
            left_h.max(right_h)
        } else {
            self.preview_left_lines(width).len() + 1 + self.preview_right_lines(width).len()
        };
        header_lines + body_lines + 1 + footer_lines
    }

    fn preview_header_lines(&self, width: u16) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        if self.has_submit_tab() {
            lines.push(self.build_tab_bar_line(width));
            lines.push(Line::default());
        }
        if let Some(question) = self.current_question() {
            for wrapped in textwrap::wrap(&question.question, width.max(1) as usize) {
                lines.push(Line::from(wrapped.into_owned().bold()));
            }
            lines.push(Line::default());
        }
        lines
    }

    fn preview_left_lines(&self, width: u16) -> Vec<Line<'static>> {
        let width_usize = width.max(1) as usize;
        let mut lines = Vec::new();
        let Some(question) = self.current_question() else {
            return lines;
        };
        let Some(state) = self.current_state() else {
            return lines;
        };
        let options = question.options.as_deref().unwrap_or(&[]);
        for (idx, option) in options.iter().enumerate() {
            let is_focused = state.focused == QuestionFocus::Option(idx);
            let is_selected = state.selected_single == Some(idx);
            let prefix = if is_focused { "› " } else { "  " };
            let number = format!("{}. ", idx + 1);
            let mut spans = vec![
                if is_focused {
                    Span::styled(prefix, accent_style().bold())
                } else {
                    prefix.into()
                },
                if is_focused {
                    Span::styled(number, accent_style())
                } else {
                    number.dim()
                },
            ];
            push_option_label_spans(&mut spans, &option.label, is_focused);
            if is_selected {
                spans.push(" ✓".green().bold());
            }
            lines.push(truncate_line_with_ellipsis_if_overflow(
                Line::from(spans),
                width_usize,
            ));
        }
        let focused_idx = state.focused_preview_option_index();
        if let Some(option) = options.get(focused_idx)
            && !option.description.trim().is_empty()
        {
            lines.push(Line::default());
            for wrapped in textwrap::wrap(
                option.description.trim(),
                width_usize.saturating_sub(2).max(8),
            ) {
                lines.push(Line::from(format!("  {wrapped}").dim()));
            }
        }
        lines
    }

    fn preview_right_lines(&self, width: u16) -> Vec<Line<'static>> {
        let box_width = width.max(12) as usize;
        let inner_width = box_width.saturating_sub(4).max(8);
        let mut lines = Vec::new();

        let Some(question) = self.current_question() else {
            return lines;
        };
        let Some(state) = self.current_state() else {
            return lines;
        };
        let options = question.options.as_deref().unwrap_or(&[]);
        let focused_idx = state.focused_preview_option_index();
        let preview_md = options
            .get(focused_idx)
            .and_then(|opt| opt.preview.as_deref())
            .unwrap_or("(No preview for this option)");

        let mut rendered = Vec::new();
        append_markdown(
            preview_md,
            Some(inner_width),
            /*cwd*/ None,
            &mut rendered,
        );
        if rendered.is_empty() {
            rendered.push(Line::from("(No preview)".dim()));
        }

        let top_title = "─ Preview ";
        let top_fill = box_width
            .saturating_sub(2 + display_width(top_title))
            .max(1);
        lines.push(Line::from(
            format!("┌{top_title}{}┐", "─".repeat(top_fill)).dim(),
        ));

        let hidden = rendered.len().saturating_sub(PREVIEW_MAX_CONTENT_LINES);
        for line in rendered.into_iter().take(PREVIEW_MAX_CONTENT_LINES) {
            let truncated = truncate_line_with_ellipsis_if_overflow(line, inner_width);
            let used = crate::line_truncation::line_width(&truncated);
            let pad = inner_width.saturating_sub(used);
            let mut spans = vec!["│ ".dim()];
            spans.extend(truncated.spans);
            spans.push(format!("{} │", " ".repeat(pad)).dim());
            lines.push(Line::from(spans));
        }

        if hidden > 0 {
            let notice = format!(" ✂ {hidden} lines hidden ");
            let left_fill = box_width.saturating_sub(2 + display_width(&notice)) / 2;
            let right_fill = box_width.saturating_sub(2 + display_width(&notice) + left_fill);
            lines.push(Line::from(
                format!(
                    "├{}{notice}{}┤",
                    "─".repeat(left_fill),
                    "─".repeat(right_fill)
                )
                .dim(),
            ));
        }

        lines.push(Line::from(
            format!("└{}┘", "─".repeat(box_width.saturating_sub(2))).dim(),
        ));

        let notes_editing = state.editing_text && state.focused == QuestionFocus::Notes;
        let notes_label = if notes_editing {
            Span::styled("Notes: ", accent_style().bold())
        } else {
            "Notes: ".dim()
        };
        let notes_value = if state.notes_text.text().is_empty() {
            if notes_editing {
                "Add notes on this design…".dim()
            } else {
                "Press n to add notes…".dim()
            }
        } else if notes_editing {
            Span::styled(state.notes_text.text().to_string(), accent_style())
        } else {
            state.notes_text.text().to_string().into()
        };
        lines.push(truncate_line_with_ellipsis_if_overflow(
            Line::from(vec![notes_label, notes_value]),
            box_width,
        ));

        lines
    }

    fn preview_footer_lines(&self, width: u16) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        let Some(state) = self.current_state() else {
            return lines;
        };
        self.append_footer_actions(
            &mut lines,
            width.max(1) as usize,
            state.option_count,
            state.focused,
        );
        lines.push(Line::default());
        lines.push(self.build_help_line(width.max(1) as usize, state));
        lines
    }

    fn render_preview_question(&self, area: Rect, buf: &mut Buffer) {
        let header = self.preview_header_lines(area.width);
        let header_h = (header.len() as u16).min(area.height);
        render_lines(
            Rect {
                x: area.x,
                y: area.y,
                width: area.width,
                height: header_h,
            },
            buf,
            &header,
        );

        let mut cursor_y = area.y.saturating_add(header_h);
        if cursor_y >= area.y + area.height {
            return;
        }

        let footer = self.preview_footer_lines(area.width);
        let footer_h = (footer.len() as u16).min(area.y + area.height - cursor_y);
        let body_max_h = (area.y + area.height)
            .saturating_sub(cursor_y)
            .saturating_sub(footer_h);

        if area.width >= SIDE_BY_SIDE_MIN_WIDTH {
            let left_w = ((area.width as usize) / 3).clamp(24, 36) as u16;
            let gap = 2u16;
            let right_w = area.width.saturating_sub(left_w.saturating_add(gap)).max(1);
            let left_lines = self.preview_left_lines(left_w);
            let right_lines = self.preview_right_lines(right_w);
            let used_h = (left_lines.len().max(right_lines.len()) as u16).min(body_max_h);
            render_lines(
                Rect {
                    x: area.x,
                    y: cursor_y,
                    width: left_w,
                    height: used_h,
                },
                buf,
                &left_lines,
            );
            render_lines(
                Rect {
                    x: area.x.saturating_add(left_w + gap),
                    y: cursor_y,
                    width: right_w,
                    height: used_h,
                },
                buf,
                &right_lines,
            );
            cursor_y = cursor_y.saturating_add(used_h);
        } else {
            let left_lines = self.preview_left_lines(area.width);
            let right_lines = self.preview_right_lines(area.width);
            let mut stacked = left_lines;
            stacked.push(Line::default());
            stacked.extend(right_lines);
            let used_h = (stacked.len() as u16).min(body_max_h);
            render_lines(
                Rect {
                    x: area.x,
                    y: cursor_y,
                    width: area.width,
                    height: used_h,
                },
                buf,
                &stacked,
            );
            cursor_y = cursor_y.saturating_add(used_h);
        }

        if cursor_y < area.y + area.height {
            let remaining = (area.y + area.height).saturating_sub(cursor_y);
            let footer_y = if remaining > footer_h {
                cursor_y.saturating_add(1)
            } else {
                cursor_y
            };
            let avail = (area.y + area.height).saturating_sub(footer_y);
            render_lines(
                Rect {
                    x: area.x,
                    y: footer_y,
                    width: area.width,
                    height: avail,
                },
                buf,
                &footer,
            );
        }
    }

    fn preview_notes_cursor_pos(
        &self,
        content_area: Rect,
        state: &QuestionAnswerState,
    ) -> Option<(u16, u16)> {
        if state.focused != QuestionFocus::Notes {
            return None;
        }
        let header_h = self.preview_header_lines(content_area.width).len() as u16;
        let (x_base, right_w, y_offset) = if content_area.width >= SIDE_BY_SIDE_MIN_WIDTH {
            let left_w = ((content_area.width as usize) / 3).clamp(24, 36) as u16;
            let right_w = content_area
                .width
                .saturating_sub(left_w.saturating_add(2))
                .max(1);
            let right_h = self.preview_right_lines(right_w).len() as u16;
            (
                content_area.x.saturating_add(left_w + 2),
                right_w,
                header_h.saturating_add(right_h.saturating_sub(1)),
            )
        } else {
            let left_h = self.preview_left_lines(content_area.width).len() as u16;
            let right_h = self.preview_right_lines(content_area.width).len() as u16;
            (
                content_area.x,
                content_area.width,
                header_h
                    .saturating_add(left_h + 1)
                    .saturating_add(right_h.saturating_sub(1)),
            )
        };
        if y_offset >= content_area.height {
            return None;
        }
        let col = (display_width("Notes: ") + state.notes_text.cursor_display_col())
            .min(right_w.saturating_sub(1) as usize) as u16;
        Some((x_base + col, content_area.y + y_offset))
    }
}

fn push_option_label_spans(spans: &mut Vec<Span<'static>>, label: &str, is_focused: bool) {
    let base_style = if is_focused {
        accent_style().bold()
    } else {
        Style::default()
    };
    if let Some(prefix) = label.strip_suffix(" (Recommended)") {
        spans.push(Span::styled(prefix.to_string(), base_style));
        spans.push(" (Recommended)".green().dim());
    } else if let Some(prefix) = label.strip_suffix("(Recommended)") {
        spans.push(Span::styled(prefix.to_string(), base_style));
        spans.push("(Recommended)".green().dim());
    } else {
        spans.push(Span::styled(label.to_string(), base_style));
    }
}

fn truncate_plain(text: &str, max_width: usize) -> String {
    if display_width(text) <= max_width {
        return text.to_string();
    }
    if max_width <= 1 {
        return "…".to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    let limit = max_width - 1;
    for ch in text.chars() {
        let mut buf = [0u8; 4];
        let w = display_width(ch.encode_utf8(&mut buf));
        if used + w > limit {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

fn render_lines(area: Rect, buf: &mut Buffer, lines: &[Line<'static>]) {
    for (offset, line) in lines.iter().take(area.height as usize).enumerate() {
        Paragraph::new(line.clone()).render(
            Rect {
                x: area.x,
                y: area.y.saturating_add(offset as u16),
                width: area.width,
                height: 1,
            },
            buf,
        );
    }
}

#[cfg(test)]
#[path = "render_tests.rs"]
mod tests;
