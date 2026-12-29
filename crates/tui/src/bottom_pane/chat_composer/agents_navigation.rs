//! Availability of the empty-prompt agents shortcut (`← for agents`) and its footer hint.
//!
//! Draft contents, transient input surfaces, and explicit editor remaps take precedence over
//! navigation.

use super::*;

impl ChatComposer {
    pub(crate) fn set_agents_navigation_enabled(&mut self, enabled: bool) {
        self.agents_navigation_enabled = enabled;
    }

    pub(super) fn agents_navigation_available(&self) -> bool {
        let move_left = if self.draft.textarea.is_vim_normal_mode() {
            &self.vim_normal_keymap.move_left
        } else {
            &self.editor_keymap.move_left
        };
        self.agents_navigation_enabled
            && move_left.is_pressed(KeyCode::Left.into())
            && self.has_focus
            && self.draft.input_enabled
            && self.slash_commands_enabled()
            && self.is_empty()
            && !self.is_in_paste_burst()
            && !self.popup_active()
            && !self.draft.textarea.is_vim_operator_pending()
    }

    pub(crate) fn agent_panel_navigation_available(&self) -> bool {
        self.has_focus
            && self.draft.input_enabled
            && self.is_empty()
            && !self.draft.is_bash_mode
            && !self.is_in_paste_burst()
            && !self.popup_active()
            && !self.history.is_navigating()
            && !self.draft.textarea.is_vim_operator_pending()
            && self.footer.mode != FooterMode::ShortcutOverlay
    }

    pub(in crate::bottom_pane) fn handle_tasks_shortcut(&mut self, key_event: KeyEvent) -> bool {
        let tasks = self.footer.background_tasks;
        let has_background_tasks = tasks.total_background_count() > 0 || tasks.has_recent_tasks();
        let tasks_shortcut_allowed = has_background_tasks
            && self.has_focus
            && self.draft.input_enabled
            && !self.draft.is_bash_mode
            && self.draft.textarea.vim_query().is_none()
            && !self.is_in_paste_burst()
            && !self.popup_active()
            && !self.draft.textarea.is_vim_operator_pending();
        if tasks_shortcut_allowed
            && ((!self.is_empty() && key_hint::shift(KeyCode::Down).is_press(key_event))
                || (self.is_empty()
                    && !self.history.is_navigating()
                    && key_hint::plain(KeyCode::Down).is_press(key_event)))
        {
            self.app_event_tx.send(AppEvent::OpenTasksView {
                initial_tab: crate::bottom_pane::TasksViewTab::All,
            });
            return true;
        }

        false
    }
}
