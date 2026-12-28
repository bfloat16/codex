//! Completed `ask_user_question` / request-user-input transcript rendering.

use codex_app_server_protocol::ToolRequestUserInputOutcome;

use super::*;

/// Renders a completed (answered, declined, or redirected) `ask_user_question` exchange in history.
#[derive(Debug)]
pub(crate) struct RequestUserInputResultCell {
    pub(crate) questions: Vec<ToolRequestUserInputQuestion>,
    pub(crate) answers: HashMap<String, ToolRequestUserInputAnswer>,
    pub(crate) outcome: ToolRequestUserInputOutcome,
}

impl HistoryCell for RequestUserInputResultCell {
    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        let width = width.max(1) as usize;
        match self.outcome {
            ToolRequestUserInputOutcome::Cancelled => {
                return vec![Line::from(vec![
                    "●".dim(),
                    " ".into(),
                    "User declined to answer questions".dim(),
                ])];
            }
            ToolRequestUserInputOutcome::ChatAboutThis => {
                return vec![Line::from(vec![
                    "●".dim(),
                    " ".into(),
                    "User asked to clarify questions".dim(),
                ])];
            }
            ToolRequestUserInputOutcome::SkipInterview => {
                return vec![Line::from(vec![
                    "●".dim(),
                    " ".into(),
                    "User skipped interview to plan immediately".dim(),
                ])];
            }
            ToolRequestUserInputOutcome::Submitted => {}
        }

        let mut lines: Vec<Line<'static>> = vec![Line::from(vec![
            "●".dim(),
            " ".into(),
            "User answered questions:".bold(),
        ])];

        for (idx, question) in self.questions.iter().enumerate() {
            let answer = self.answers.get(&question.id);
            let initial_prefix: Span<'static> = if idx == 0 {
                "  └ · ".dim()
            } else {
                "    · ".dim()
            };
            let continuation_prefix: Span<'static> = "      ".into();

            let (values, note) = match answer {
                Some(answer) => split_request_user_input_answer(answer),
                None => (Vec::new(), None),
            };

            let summary = if values.is_empty() && note.is_none() {
                format!("{} → (unanswered)", question.question)
            } else if question.is_secret {
                format!("{} → ••••••", question.question)
            } else if !values.is_empty() {
                format!("{} → {}", question.question, values.join(", "))
            } else {
                format!(
                    "{} → {}",
                    question.question,
                    note.as_deref().unwrap_or_default()
                )
            };

            lines.extend(wrap_with_prefix(
                &summary,
                width,
                initial_prefix,
                continuation_prefix,
                Style::default().add_modifier(Modifier::DIM),
            ));

            if !question.is_secret
                && !values.is_empty()
                && let Some(note) = note
            {
                lines.extend(wrap_with_prefix(
                    &format!("note: {note}"),
                    width,
                    "      ".into(),
                    "      ".into(),
                    Style::default().fg(Color::Cyan).add_modifier(Modifier::DIM),
                ));
            }
        }

        lines
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        match self.outcome {
            ToolRequestUserInputOutcome::Cancelled => {
                return vec![Line::from("User declined to answer questions")];
            }
            ToolRequestUserInputOutcome::ChatAboutThis => {
                return vec![Line::from("User asked to clarify questions")];
            }
            ToolRequestUserInputOutcome::SkipInterview => {
                return vec![Line::from("User skipped interview to plan immediately")];
            }
            ToolRequestUserInputOutcome::Submitted => {}
        }

        let mut lines = vec![Line::from("User answered questions:")];
        for question in &self.questions {
            if let Some(answer) = self.answers.get(&question.id) {
                let (values, note) = split_request_user_input_answer(answer);
                if values.is_empty() && note.is_none() {
                    lines.push(Line::from(format!("{} -> (unanswered)", question.question)));
                } else if question.is_secret {
                    lines.push(Line::from(format!("{} -> ******", question.question)));
                } else {
                    if !values.is_empty() {
                        lines.push(Line::from(format!(
                            "{} -> {}",
                            question.question,
                            values.join(", ")
                        )));
                    }
                    if let Some(note) = note {
                        lines.push(Line::from(format!("note: {note}")));
                    }
                }
            } else {
                lines.push(Line::from(format!("{} -> (unanswered)", question.question)));
            }
        }
        lines
    }
}

/// Wrap a plain string with textwrap and prefix each line, while applying a style to the content.
fn wrap_with_prefix(
    text: &str,
    width: usize,
    initial_prefix: Span<'static>,
    subsequent_prefix: Span<'static>,
    style: Style,
) -> Vec<Line<'static>> {
    let line = Line::from(vec![Span::from(text.to_string()).set_style(style)]);
    let opts = RtOptions::new(width.max(1))
        .initial_indent(Line::from(vec![initial_prefix]))
        .subsequent_indent(Line::from(vec![subsequent_prefix]));
    let wrapped = adaptive_wrap_line(&line, opts);
    let mut out = Vec::new();
    push_owned_lines(&wrapped, &mut out);
    out
}

/// Split a request_user_input answer into option/freeform values and an optional note.
fn split_request_user_input_answer(
    answer: &ToolRequestUserInputAnswer,
) -> (Vec<String>, Option<String>) {
    let mut options = Vec::new();
    let mut note = answer
        .notes
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToString::to_string);
    for entry in &answer.answers {
        if let Some(note_text) = entry.strip_prefix("user_note: ") {
            let trimmed = note_text.trim();
            if !trimmed.is_empty() && note.is_none() {
                note = Some(trimmed.to_string());
            }
        } else if !entry.trim().is_empty() {
            options.push(entry.clone());
        }
    }
    (options, note)
}
