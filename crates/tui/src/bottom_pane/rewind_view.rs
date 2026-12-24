use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use ratatui::text::Line;

use crate::app_event_sender::AppEventSender;
use crate::key_hint::KeyBindingListExt;
use crate::keymap::KeymapContext;
use crate::keymap::KeymapContextSet;
use crate::keymap::ListAction;
use crate::keymap::ListKeymap;

use super::CancellationEvent;
use super::ViewCompletion;
use super::bottom_pane_view::BottomPaneView;
use super::popup_consts::accept_cancel_hint_line;

mod render;

const PROMPT_ROW_HEIGHT: u16 = 3;
const PROMPT_SCROLL_HINT_ROWS: u16 = 2;
const MAX_PROMPT_LINES: usize = 4;
const MAX_REWIND_ROWS: usize = 3;

pub(crate) type RewindAction = Box<dyn Fn(&AppEventSender) + Send + Sync>;
pub(crate) type RewindRestoreAction = Box<dyn Fn(&AppEventSender, Option<String>) + Send + Sync>;

pub(crate) struct RewindPromptItem {
    pub(crate) prompt: String,
    pub(crate) code_summary: Option<Line<'static>>,
    pub(crate) is_current: bool,
    pub(crate) action: RewindAction,
}

pub(crate) struct RewindRestoreOption {
    pub(crate) label: String,
    pub(crate) details: Vec<Line<'static>>,
    /// When `Some`, focusing this option lets the user type optional inline context
    /// (used by "Summarize from here", matching Claude Code's `MessageSelector`).
    pub(crate) input_placeholder: Option<&'static str>,
    pub(crate) input_value: String,
    pub(crate) action: RewindRestoreAction,
}

pub(crate) enum RewindViewParams {
    Prompts {
        view_id: &'static str,
        items: Vec<RewindPromptItem>,
        on_cancel: RewindAction,
    },
    Restore {
        view_id: &'static str,
        prompt: String,
        options: Vec<RewindRestoreOption>,
        warning: Line<'static>,
        on_cancel: RewindAction,
    },
}

enum RewindViewKind {
    Prompts {
        items: Vec<RewindPromptItem>,
    },
    Restore {
        prompt: String,
        options: Vec<RewindRestoreOption>,
        warning: Line<'static>,
    },
}

pub(crate) struct RewindView {
    view_id: &'static str,
    kind: RewindViewKind,
    selected_idx: Option<usize>,
    completion: Option<ViewCompletion>,
    dismiss_after_child_accept: bool,
    app_event_tx: AppEventSender,
    on_cancel: RewindAction,
    keymap: ListKeymap,
    footer_hint: Line<'static>,
}

impl RewindView {
    pub(crate) fn new(
        params: RewindViewParams,
        app_event_tx: AppEventSender,
        keymap: ListKeymap,
    ) -> Self {
        let (view_id, kind, selected_idx, cancel_label, on_cancel) = match params {
            RewindViewParams::Prompts {
                view_id,
                items,
                on_cancel,
            } => {
                let selected_idx = items.len().checked_sub(1);
                (
                    view_id,
                    RewindViewKind::Prompts { items },
                    selected_idx,
                    "to cancel",
                    on_cancel,
                )
            }
            RewindViewParams::Restore {
                view_id,
                prompt,
                options,
                warning,
                on_cancel,
            } => {
                let selected_idx = (!options.is_empty()).then_some(0);
                (
                    view_id,
                    RewindViewKind::Restore {
                        prompt,
                        options,
                        warning,
                    },
                    selected_idx,
                    "to go back",
                    on_cancel,
                )
            }
        };
        let footer_hint = accept_cancel_hint_line(
            keymap.primary_hint(ListAction::Accept),
            "to continue",
            keymap.primary_hint(ListAction::Cancel),
            cancel_label,
        );
        Self {
            view_id,
            kind,
            selected_idx,
            completion: None,
            dismiss_after_child_accept: false,
            app_event_tx,
            on_cancel,
            keymap,
            footer_hint,
        }
    }

    fn item_count(&self) -> usize {
        match &self.kind {
            RewindViewKind::Prompts { items } => items.len(),
            RewindViewKind::Restore { options, .. } => options.len(),
        }
    }

    fn move_up(&mut self) {
        let Some(selected_idx) = self.selected_idx else {
            return;
        };
        self.selected_idx = Some(selected_idx.saturating_sub(1));
    }

    fn move_down(&mut self) {
        let Some(selected_idx) = self.selected_idx else {
            return;
        };
        self.selected_idx = Some(
            selected_idx
                .saturating_add(1)
                .min(self.item_count().saturating_sub(1)),
        );
    }

    fn jump_top(&mut self) {
        if self.item_count() > 0 {
            self.selected_idx = Some(0);
        }
    }

    fn jump_bottom(&mut self) {
        self.selected_idx = self.item_count().checked_sub(1);
    }

    fn page_up(&mut self) {
        let Some(selected_idx) = self.selected_idx else {
            return;
        };
        self.selected_idx = Some(selected_idx.saturating_sub(MAX_REWIND_ROWS));
    }

    fn page_down(&mut self) {
        let Some(selected_idx) = self.selected_idx else {
            return;
        };
        self.selected_idx = Some(
            selected_idx
                .saturating_add(MAX_REWIND_ROWS)
                .min(self.item_count().saturating_sub(1)),
        );
    }

    fn selected_restore_option_mut(&mut self) -> Option<&mut RewindRestoreOption> {
        let selected_idx = self.selected_idx?;
        match &mut self.kind {
            RewindViewKind::Restore { options, .. } => options.get_mut(selected_idx),
            RewindViewKind::Prompts { .. } => None,
        }
    }

