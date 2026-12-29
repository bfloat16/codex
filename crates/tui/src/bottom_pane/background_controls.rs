//! Background management shortcuts shared by the prompt and both task browsers.
use std::collections::HashMap;
use std::time::Duration;
use std::time::Instant;

use codex_app_server_protocol::SubagentTask;
use codex_app_server_protocol::SubagentTaskStatus;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use crossterm::event::KeyModifiers;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::widgets::Clear;
use ratatui::widgets::Widget;

use super::BottomPane;
use super::agents_view::AGENTS_VIEW_ID;
use super::tasks_view::TASKS_VIEW_ID;
use crate::app_event::AppEvent;
use crate::key_hint;

#[derive(Default)]
pub(super) struct StopAgentsShortcut {
    prefix: Option<Instant>,
    confirmation: Option<(Instant, Vec<String>)>,
    notice: Option<(Instant, &'static str)>,
}

impl BottomPane {
    fn task_browser_active(&self) -> bool {
        matches!(
            self.active_view().and_then(super::BottomPaneView::view_id),
            Some(TASKS_VIEW_ID | AGENTS_VIEW_ID)
        )
    }

    pub(crate) fn has_full_screen_view(&self) -> bool {
        self.task_browser_active() || self.config_is_open()
    }

    pub(crate) fn handle_agent_stop_key(
        &mut self,
        key: KeyEvent,
        tasks: &HashMap<String, SubagentTask>,
        now: Instant,
    ) -> bool {
        if key.kind != KeyEventKind::Press {
            return false;
        }
        let browser = self.task_browser_active();
        let state = &mut self.agent_stop;
        if !browser && (!self.view_stack.is_empty() || self.composer.popup_active()) {
            *state = StopAgentsShortcut::default();
            return false;
        }
        if key_hint::ctrl(KeyCode::Char('x')).is_press(key) {
            state.prefix = Some(now + crate::keymap::KEY_CHORD_TIMEOUT);
            return true;
        }
        if state.prefix.take().is_none_or(|until| now >= until)
            || !key_hint::ctrl(KeyCode::Char('k')).is_press(key)
        {
            state.confirmation = None;
            state.notice = None;
            return false;
        }
        let mut ids: Vec<_> = tasks
            .values()
            .filter(|task| task.is_backgrounded && task.status == SubagentTaskStatus::Running)
            .map(|task| task.agent_id.clone())
            .collect();
        ids.sort_unstable();
        let confirmation = state.confirmation.take();
        let (message, seconds) = if ids.is_empty() {
            ("No background agents running", 2)
        } else if let Some((deadline, targets)) = confirmation
            && now <= deadline
            && ids.iter().all(|id| targets.binary_search(id).is_ok())
        {
            // Never stop an agent launched after the first confirmation.
            for agent_id in ids {
                self.app_event_tx.send(AppEvent::StopSubagent { agent_id });
            }
            ("Stopping background agents…", 2)
        } else {
            state.confirmation = Some((now + Duration::from_secs(/*secs*/ 3), ids));
            ("Press ctrl+x ctrl+k again to stop background agents", 3)
        };
        let duration = Duration::from_secs(seconds);
        if browser {
            state.notice = Some((now + duration, message));
            self.request_redraw_in(duration);
            self.request_redraw();
        } else {
            self.show_footer_flash(message.cyan().into(), duration);
        }
        true
    }

    pub(super) fn render_stop_notice(&self, area: Rect, buf: &mut Buffer) {
        if !area.is_empty()
            && self.task_browser_active()
            && let Some((until, text)) = self.agent_stop.notice
            && Instant::now() < until
        {
            let row = Rect::new(area.x, area.bottom() - 1, area.width, /*height*/ 1);
            Clear.render(row, buf);
            text.cyan().render(row, buf);
        }
    }
}

pub(super) fn browser_key(key: KeyEvent) -> Option<KeyCode> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    match (key.modifiers, key.code) {
        (KeyModifiers::CONTROL, KeyCode::Char('p')) | (KeyModifiers::NONE, KeyCode::Char('k')) => {
            Some(KeyCode::Up)
        }
        (KeyModifiers::CONTROL, KeyCode::Char('n')) | (KeyModifiers::NONE, KeyCode::Char('j')) => {
            Some(KeyCode::Down)
        }
        (KeyModifiers::CONTROL, KeyCode::Char('c')) => Some(KeyCode::Char('q')),
        (modifiers, _) if key_hint::has_ctrl_or_alt(modifiers) => None,
        (_, code)
            if key.kind == KeyEventKind::Press
                || matches!(
                    code,
                    KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown
                ) =>
        {
            Some(code)
        }
        _ => None,
    }
}

pub(super) fn navigate_list(
    code: KeyCode,
    scroll: &mut super::scroll_state::ScrollState,
    len: usize,
    page: usize,
) -> bool {
    match code {
        KeyCode::Up => scroll.selected_idx = scroll.selected_idx.map(|i| i.saturating_sub(1)),
        KeyCode::Down => {
            scroll.selected_idx = scroll
                .selected_idx
                .map(|i| (i + 1).min(len.saturating_sub(1)))
        }
        KeyCode::PageUp => scroll.page_up_clamped(len, page),
        KeyCode::PageDown => scroll.page_down_clamped(len, page),
        KeyCode::Home => scroll.jump_top(len, page),
        KeyCode::End => scroll.jump_bottom(len, page),
        _ => return false,
    }
    scroll.ensure_visible(len, page);
    true
}

pub(super) fn navigate_detail(code: KeyCode, scroll: &mut usize, bottom: usize, page: usize) {
    match code {
        KeyCode::Up | KeyCode::PageUp => {
            let by = if code == KeyCode::Up { 1 } else { page };
            *scroll = (*scroll).min(bottom).saturating_sub(by);
        }
        KeyCode::Down | KeyCode::PageDown => {
            let by = if code == KeyCode::Down { 1 } else { page };
            *scroll = scroll.saturating_add(by).min(bottom);
            if *scroll == bottom {
                *scroll = usize::MAX;
            }
        }
        KeyCode::Home => *scroll = 0,
        KeyCode::End => *scroll = usize::MAX,
        _ => {}
    }
}
