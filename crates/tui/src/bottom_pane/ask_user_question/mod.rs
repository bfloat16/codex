//! Claude Code-aligned interactive `ask_user_question` overlay.
//!
//! Features:
//! - Tab navigation bar (`←  ☐ Header1  ☑ Header2  ✓ Submit  →`) for multi-question or
//!   multi-select prompts, hidden for single-question single-select prompts (auto-submitting).
//! - Single-select options with inline `"Other"` free-text input.
//! - Multi-select checkbox options (`[✓]` / `[ ]`) with inline `"Other"` and Next/Submit button.
//! - Side-by-side markdown `PreviewBox` with live option preview and `n` Notes input.
//! - Footer actions: `"Chat about this"` and (in Plan mode) `"Skip interview and plan immediately"`.
//! - Review & Submit tab summarizing answers before final submission.

use std::collections::VecDeque;

use codex_app_server_protocol::ToolRequestUserInputOutcome;
use codex_app_server_protocol::ToolRequestUserInputParams;
use codex_app_server_protocol::ToolRequestUserInputQuestion;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;

use crate::app::app_server_requests::ResolvedAppServerRequest;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::CancellationEvent;
use crate::bottom_pane::bottom_pane_view::BottomPaneView;
use crate::bottom_pane::bottom_pane_view::ViewCompletion;
use crate::history_cell;
use crate::key_hint::KeyBinding;
use crate::keymap::RuntimeKeymap;

mod input;
mod render;
mod state;

use state::QuestionAnswerState;
use state::ReviewChoice;
use state::build_response;
use state::has_submit_tab;

pub(crate) struct AskUserQuestionOverlay {
    alert_pending: bool,
    app_event_tx: AppEventSender,
    request: ToolRequestUserInputParams,
    queue: VecDeque<ToolRequestUserInputParams>,
    states: Vec<QuestionAnswerState>,
    active_tab: usize,
    review_choice: ReviewChoice,
    done: bool,
    completion: Option<ViewCompletion>,
    interrupt_turn_keys: Vec<KeyBinding>,
}

impl AskUserQuestionOverlay {
    pub(crate) fn new_with_keymap(
        request: ToolRequestUserInputParams,
        app_event_tx: AppEventSender,
        keymap: RuntimeKeymap,
    ) -> Self {
        let mut overlay = Self {
            alert_pending: false,
            app_event_tx,
            request,
            queue: VecDeque::new(),
            states: Vec::new(),
            active_tab: 0,
            review_choice: ReviewChoice::Submit,
            done: false,
            completion: None,
            interrupt_turn_keys: keymap.chat.interrupt_turn,
        };
        overlay.reset_for_request();
        overlay
    }

    fn reset_for_request(&mut self) {
        self.alert_pending = crate::notifications::is_workflow_approval(&self.request);
        self.states = self
            .request
            .questions
            .iter()
            .map(QuestionAnswerState::for_question)
            .collect();
        self.active_tab = 0;
        self.review_choice = ReviewChoice::Submit;
    }

    fn has_submit_tab(&self) -> bool {
        has_submit_tab(&self.request)
    }

    fn total_tab_count(&self) -> usize {
        if self.has_submit_tab() {
            self.request.questions.len() + 1
        } else {
            self.request.questions.len()
        }
    }

    fn is_review_tab(&self) -> bool {
        self.has_submit_tab() && self.active_tab >= self.request.questions.len()
    }

    fn current_question(&self) -> Option<&ToolRequestUserInputQuestion> {
        self.request.questions.get(self.active_tab)
    }

    fn current_state(&self) -> Option<&QuestionAnswerState> {
        self.states.get(self.active_tab)
    }

    fn current_state_mut(&mut self) -> Option<&mut QuestionAnswerState> {
        self.states.get_mut(self.active_tab)
    }

    fn advance_queue_or_complete(&mut self, completion: ViewCompletion) {
        if let Some(next) = self.queue.pop_front() {
            self.request = next;
            self.reset_for_request();
        } else {
            self.done = true;
            self.completion = Some(completion);
        }
    }

    fn submit_outcome(&mut self, outcome: ToolRequestUserInputOutcome) {
        let response = build_response(&self.request, &self.states, outcome);
        let cell = history_cell::RequestUserInputResultCell {
            questions: self.request.questions.clone(),
            answers: response.answers.clone(),
            outcome,
        };
        self.app_event_tx
            .send(AppEvent::InsertHistoryCell(Box::new(cell)));
        self.app_event_tx
            .user_input_answer(self.request.turn_id.clone(), response);
        self.advance_queue_or_complete(ViewCompletion::Accepted);
    }

    fn cancel_and_interrupt(&mut self) {
        let response = build_response(
            &self.request,
            &self.states,
            ToolRequestUserInputOutcome::Cancelled,
        );
        let cell = history_cell::RequestUserInputResultCell {
            questions: self.request.questions.clone(),
            answers: response.answers,
            outcome: ToolRequestUserInputOutcome::Cancelled,
        };
        self.app_event_tx
            .send(AppEvent::InsertHistoryCell(Box::new(cell)));
        self.app_event_tx.interrupt();
        self.done = true;
        self.completion = Some(ViewCompletion::Cancelled);
    }
}

impl BottomPaneView for AskUserQuestionOverlay {
    fn handle_key_event(&mut self, key_event: KeyEvent) {
        self.handle_key_event_impl(key_event);
    }

    fn handle_paste(&mut self, pasted: String) -> bool {
        self.handle_paste_impl(pasted)
    }

    fn on_ctrl_c(&mut self) -> CancellationEvent {
        self.cancel_and_interrupt();
        CancellationEvent::Handled
    }

    fn prefer_esc_to_handle_key_event(&self) -> bool {
        true
    }

    fn will_interrupt_turn_on_key_event(&self, key_event: KeyEvent) -> bool {
        if key_event.code == KeyCode::Esc {
            let editing_nested = !self.is_review_tab()
                && self.current_state().is_some_and(|state| {
                    state.editing_text && state.mode != state::QuestionDisplayMode::FreeformOnly
                });
            return !editing_nested;
        }
        self.interrupt_turn_keys
            .iter()
            .any(|binding| binding.is_press(key_event))
    }

    fn is_complete(&self) -> bool {
        self.done
    }

    fn completion(&self) -> Option<ViewCompletion> {
        self.completion
    }

    fn try_consume_user_input_request(
        &mut self,
        request: ToolRequestUserInputParams,
    ) -> Option<ToolRequestUserInputParams> {
        self.queue.push_back(request);
        None
    }

    fn dismiss_app_server_request(&mut self, request: &ResolvedAppServerRequest) -> bool {
        let ResolvedAppServerRequest::UserInput { call_id } = request else {
            return false;
        };
        if self.request.item_id == *call_id {
            self.advance_queue_or_complete(ViewCompletion::Cancelled);
            return true;
        }
        let prev_len = self.queue.len();
        self.queue.retain(|queued| queued.item_id != *call_id);
        self.queue.len() != prev_len
    }

    fn take_approval_alert(&mut self) -> Option<crate::notifications::ApprovalAlert> {
        std::mem::take(&mut self.alert_pending)
            .then_some(crate::notifications::ApprovalAlert::Workflow)
    }

    fn terminal_title_requires_action(&self) -> bool {
        true
    }
}
