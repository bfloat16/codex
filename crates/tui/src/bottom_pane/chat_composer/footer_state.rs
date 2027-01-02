//! Footer and status-row presentation state for the chat composer.
//! Owners schedule flash expiry redraws; replacing a draft clears its flash.

use std::time::Instant;

use ratatui::text::Line;

use crate::bottom_pane::footer::CollaborationModeIndicator;
use crate::bottom_pane::footer::FooterMode;
use crate::bottom_pane::footer::GoalStatusIndicator;
use crate::bottom_pane::footer_two_line::BackgroundTasksFooterState;
use crate::bottom_pane::footer_two_line::PermissionModeBadge;
use crate::key_hint::KeyBinding;
use crate::key_hint::ShortcutHint;
use std::time::Duration;

impl super::ChatComposer {
    pub(crate) fn footer_flash_delay(&self) -> Option<Duration> {
        self.footer
            .flash
            .as_ref()
            .and_then(|flash| flash.expires_at.checked_duration_since(Instant::now()))
    }

    pub(crate) fn show_footer_flash(&mut self, line: Line<'static>, duration: Duration) {
        self.footer.show_flash(line, duration);
    }
}

/// Only these fields follow the displayed thread. Input and its controls stay on main.
#[derive(Default)]
pub(super) struct StatusLineState {
    pub(super) context_window_percent: Option<i64>,
    pub(super) context_window_used_tokens: Option<i64>,
    pub(super) context_window_pending: bool,
    pub(super) status_line_value: Option<Line<'static>>,
    pub(super) status_line_hyperlink_url: Option<String>,
    pub(super) status_line_enabled: bool,
}

impl crate::bottom_pane::BottomPane {
    pub(crate) fn display_agent_status_line(
        &mut self,
        agent: &Self,
        line: Option<Line<'static>>,
        hyperlink: Option<String>,
    ) {
        let source = &agent.composer.footer.main;
        self.composer.footer.agent = Some(StatusLineState {
            context_window_percent: source.context_window_percent,
            context_window_used_tokens: source.context_window_used_tokens,
            context_window_pending: source.context_window_pending,
            status_line_enabled: line.is_some(),
            status_line_value: line,
            status_line_hyperlink_url: hyperlink,
        });
    }
}

pub(super) struct FooterState {
    pub(super) main: StatusLineState,
    pub(super) agent: Option<StatusLineState>,
    pub(super) quit_shortcut_expires_at: Option<Instant>,
    pub(super) quit_shortcut_key: KeyBinding,
    pub(super) esc_backtrack_hint: bool,
    pub(super) use_shift_enter_hint: bool,
    pub(super) mode: FooterMode,
    pub(super) hint_override: Option<Vec<(String, String)>>,
    pub(super) flash: Option<FooterFlash>,
    pub(super) collaboration_mode_indicator: Option<CollaborationModeIndicator>,
    pub(super) goal_status_indicator: Option<GoalStatusIndicator>,
    pub(super) ide_context_active: bool,
    pub(super) side_conversation_context_label: Option<String>,
    pub(super) active_agent_label: Option<String>,
    pub(super) permission_mode_badge: Option<PermissionModeBadge>,
    pub(super) background_tasks: BackgroundTasksFooterState,
    pub(super) external_editor_key: Option<ShortcutHint>,
    pub(super) show_transcript_key: Option<ShortcutHint>,
    pub(super) insert_newline_key: Option<ShortcutHint>,
    pub(super) queue_key: Option<ShortcutHint>,
    pub(super) toggle_shortcuts_key: Option<ShortcutHint>,
    pub(super) history_search_key: Option<ShortcutHint>,
    pub(super) reasoning_down_key: Option<ShortcutHint>,
    pub(super) reasoning_up_key: Option<ShortcutHint>,
}

#[derive(Clone, Debug)]
pub(super) struct FooterFlash {
    pub(super) line: Line<'static>,
    pub(super) expires_at: Instant,
}

impl FooterState {
    pub(super) fn displayed(&self) -> &StatusLineState {
        self.agent.as_ref().unwrap_or(&self.main)
    }

    pub(super) fn flash_visible(&self) -> bool {
        self.flash
            .as_ref()
            .is_some_and(|flash| Instant::now() < flash.expires_at)
    }

    pub(super) fn show_flash(&mut self, line: Line<'static>, duration: Duration) {
        let expires_at = Instant::now()
            .checked_add(duration)
            .unwrap_or_else(Instant::now);
        self.flash = Some(FooterFlash { line, expires_at });
    }

    #[cfg(test)]
    #[cfg_attr(test, allow(dead_code))]
    pub(super) fn status_line_text(&self) -> Option<String> {
        self.displayed().status_line_value.as_ref().map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
    }
}