    fn try_handle_inline_input(&mut self, key_event: KeyEvent) -> bool {
        let Some(option) = self.selected_restore_option_mut() else {
            return false;
        };
        if option.input_placeholder.is_none() {
            return false;
        }
        match key_event.code {
            KeyCode::Char('u') if key_event.modifiers == KeyModifiers::CONTROL => {
                option.input_value.clear();
                true
            }
            KeyCode::Char('w') if key_event.modifiers == KeyModifiers::CONTROL => {
                let trimmed_end = option.input_value.trim_end().len();
                option.input_value.truncate(trimmed_end);
                while option
                    .input_value
                    .chars()
                    .last()
                    .is_some_and(|ch| !ch.is_whitespace())
                {
                    option.input_value.pop();
                }
                true
            }
            KeyCode::Char(ch)
                if !ch.is_control()
                    && !key_event
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                option.input_value.push(ch);
                true
            }
            KeyCode::Backspace => {
                option.input_value.pop();
                true
            }
            _ => false,
        }
    }

    fn selected_option_accepts_inline_input(&self) -> bool {
        let Some(selected_idx) = self.selected_idx else {
            return false;
        };
        match &self.kind {
            RewindViewKind::Restore { options, .. } => options
                .get(selected_idx)
                .is_some_and(|option| option.input_placeholder.is_some()),
            RewindViewKind::Prompts { .. } => false,
        }
    }

    fn accept(&mut self) {
        let Some(selected_idx) = self.selected_idx else {
            return;
        };
        match &self.kind {
            RewindViewKind::Prompts { items } => {
                let Some(item) = items.get(selected_idx) else {
                    return;
                };
                (item.action)(&self.app_event_tx);
                if !item.is_current {
                    self.dismiss_after_child_accept = true;
                } else {
                    self.completion = Some(ViewCompletion::Accepted);
                }
            }
            RewindViewKind::Restore { options, .. } => {
                let Some(option) = options.get(selected_idx) else {
                    return;
                };
                let feedback = option.input_placeholder.and_then(|_| {
                    let trimmed = option.input_value.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                });
                (option.action)(&self.app_event_tx, feedback);
                self.completion = Some(ViewCompletion::Accepted);
            }
        }
    }

    fn cancel(&mut self) {
        (self.on_cancel)(&self.app_event_tx);
        self.completion = Some(ViewCompletion::Cancelled);
    }
}

impl BottomPaneView for RewindView {
    fn handle_key_event(&mut self, key_event: KeyEvent) {
        if matches!(key_event.code, KeyCode::Enter)
            && !key_event
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            self.accept();
            return;
        }
        if matches!(key_event.code, KeyCode::Esc) {
            self.cancel();
            return;
        }
        if matches!(key_event.code, KeyCode::Up) {
            self.move_up();
            return;
        }
        if matches!(key_event.code, KeyCode::Down) {
            self.move_down();
            return;
        }
        // When focused on an inline-input option ("Summarize from here"), give printable
        // characters, Backspace, Ctrl+U, and Ctrl+W priority over custom list keybindings so
        // typing never triggers cancel/accept unexpectedly.
        if self.selected_option_accepts_inline_input() && self.try_handle_inline_input(key_event) {
            return;
        }
        if self.keymap.accept.is_pressed(key_event) {
            self.accept();
            return;
        }
        if self.keymap.cancel.is_pressed(key_event) {
            self.cancel();
            return;
        }
        match key_event {
            _ if self.keymap.move_up.is_pressed(key_event) => self.move_up(),
            _ if self.keymap.move_down.is_pressed(key_event) => self.move_down(),
            _ if self.keymap.page_up.is_pressed(key_event) => self.page_up(),
            _ if self.keymap.page_down.is_pressed(key_event) => self.page_down(),
            _ if self.keymap.jump_top.is_pressed(key_event) => self.jump_top(),
            _ if self.keymap.jump_bottom.is_pressed(key_event) => self.jump_bottom(),
            _ => {}
        }
    }

    fn handle_paste(&mut self, pasted: String) -> bool {
        let Some(option) = self.selected_restore_option_mut() else {
            return false;
        };
        if option.input_placeholder.is_none() {
            return false;
        }
        let cleaned = pasted
            .chars()
            .map(|ch| {
                if matches!(ch, '\r' | '\n' | '\t') {
                    ' '
                } else {
                    ch
                }
            })
            .filter(|ch| !ch.is_control())
            .collect::<String>();
        option.input_value.push_str(&cleaned);
        true
    }

    fn keymap_contexts(&self) -> KeymapContextSet {
        KeymapContextSet::new(KeymapContext::List)
    }

    fn is_complete(&self) -> bool {
        self.completion.is_some()
    }

    fn completion(&self) -> Option<ViewCompletion> {
        self.completion
    }

    fn dismiss_after_child_accept(&self) -> bool {
        self.dismiss_after_child_accept
    }

    fn clear_dismiss_after_child_accept(&mut self) {
        self.dismiss_after_child_accept = false;
    }

    fn view_id(&self) -> Option<&'static str> {
        Some(self.view_id)
    }

    fn selected_index(&self) -> Option<usize> {
        self.selected_idx
    }

    fn on_ctrl_c(&mut self) -> CancellationEvent {
        self.cancel();
        CancellationEvent::Handled
    }

    fn prefer_esc_to_handle_key_event(&self) -> bool {
        true
    }
}

#[cfg(test)]
#[path = "../../test/bottom_pane/rewind_view_tests.rs"]
mod tests;
