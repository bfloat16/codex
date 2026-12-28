//! State model for the Claude Code-aligned `ask_user_question` TUI overlay.

use std::collections::HashMap;

use codex_app_server_protocol::ToolRequestUserInputAnswer;
use codex_app_server_protocol::ToolRequestUserInputOutcome;
use codex_app_server_protocol::ToolRequestUserInputParams;
use codex_app_server_protocol::ToolRequestUserInputQuestion;
use codex_app_server_protocol::ToolRequestUserInputResponse;

use crate::width::display_width;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct InlineTextState {
    text: String,
    cursor_byte: usize,
}

impl InlineTextState {
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }

    pub(super) fn cursor_byte(&self) -> usize {
        self.cursor_byte.min(self.text.len())
    }

    pub(super) fn cursor_display_col(&self) -> usize {
        display_width(&self.text[..self.cursor_byte()])
    }

    pub(super) fn insert_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        let idx = self.cursor_byte();
        self.text.insert(idx, ch);
        self.cursor_byte = idx + ch.len_utf8();
    }

    pub(super) fn insert_str(&mut self, s: &str) {
        let sanitized: String = s
            .chars()
            .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
            .filter(|ch| !ch.is_control())
            .collect();
        if sanitized.is_empty() {
            return;
        }
        let idx = self.cursor_byte();
        self.text.insert_str(idx, &sanitized);
        self.cursor_byte = idx + sanitized.len();
    }

    pub(super) fn backspace(&mut self) -> bool {
        let idx = self.cursor_byte();
        if idx == 0 {
            return false;
        }
        let Some((prev_idx, _)) = self.text[..idx].char_indices().next_back() else {
            return false;
        };
        self.text.drain(prev_idx..idx);
        self.cursor_byte = prev_idx;
        true
    }

    pub(super) fn delete(&mut self) -> bool {
        let idx = self.cursor_byte();
        if idx >= self.text.len() {
            return false;
        }
        let Some(ch) = self.text[idx..].chars().next() else {
            return false;
        };
        self.text.drain(idx..idx + ch.len_utf8());
        true
    }

    pub(super) fn move_left(&mut self) {
        let idx = self.cursor_byte();
        if let Some((prev_idx, _)) = self.text[..idx].char_indices().next_back() {
            self.cursor_byte = prev_idx;
        }
    }

    pub(super) fn move_right(&mut self) {
        let idx = self.cursor_byte();
        if let Some(ch) = self.text[idx..].chars().next() {
            self.cursor_byte = idx + ch.len_utf8();
        }
    }

    pub(super) fn move_home(&mut self) {
        self.cursor_byte = 0;
    }

    pub(super) fn move_end(&mut self) {
        self.cursor_byte = self.text.len();
    }

    pub(super) fn clear(&mut self) {
        self.text.clear();
        self.cursor_byte = 0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QuestionDisplayMode {
    SingleSelect,
    MultiSelect,
    Preview,
    FreeformOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FooterAction {
    ChatAboutThis,
    SkipInterview,
}

impl FooterAction {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::ChatAboutThis => "Chat about this",
            Self::SkipInterview => "Skip interview and plan immediately",
        }
    }

    pub(super) fn outcome(self) -> ToolRequestUserInputOutcome {
        match self {
            Self::ChatAboutThis => ToolRequestUserInputOutcome::ChatAboutThis,
            Self::SkipInterview => ToolRequestUserInputOutcome::SkipInterview,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QuestionFocus {
    Option(usize),
    Other,
    MultiAdvance,
    Notes,
    Footer(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReviewChoice {
    Submit,
    Cancel,
}

#[derive(Debug, Clone)]
pub(super) struct QuestionAnswerState {
    pub(super) mode: QuestionDisplayMode,
    pub(super) option_count: usize,
    pub(super) allow_other: bool,
    pub(super) focused: QuestionFocus,
    pub(super) last_focused_option: usize,
    pub(super) editing_text: bool,
    pub(super) selected_single: Option<usize>,
    pub(super) selected_other: bool,
    pub(super) selected_multi: Vec<bool>,
    pub(super) other_text: InlineTextState,
    pub(super) notes_text: InlineTextState,
}

impl QuestionAnswerState {
    pub(super) fn for_question(question: &ToolRequestUserInputQuestion) -> Self {
        let options = question.options.as_deref().unwrap_or(&[]);
        let option_count = options.len();
        let has_preview = !question.multi_select
            && options
                .iter()
                .any(|opt| opt.preview.as_deref().is_some_and(|p| !p.trim().is_empty()));
        let mode = if option_count == 0 {
            QuestionDisplayMode::FreeformOnly
        } else if question.multi_select {
            QuestionDisplayMode::MultiSelect
        } else if has_preview {
            QuestionDisplayMode::Preview
        } else {
            QuestionDisplayMode::SingleSelect
        };
        let allow_other = match mode {
            QuestionDisplayMode::FreeformOnly => true,
            QuestionDisplayMode::Preview => false,
            QuestionDisplayMode::SingleSelect | QuestionDisplayMode::MultiSelect => {
                question.is_other
            }
        };
        let (focused, editing_text) = match mode {
            QuestionDisplayMode::FreeformOnly => (QuestionFocus::Other, true),
            _ => (QuestionFocus::Option(0), false),
        };
        Self {
            mode,
            option_count,
            allow_other,
            focused,
            last_focused_option: 0,
            editing_text,
            selected_single: None,
            selected_other: false,
            selected_multi: vec![false; option_count],
            other_text: InlineTextState::default(),
            notes_text: InlineTextState::default(),
        }
    }

    pub(super) fn is_answered(&self) -> bool {
        match self.mode {
            QuestionDisplayMode::SingleSelect | QuestionDisplayMode::Preview => {
                self.selected_single.is_some()
                    || (self.selected_other && !self.other_text.is_empty())
            }
            QuestionDisplayMode::MultiSelect => {
                self.selected_multi.iter().any(|checked| *checked) || !self.other_text.is_empty()
            }
            QuestionDisplayMode::FreeformOnly => !self.other_text.is_empty(),
        }
    }

    pub(super) fn focused_preview_option_index(&self) -> usize {
        match self.focused {
            QuestionFocus::Option(idx) if idx < self.option_count => idx,
            _ => self
                .last_focused_option
                .min(self.option_count.saturating_sub(1)),
        }
    }

    pub(super) fn build_answer(
        &self,
        question: &ToolRequestUserInputQuestion,
    ) -> Option<ToolRequestUserInputAnswer> {
        let options = question.options.as_deref().unwrap_or(&[]);
        let mut answers = Vec::new();
        match self.mode {
            QuestionDisplayMode::SingleSelect | QuestionDisplayMode::Preview => {
                if let Some(idx) = self.selected_single
                    && let Some(opt) = options.get(idx)
                {
                    answers.push(opt.label.clone());
                } else if self.selected_other && !self.other_text.is_empty() {
                    answers.push(self.other_text.text().trim().to_string());
                }
            }
            QuestionDisplayMode::MultiSelect => {
                for (idx, checked) in self.selected_multi.iter().enumerate() {
                    if *checked && let Some(opt) = options.get(idx) {
                        answers.push(opt.label.clone());
                    }
                }
                if !self.other_text.is_empty() {
                    answers.push(self.other_text.text().trim().to_string());
                }
            }
            QuestionDisplayMode::FreeformOnly => {
                if !self.other_text.is_empty() {
                    answers.push(self.other_text.text().trim().to_string());
                }
            }
        }

        let notes =
            (!self.notes_text.is_empty()).then(|| self.notes_text.text().trim().to_string());
        if answers.is_empty() && notes.is_none() {
            return None;
        }
        Some(ToolRequestUserInputAnswer { answers, notes })
    }

    pub(super) fn formatted_answer_preview(
        &self,
        question: &ToolRequestUserInputQuestion,
    ) -> Option<String> {
        let answer = self.build_answer(question)?;
        if question.is_secret {
            return Some("••••••".to_string());
        }
        if !answer.answers.is_empty() {
            Some(answer.answers.join(", "))
        } else {
            answer.notes
        }
    }

    pub(super) fn clear_selection(&mut self) {
        self.selected_single = None;
        self.selected_other = false;
        self.selected_multi.fill(false);
        self.other_text.clear();
        self.notes_text.clear();
    }
}

pub(super) fn has_submit_tab(request: &ToolRequestUserInputParams) -> bool {
    request.questions.len() > 1
        || request
            .questions
            .first()
            .is_some_and(|question| question.multi_select)
}

pub(super) fn footer_actions_for_request(
    request: &ToolRequestUserInputParams,
    question: Option<&ToolRequestUserInputQuestion>,
) -> Vec<FooterAction> {
    let show_footer = question.is_some_and(|q| {
        q.is_other
            || q.options.as_deref().is_some_and(|opts| {
                opts.iter()
                    .any(|opt| opt.preview.as_deref().is_some_and(|p| !p.trim().is_empty()))
            })
    });
    if !show_footer {
        return Vec::new();
    }
    let mut actions = vec![FooterAction::ChatAboutThis];
    if request.is_plan_mode {
        actions.push(FooterAction::SkipInterview);
    }
    actions
}

pub(super) fn build_response(
    request: &ToolRequestUserInputParams,
    states: &[QuestionAnswerState],
    outcome: ToolRequestUserInputOutcome,
) -> ToolRequestUserInputResponse {
    let mut answers = HashMap::new();
    for (question, state) in request.questions.iter().zip(states.iter()) {
        if let Some(answer) = state.build_answer(question) {
            answers.insert(question.id.clone(), answer);
        }
    }
    ToolRequestUserInputResponse { answers, outcome }
}
