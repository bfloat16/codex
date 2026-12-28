//! Keyboard and paste input handling for the `ask_user_question` overlay.

use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use crossterm::event::KeyModifiers;

use codex_app_server_protocol::ToolRequestUserInputOutcome;

use super::AskUserQuestionOverlay;
use super::state::QuestionDisplayMode;
use super::state::QuestionFocus;
use super::state::ReviewChoice;
use super::state::footer_actions_for_request;

impl AskUserQuestionOverlay {
    pub(super) fn handle_key_event_impl(&mut self, key_event: KeyEvent) {
        if key_event.kind == KeyEventKind::Release {
            return;
        }

        if self
            .interrupt_turn_keys
            .iter()
            .any(|b| b.is_press(key_event))
            && key_event.code != KeyCode::Esc
        {
            self.cancel_and_interrupt();
            return;
        }

        if self.is_review_tab() {
            self.handle_review_key(key_event);
            return;
        }

        let is_editing = self.current_state().is_some_and(|s| s.editing_text);
        if is_editing {
            self.handle_inline_edit_key(key_event);
            return;
        }

        if self.try_handle_tab_navigation(key_event) {
            return;
        }

        let Some(mode) = self.current_state().map(|s| s.mode) else {
            if key_event.code == KeyCode::Esc {
                self.cancel_and_interrupt();
            }
            return;
        };

        if key_event.code == KeyCode::Esc {
            self.cancel_and_interrupt();
            return;
        }

        if self.is_move_up(key_event) {
            self.move_focus_vertical(/*down*/ false);
            return;
        }
        if self.is_move_down(key_event) {
            self.move_focus_vertical(/*down*/ true);
            return;
        }

        let focused = self.current_state().map(|s| s.focused);
        if let Some(QuestionFocus::Footer(action_idx)) = focused {
            if matches!(key_event.code, KeyCode::Enter) {
                let actions = footer_actions_for_request(&self.request, self.current_question());
                if let Some(action) = actions.get(action_idx) {
                    self.submit_outcome(action.outcome());
                }
            }
            return;
        }

        match mode {
            QuestionDisplayMode::SingleSelect => self.handle_single_select_key(key_event),
            QuestionDisplayMode::MultiSelect => self.handle_multi_select_key(key_event),
            QuestionDisplayMode::Preview => self.handle_preview_key(key_event),
            QuestionDisplayMode::FreeformOnly => self.handle_inline_edit_key(key_event),
        }
    }

    pub(super) fn handle_paste_impl(&mut self, pasted: String) -> bool {
        if self.is_review_tab() || pasted.is_empty() {
            return false;
        }
        let Some(state) = self.current_state_mut() else {
            return false;
        };
        match state.mode {
            QuestionDisplayMode::Preview => {
                state.focused = QuestionFocus::Notes;
                state.editing_text = true;
                state.notes_text.insert_str(&pasted);
                true
            }
            QuestionDisplayMode::FreeformOnly => {
                state.focused = QuestionFocus::Other;
                state.editing_text = true;
                state.other_text.insert_str(&pasted);
                true
            }
            QuestionDisplayMode::SingleSelect | QuestionDisplayMode::MultiSelect => {
                if !state.allow_other {
                    return false;
                }
                state.focused = QuestionFocus::Other;
                state.editing_text = true;
                state.other_text.insert_str(&pasted);
                true
            }
        }
    }

    fn handle_review_key(&mut self, key_event: KeyEvent) {
        if self.try_handle_tab_navigation(key_event) {
            return;
        }
        match key_event.code {
            KeyCode::Esc => self.cancel_and_interrupt(),
            KeyCode::Up | KeyCode::Down | KeyCode::Char('j' | 'k') => {
                self.review_choice = match self.review_choice {
                    ReviewChoice::Submit => ReviewChoice::Cancel,
                    ReviewChoice::Cancel => ReviewChoice::Submit,
                };
            }
            KeyCode::Char('p' | 'n') if key_event.modifiers.contains(KeyModifiers::CONTROL) => {
                self.review_choice = match self.review_choice {
                    ReviewChoice::Submit => ReviewChoice::Cancel,
                    ReviewChoice::Cancel => ReviewChoice::Submit,
                };
            }
            KeyCode::Char('1') if !key_event.modifiers.contains(KeyModifiers::CONTROL) => {
                self.submit_outcome(ToolRequestUserInputOutcome::Submitted);
            }
            KeyCode::Char('2') if !key_event.modifiers.contains(KeyModifiers::CONTROL) => {
                self.cancel_and_interrupt();
            }
            KeyCode::Enter => match self.review_choice {
                ReviewChoice::Submit => self.submit_outcome(ToolRequestUserInputOutcome::Submitted),
                ReviewChoice::Cancel => self.cancel_and_interrupt(),
            },
            _ => {}
        }
    }

