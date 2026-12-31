//! Toggle the same retained conversation between grouped and detailed rows.
use super::*;
use crate::history_cell::HistoryRenderMode;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DetailMode {
    Compact,
    Expanded,
    /// Inline terminals need a temporary viewport; restore their scrollback on exit.
    Temporary,
}

impl DetailMode {
    pub(super) fn render_mode(self, widget: &ChatWidget) -> HistoryRenderMode {
        match self {
            Self::Compact => widget.history_render_mode(),
            Self::Expanded | Self::Temporary => HistoryRenderMode::Transcript,
        }
    }
}

impl App {
    pub(in crate::app) fn apply_screen_mode(
        &mut self,
        tui: &mut tui::Tui,
        mode: codex_config::types::AltScreenMode,
    ) -> Result<()> {
        let behavior = crate::determine_alt_screen_behavior(tui.no_alt_screen, mode);
        tui.set_alt_screen_enabled(behavior != AltScreenBehavior::Disabled);
        if behavior == AltScreenBehavior::Owned {
            if let Some(screen) = &mut self.owned_screen {
                // A temporary transcript already owns the terminal. Promote it in place.
                if screen.details == DetailMode::Temporary {
                    screen.details = DetailMode::Expanded;
                }
            } else {
                tui.enter_owned_alt_screen()?;
                let mut screen = OwnedScreen::new(&self.chat_widget, self.keymap.pager.clone());
                screen.viewport.replace_cells(self.transcript_cells.clone());
                self.owned_screen = Some(screen);
                self.sync_owned_screen_render_mode();
            }
        } else if self.owned_screen.take().is_some() {
            let result = tui.leave_alt_screen();
            self.schedule_immediate_resize_reflow(tui);
            result?;
        }
        Ok(())
    }

    pub(in crate::app) fn handle_detail_key(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        key: KeyEvent,
    ) -> bool {
        let toggle = self.keymap.app.open_transcript.is_pressed(key);
        let close = crate::key_hint::plain(KeyCode::Esc).is_press(key)
            || self.keymap.pager.close_transcript.is_pressed(key);
        if !toggle && !close {
            return false;
        }
        let mode = self.visible_screen_mut().map(|screen| screen.details);
        if !toggle && matches!(mode, None | Some(DetailMode::Compact)) {
            return false;
        }
        match mode {
            None => {
                if let Err(err) = tui.enter_owned_alt_screen() {
                    self.chat_widget
                        .add_error_message(format!("Cannot show details: {err}"));
                    return true;
                }
                let mut screen = OwnedScreen::new(&self.chat_widget, self.keymap.pager.clone());
                screen.details = DetailMode::Temporary;
                screen
                    .viewport
                    .set_render_mode(HistoryRenderMode::Transcript);
                screen.viewport.replace_cells(self.transcript_cells.clone());
                self.owned_screen = Some(screen);
                if let Some(thread_id) = self.chat_widget.thread_id()
                    && app_server.has_older_history(thread_id)
                {
                    self.request_older_history_page(app_server, thread_id);
                }
            }
            Some(DetailMode::Temporary) => {
                self.owned_screen = None;
                let _ = tui.leave_alt_screen();
                self.schedule_immediate_resize_reflow(tui);
            }
            Some(DetailMode::Compact | DetailMode::Expanded) => {
                if let Some(screen) = self.visible_screen_mut() {
                    screen.selection.clear();
                    screen.details = if screen.details == DetailMode::Compact {
                        DetailMode::Expanded
                    } else {
                        DetailMode::Compact
                    };
                }
            }
        }
        tui.frame_requester().schedule_frame();
        true
    }
}
