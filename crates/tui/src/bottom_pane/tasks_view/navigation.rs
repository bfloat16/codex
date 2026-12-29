//! Keep task actions attached to stable IDs while notifications reorder the list.
use super::*;
use crate::bottom_pane::background_controls;

impl TasksView {
    pub(super) fn navigate(&mut self, key: KeyEvent) {
        let Some(code) = background_controls::browser_key(key) else {
            return;
        };
        let page = self.page_size.get().max(1);
        match code {
            KeyCode::Char('q') => self.complete = true,
            KeyCode::Char('x') => self.stop_selected_task(),
            KeyCode::Char('r') => self.refresh_current_detail(),
            KeyCode::Char('f') if !self.transcript_mode => {
                if let TasksViewScreen::Detail(TaskDetailScreen::Agent { scroll, .. }) =
                    &self.screen
                {
                    self.parent_scroll = Some(*scroll);
                }
                if let Some(TaskRowId::Agent(id)) =
                    self.detail_id().or_else(|| self.selected_row_id())
                {
                    if matches!(self.screen, TasksViewScreen::List) {
                        self.open_detail_for(TaskRowId::Agent(id));
                    }
                    self.transcript_mode = true;
                    if let TasksViewScreen::Detail(TaskDetailScreen::Agent { scroll, .. }) =
                        &mut self.screen
                    {
                        *scroll = usize::MAX;
                    }
                }
            }
            _ => match &mut self.screen {
                TasksViewScreen::List => {
                    let len = self.visible_row_ids().len();
                    match code {
                        KeyCode::Esc => self.complete = true,
                        KeyCode::Enter | KeyCode::Right => {
                            if let Some(id) = self.selected_row_id() {
                                self.open_detail_for(id);
                            }
                        }
                        _ if background_controls::navigate_list(
                            code,
                            &mut self.scroll,
                            len,
                            page,
                        ) =>
                        {
                            self.guard_replacement = false
                        }
                        _ => {}
                    }
                }
                TasksViewScreen::Detail(detail) => {
                    let scroll = match detail {
                        TaskDetailScreen::Shell { scroll, .. }
                        | TaskDetailScreen::Agent { scroll, .. }
                        | TaskDetailScreen::Mcp { scroll, .. } => scroll,
                    };
                    let bottom = self.last_detail_max_scroll.get();
                    match code {
                        KeyCode::Esc | KeyCode::Left | KeyCode::Backspace => {
                            if let Some(parent) = self.parent_scroll.take() {
                                *scroll = parent;
                                self.transcript_mode = false;
                            } else {
                                self.leave_detail();
                            }
                        }
                        _ => background_controls::navigate_detail(code, scroll, bottom, page),
                    }
                }
            },
        }
    }

    // Read the final tail even when an in-flight request raced completion.
    // Live shells already stream deltas, so skip their periodic reads.
    pub(super) fn refresh_live_detail(&mut self, now: Instant) {
        let TasksViewScreen::Detail(
            TaskDetailScreen::Shell { loading: false, .. }
            | TaskDetailScreen::Agent { loading: false, .. }
            | TaskDetailScreen::Mcp { loading: false, .. },
        ) = &self.screen
        else {
            return;
        };
        if !self.final_read {
            return;
        }
        let running = self
            .detail_id()
            .is_some_and(|id| self.running_row_ids().contains(&id));
        if !running
            || (!matches!(
                self.screen,
                TasksViewScreen::Detail(TaskDetailScreen::Shell { .. })
            ) && now.saturating_duration_since(self.last_read)
                >= Duration::from_secs(/*secs*/ 2))
        {
            self.final_read = running;
            self.last_read = now;
            self.refresh_current_detail();
        }
    }
}