    fn handle_single_select_key(&mut self, key_event: KeyEvent) {
        if matches!(key_event.code, KeyCode::Backspace | KeyCode::Delete) {
            if let Some(state) = self.current_state_mut() {
                state.clear_selection();
            }
            return;
        }

        if let KeyCode::Char(ch) = key_event.code
            && !key_event
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            if let Some(digit) = ch.to_digit(10)
                && digit >= 1
            {
                let idx = (digit - 1) as usize;
                let (option_count, allow_other) = self
                    .current_state()
                    .map(|s| (s.option_count, s.allow_other))
                    .unwrap_or((0, false));
                if idx < option_count {
                    self.select_single_option_and_advance(idx);
                    return;
                }
                if allow_other && idx == option_count {
                    if let Some(state) = self.current_state_mut() {
                        state.focused = QuestionFocus::Other;
                        state.editing_text = true;
                    }
                    return;
                }
                let footer_base = option_count + usize::from(allow_other);
                let actions = footer_actions_for_request(&self.request, self.current_question());
                if idx >= footer_base
                    && let Some(action) = actions.get(idx - footer_base)
                {
                    self.submit_outcome(action.outcome());
                    return;
                }
            } else if ch != ' '
                && self.current_state().is_some_and(|s| s.allow_other)
                && matches!(
                    self.current_state().map(|s| s.focused),
                    Some(QuestionFocus::Other)
                )
            {
                if let Some(state) = self.current_state_mut() {
                    state.editing_text = true;
                    state.other_text.insert_char(ch);
                }
                return;
            }
        }

        match key_event.code {
            KeyCode::Enter => {
                let focused = self.current_state().map(|s| s.focused);
                match focused {
                    Some(QuestionFocus::Option(idx)) => self.select_single_option_and_advance(idx),
                    Some(QuestionFocus::Other) => {
                        let has_text = self
                            .current_state()
                            .is_some_and(|s| !s.other_text.is_empty());
                        if has_text {
                            if let Some(state) = self.current_state_mut() {
                                state.selected_single = None;
                                state.selected_other = true;
                            }
                            self.advance_or_auto_submit();
                        } else if let Some(state) = self.current_state_mut() {
                            state.editing_text = true;
                        }
                    }
                    _ => {}
                }
            }
            KeyCode::Char(' ') => {
                if let Some(QuestionFocus::Option(idx)) = self.current_state().map(|s| s.focused) {
                    if let Some(state) = self.current_state_mut() {
                        state.selected_single = Some(idx);
                        state.selected_other = false;
                    }
                    if !self.has_submit_tab() {
                        self.submit_outcome(ToolRequestUserInputOutcome::Submitted);
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_multi_select_key(&mut self, key_event: KeyEvent) {
        if let KeyCode::Char(ch) = key_event.code
            && !key_event
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            if let Some(digit) = ch.to_digit(10)
                && digit >= 1
            {
                let idx = (digit - 1) as usize;
                let (option_count, allow_other) = self
                    .current_state()
                    .map(|s| (s.option_count, s.allow_other))
                    .unwrap_or((0, false));
                if idx < option_count {
                    if let Some(state) = self.current_state_mut() {
                        state.focused = QuestionFocus::Option(idx);
                        if let Some(checked) = state.selected_multi.get_mut(idx) {
                            *checked = !*checked;
                        }
                    }
                    return;
                }
                if allow_other && idx == option_count {
                    if let Some(state) = self.current_state_mut() {
                        state.focused = QuestionFocus::Other;
                        state.editing_text = true;
                    }
                    return;
                }
            } else if ch != ' '
                && matches!(
                    self.current_state().map(|s| s.focused),
                    Some(QuestionFocus::Other)
                )
            {
                if let Some(state) = self.current_state_mut() {
                    state.editing_text = true;
                    state.other_text.insert_char(ch);
                }
                return;
            }
        }

        match key_event.code {
            KeyCode::Char(' ') => match self.current_state().map(|s| s.focused) {
                Some(QuestionFocus::Option(idx)) => {
                    if let Some(state) = self.current_state_mut()
                        && let Some(checked) = state.selected_multi.get_mut(idx)
                    {
                        *checked = !*checked;
                    }
                }
                Some(QuestionFocus::Other) => {
                    if let Some(state) = self.current_state_mut() {
                        state.editing_text = true;
                    }
                }
                _ => {}
            },
            KeyCode::Enter => match self.current_state().map(|s| s.focused) {
                Some(QuestionFocus::Option(idx)) => {
                    if let Some(state) = self.current_state_mut()
                        && let Some(checked) = state.selected_multi.get_mut(idx)
                    {
                        *checked = !*checked;
                    }
                }
                Some(QuestionFocus::Other) => {
                    if let Some(state) = self.current_state_mut() {
                        state.editing_text = true;
                    }
                }
                Some(QuestionFocus::MultiAdvance) => {
                    self.advance_or_auto_submit();
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn handle_preview_key(&mut self, key_event: KeyEvent) {
        if let KeyCode::Char(ch) = key_event.code
            && !key_event
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            if ch == 'n' || ch == 'N' {
                if let Some(state) = self.current_state_mut() {
                    if let QuestionFocus::Option(idx) = state.focused {
                        state.last_focused_option = idx;
                    }
                    state.focused = QuestionFocus::Notes;
                    state.editing_text = true;
                }
                return;
            }
            if let Some(digit) = ch.to_digit(10)
                && digit >= 1
            {
                let idx = (digit - 1) as usize;
                let option_count = self.current_state().map_or(0, |s| s.option_count);
                if idx < option_count {
                    // In Preview mode, number keys jump focus so the user can inspect the preview
                    // before confirming with Enter (matching Claude Code's PreviewQuestionView).
                    if let Some(state) = self.current_state_mut() {
                        state.focused = QuestionFocus::Option(idx);
                        state.last_focused_option = idx;
                    }
                    return;
                }
            }
        }

        if key_event.code == KeyCode::Enter {
            let focused = self.current_state().map(|s| s.focused);
            match focused {
                Some(QuestionFocus::Option(idx)) => self.select_single_option_and_advance(idx),
                Some(QuestionFocus::Notes) => {
                    if let Some(state) = self.current_state_mut() {
                        state.editing_text = true;
                    }
                }
                _ => {}
            }
        }
    }

    fn handle_inline_edit_key(&mut self, key_event: KeyEvent) {
        let Some((mode, focused)) = self.current_state().map(|s| (s.mode, s.focused)) else {
            return;
        };
        let editing_notes = matches!(focused, QuestionFocus::Notes);

        match key_event.code {
            KeyCode::Esc => {
                if mode == QuestionDisplayMode::FreeformOnly {
                    self.cancel_and_interrupt();
                    return;
                }
                if let Some(state) = self.current_state_mut() {
                    state.editing_text = false;
                    if editing_notes {
                        let fallback = state
                            .last_focused_option
                            .min(state.option_count.saturating_sub(1));
                        state.focused = QuestionFocus::Option(fallback);
                    }
                }
            }
            KeyCode::Up => {
                if mode != QuestionDisplayMode::FreeformOnly {
                    if let Some(state) = self.current_state_mut() {
                        state.editing_text = false;
                    }
                    self.move_focus_vertical(/*down*/ false);
                }
            }
            KeyCode::Down => {
                if mode != QuestionDisplayMode::FreeformOnly {
                    if let Some(state) = self.current_state_mut() {
                        state.editing_text = false;
                    }
                    self.move_focus_vertical(/*down*/ true);
                }
            }
            KeyCode::Enter => {
                if editing_notes {
                    if let Some(state) = self.current_state_mut() {
                        state.editing_text = false;
                        let fallback = state
                            .last_focused_option
                            .min(state.option_count.saturating_sub(1));
                        state.focused = QuestionFocus::Option(fallback);
                    }
                    return;
                }
                match mode {
                    QuestionDisplayMode::SingleSelect => {
                        let has_text = self
                            .current_state()
                            .is_some_and(|s| !s.other_text.is_empty());
                        if let Some(state) = self.current_state_mut() {
                            state.editing_text = false;
                            if has_text {
                                state.selected_single = None;
                                state.selected_other = true;
                            }
                        }
                        if has_text {
                            self.advance_or_auto_submit();
                        }
                    }
                    QuestionDisplayMode::MultiSelect => {
                        if let Some(state) = self.current_state_mut() {
                            state.editing_text = false;
                            state.focused = QuestionFocus::MultiAdvance;
                        }
                    }
                    QuestionDisplayMode::FreeformOnly => {
                        self.advance_or_auto_submit();
                    }
                    QuestionDisplayMode::Preview => {}
                }
            }
            KeyCode::Backspace => {
                if let Some(state) = self.current_state_mut() {
                    if editing_notes {
                        state.notes_text.backspace();
                    } else {
                        state.other_text.backspace();
                    }
                }
            }
            KeyCode::Delete => {
                if let Some(state) = self.current_state_mut() {
                    if editing_notes {
                        state.notes_text.delete();
                    } else {
                        state.other_text.delete();
                    }
                }
            }
            KeyCode::Left => {
                if let Some(state) = self.current_state_mut() {
                    if editing_notes {
                        state.notes_text.move_left();
                    } else {
                        state.other_text.move_left();
                    }
                }
            }
            KeyCode::Right => {
                if let Some(state) = self.current_state_mut() {
                    if editing_notes {
                        state.notes_text.move_right();
                    } else {
                        state.other_text.move_right();
                    }
                }
            }
            KeyCode::Home => {
                if let Some(state) = self.current_state_mut() {
                    if editing_notes {
                        state.notes_text.move_home();
                    } else {
                        state.other_text.move_home();
                    }
                }
            }
            KeyCode::End => {
                if let Some(state) = self.current_state_mut() {
                    if editing_notes {
                        state.notes_text.move_end();
                    } else {
                        state.other_text.move_end();
                    }
                }
            }
            KeyCode::Char(ch)
                if !key_event
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                if let Some(state) = self.current_state_mut() {
                    if editing_notes {
                        state.notes_text.insert_char(ch);
                    } else {
                        state.other_text.insert_char(ch);
                    }
                }
            }
            _ => {}
        }
    }

    fn try_handle_tab_navigation(&mut self, key_event: KeyEvent) -> bool {
        if !self.has_submit_tab() {
            return false;
        }
        let total_tabs = self.total_tab_count();
        if total_tabs <= 1 {
            return false;
        }
        let go_prev = matches!(key_event.code, KeyCode::Left | KeyCode::BackTab)
            || (key_event.code == KeyCode::Tab
                && key_event.modifiers.contains(KeyModifiers::SHIFT));
        let go_next = matches!(key_event.code, KeyCode::Right | KeyCode::Tab)
            && !key_event.modifiers.contains(KeyModifiers::SHIFT);
        if go_prev {
            self.active_tab = if self.active_tab == 0 {
                total_tabs - 1
            } else {
                self.active_tab - 1
            };
            true
        } else if go_next {
            self.active_tab = (self.active_tab + 1) % total_tabs;
            true
        } else {
            false
        }
    }

    fn select_single_option_and_advance(&mut self, idx: usize) {
        if let Some(state) = self.current_state_mut() {
            state.focused = QuestionFocus::Option(idx);
            state.selected_single = Some(idx);
            state.selected_other = false;
        }
        self.advance_or_auto_submit();
    }

    fn advance_or_auto_submit(&mut self) {
        if !self.has_submit_tab() {
            self.submit_outcome(ToolRequestUserInputOutcome::Submitted);
            return;
        }
        let next = self.active_tab.saturating_add(1);
        if next < self.total_tab_count() {
            self.active_tab = next;
        }
    }

    fn is_move_up(&self, key_event: KeyEvent) -> bool {
        matches!(key_event.code, KeyCode::Up | KeyCode::Char('k'))
            && !key_event.modifiers.contains(KeyModifiers::CONTROL)
            || (key_event.code == KeyCode::Char('p')
                && key_event.modifiers.contains(KeyModifiers::CONTROL))
    }

    fn is_move_down(&self, key_event: KeyEvent) -> bool {
        matches!(key_event.code, KeyCode::Down | KeyCode::Char('j'))
            && !key_event.modifiers.contains(KeyModifiers::CONTROL)
            || (key_event.code == KeyCode::Char('n')
                && key_event.modifiers.contains(KeyModifiers::CONTROL))
    }

    fn move_focus_vertical(&mut self, down: bool) {
        let footer_count = footer_actions_for_request(&self.request, self.current_question()).len();
        let Some(state) = self.current_state_mut() else {
            return;
        };
        let mut items = Vec::new();
        for idx in 0..state.option_count {
            items.push(QuestionFocus::Option(idx));
        }
        if state.allow_other {
            items.push(QuestionFocus::Other);
        }
        if state.mode == QuestionDisplayMode::MultiSelect {
            items.push(QuestionFocus::MultiAdvance);
        }
        for idx in 0..footer_count {
            items.push(QuestionFocus::Footer(idx));
        }
        if items.is_empty() {
            return;
        }
        let current_pos = items
            .iter()
            .position(|item| *item == state.focused)
            .unwrap_or(0);
        let next_pos = if down {
            (current_pos + 1) % items.len()
        } else if current_pos == 0 {
            items.len() - 1
        } else {
            current_pos - 1
        };
        state.focused = items[next_pos];
        if let QuestionFocus::Option(idx) = state.focused {
            state.last_focused_option = idx;
        }
        if matches!(state.focused, QuestionFocus::Other)
            && state.mode == QuestionDisplayMode::FreeformOnly
        {
            state.editing_text = true;
        }
    }
}
