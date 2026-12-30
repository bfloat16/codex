//! Prompt rewind (`/rewind` and double-Esc) and read-only transcript overlay event routing.
//!
//! Aligned with Claude Code's `MessageSelector`:
//! - Double-`Esc` (when composer is empty) or `/rewind` (`/undo`, `/checkpoint`) opens the rewind
//!   prompt picker with real per-turn file diff summaries from Core's `FileHistory`.
//! - Each `UserHistoryCell` carries its canonical `turn_id` directly from Core—eliminating
//!   fragile text-matching heuristics.
//! - Selecting a prompt previews cumulative code diff stats (`+N -M`) and presents:
//!   1. Restore code and conversation
//!   2. Restore conversation
//!   3. Restore code
//!   4. Summarize from here (with optional inline context)
//!   5. Never mind

mod legacy_input;

use std::any::TypeId;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use crate::app::App;
use crate::app_event::AppEvent;
use crate::app_event::BacktrackRestoreMode;
use crate::app_server_session::AppServerSession;
use crate::bottom_pane::LocalAudioAttachment;
use crate::bottom_pane::LocalImageAttachment;
use crate::bottom_pane::RewindPromptItem;
use crate::bottom_pane::RewindRestoreOption;
use crate::bottom_pane::RewindViewParams;
use crate::chatwidget::UserMessage;
#[cfg(test)]
use crate::history_cell::AgentMessageCell;
use crate::history_cell::CompactionBoundaryCell;
use crate::history_cell::SessionInfoCell;
use crate::history_cell::UserHistoryCell;
use crate::pager_overlay::Overlay;
use crate::pager_overlay::TranscriptHistoryState;
use crate::tui;
use crate::tui::TuiEvent;
use codex_app_server_protocol::ThreadItem;
use codex_app_server_protocol::ThreadRewindCheckpointSummary;
use codex_app_server_protocol::ThreadRewindDiffStats;
use codex_app_server_protocol::Turn;
use codex_app_server_protocol::TurnStatus;
use codex_protocol::ThreadId;
use codex_protocol::models::local_audio_label_text;
use codex_protocol::models::local_image_label_text;
use color_eyre::eyre::Result;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;

const NO_PREVIOUS_MESSAGE_TO_EDIT: &str = "No previous message to edit.";
pub(crate) const BACKTRACK_MESSAGE_VIEW_ID: &str = "backtrack-message";
pub(crate) const BACKTRACK_RESTORE_VIEW_ID: &str = "backtrack-restore";
pub(crate) const SIDE_EDIT_PREVIOUS_UNAVAILABLE_MESSAGE: &str =
    "Editing previous prompts is unavailable in side conversations.";

/// Aggregates all rewind/backtrack state used by `App`.
#[derive(Default)]
pub(crate) struct BacktrackState {
    /// True when Esc has primed backtrack mode in the main view.
    pub(crate) primed: bool,
    /// Session id of the base thread whose transcript is being inspected.
    pub(crate) base_id: Option<ThreadId>,
    /// Index of the user message selected by legacy backtrack tests and pagination state.
    pub(crate) nth_user_message: usize,
    /// Legacy transcript-preview state retained for paginated transcript bookkeeping.
    pub(crate) overlay_preview_active: bool,
    /// True while older persisted pages are being loaded before opening the prompt picker.
    pub(crate) loading_older_history: bool,
    pub(crate) pending_rollback: Option<PendingBacktrackRollback>,
    /// Turn ID received from `TurnStarted` before the optimistic `InsertHistoryCell` was drained.
    pub(crate) pending_turn_id_for_user_cell: Option<String>,
    /// Tracks the `turn_id` of the most recent `ItemCompleted(UserMessage)` so a second
    /// `UserMessage` within the same turn (a steered prompt) binds to its own `item_id`.
    pub(crate) last_user_message_turn_id: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct PendingBacktrackRollback {
    pub(crate) selection: BacktrackSelection,
}

/// A user-visible rewind choice bound directly to its canonical `turn_id` when available.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BacktrackSelection {
    pub(crate) thread_id: ThreadId,
    /// The selected user message, counted from the most recent session start.
    pub(crate) nth_user_message: usize,
    /// Canonical turn ID from Core when known.
    pub(crate) turn_id: Option<String>,
    pub(crate) prompt: UserMessage,
}

impl App {
    pub(crate) async fn handle_backtrack_overlay_event(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        event: TuiEvent,
    ) -> Result<bool> {
        self.handle_legacy_transcript_event(tui, app_server, event)
    }

    /// Handle global Esc presses for backtracking when no overlay is present.
    pub(crate) fn handle_backtrack_esc_key(&mut self, tui: &mut tui::Tui) {
        if !self.chat_widget.composer_is_empty() {
            return;
        }

        if !self.backtrack.primed {
            self.prime_backtrack();
        } else if self.overlay.is_none() {
            self.open_backtrack_message_picker(tui);
        }
    }

    /// Stamps `turn_id` onto the latest optimistically rendered `UserHistoryCell` that has not yet
    /// been bound to a server turn ID. If `TurnStarted` arrived before `AppEvent::InsertHistoryCell`
    /// was processed, stashes `turn_id` so `insert_history_cell` stamps it immediately on arrival.
    pub(crate) fn bind_turn_id_to_latest_unbound_user_cell(&mut self, turn_id: &str) {
        let Some(pos) = user_positions_iter(&self.transcript_cells).last() else {
            self.backtrack.pending_turn_id_for_user_cell = Some(turn_id.to_string());
            return;
        };
        let Some(existing) = self.transcript_cells[pos]
            .as_any()
            .downcast_ref::<UserHistoryCell>()
        else {
            self.backtrack.pending_turn_id_for_user_cell = Some(turn_id.to_string());
            return;
        };
        if existing.turn_id.is_some() {
            if existing.turn_id.as_deref() != Some(turn_id) {
                self.backtrack.pending_turn_id_for_user_cell = Some(turn_id.to_string());
            }
            return;
        }
        self.backtrack.pending_turn_id_for_user_cell = None;
        let updated = Arc::new(UserHistoryCell {
            message: existing.message.clone(),
            text_elements: existing.text_elements.clone(),
            local_image_paths: existing.local_image_paths.clone(),
            remote_image_urls: existing.remote_image_urls.clone(),
            local_audio_paths: existing.local_audio_paths.clone(),
            remote_audio_urls: existing.remote_audio_urls.clone(),
            turn_id: Some(turn_id.to_string()),
        });
        self.transcript_cells[pos] = updated;
        self.sync_owned_screen_cells();
    }

    /// Binds a `UserMessage` item's rewind checkpoint ID: the first prompt in a turn uses
    /// `turn_id`; subsequent mid-turn steered prompts use their own `item_id`.
    pub(crate) fn bind_user_message_checkpoint_id(&mut self, turn_id: &str, item_id: &str) {
        let is_steered = self.backtrack.last_user_message_turn_id.as_deref() == Some(turn_id);
        self.backtrack.last_user_message_turn_id = Some(turn_id.to_string());
        let checkpoint_id = if is_steered { item_id } else { turn_id };
        self.bind_turn_id_to_latest_unbound_user_cell(checkpoint_id);
    }

    /// Applies an externally initiated `thread/rewound` notification to the currently displayed
    /// transcript so multi-client / subagent sessions stay synchronized with Core.
    pub(crate) fn apply_external_thread_rewound(&mut self, before_turn_id: &str) {
        self.chat_widget.clear_reverted_turn();
        if let Some(cut_idx) = user_position_by_turn_id(&self.transcript_cells, before_turn_id) {
            self.transcript_cells.truncate(cut_idx);
            if !has_compaction_boundary(&self.transcript_cells)
                && !self
                    .transcript_cells
                    .iter()
                    .any(|cell| cell.as_any().is::<UserHistoryCell>())
            {
                self.chat_widget.clear_initial_thread_model();
            }
            self.sync_owned_screen_cells();
            if let Some(Overlay::Transcript(overlay)) = &mut self.overlay {
                overlay.replace_cells(self.transcript_cells.clone());
            }
            self.deferred_history_lines.clear();
            self.backtrack_render_pending = true;
        }
        self.chat_widget.clear_pending_token_activity_refreshes();
        self.chat_widget.clear_pending_rate_limit_reset_hint();
        self.reset_backtrack_state();
    }

    pub(crate) fn handle_backtrack_rollback_succeeded(
        &mut self,
        nth_user_message: usize,
        before_turn_id: Option<&str>,
    ) {
        self.chat_widget.clear_reverted_turn();
        let pending = self.backtrack.pending_rollback.take();
        let nth_user_message = pending
            .as_ref()
            .map(|pending| pending.selection.nth_user_message)
            .unwrap_or(nth_user_message);
        let cut_idx = before_turn_id
            .and_then(|turn_id| user_position_by_turn_id(&self.transcript_cells, turn_id))
            .or_else(|| nth_user_position(&self.transcript_cells, nth_user_message));
        let Some(cut_idx) = cut_idx else {
            self.reset_backtrack_state();
            return;
        };
        self.transcript_cells.truncate(cut_idx);
        if !has_compaction_boundary(&self.transcript_cells)
            && !self
                .transcript_cells
                .iter()
                .any(|cell| cell.as_any().is::<UserHistoryCell>())
        {
            self.chat_widget.clear_initial_thread_model();
        }
        self.sync_owned_screen_cells();
        self.chat_widget.clear_pending_token_activity_refreshes();
        self.chat_widget.clear_pending_rate_limit_reset_hint();
        if let Some(Overlay::Transcript(overlay)) = &mut self.overlay {
            overlay.replace_cells(self.transcript_cells.clone());
        }
        self.deferred_history_lines.clear();
        self.reset_backtrack_state();
        self.backtrack_render_pending = true;
    }

    pub(crate) fn handle_backtrack_rollback_failed(&mut self) {
        self.backtrack.pending_rollback = None;
    }

    pub(crate) fn restore_backtrack_prompt_after_rollback_error(
        &mut self,
        prompt: UserMessage,
        err: impl std::fmt::Display,
    ) {
        self.chat_widget.restore_user_message_to_composer(prompt);
        self.chat_widget.add_error_message(format!(
            "Failed to rewind before the selected prompt: {err}"
        ));
    }

    /// Open transcript overlay (enters alternate screen and shows full transcript).
    pub(crate) fn open_transcript_overlay(&mut self, tui: &mut tui::Tui) {
        let _ = tui.enter_alt_screen();
        self.overlay = Some(Overlay::new_transcript(
            self.transcript_cells.clone(),
            self.keymap.pager.clone(),
        ));
        if self.scrollback_has_older_history
            && let Some(Overlay::Transcript(overlay)) = self.overlay.as_mut()
        {
            overlay.set_history_state(TranscriptHistoryState::Partial);
        }
        tui.frame_requester().schedule_frame();
    }

    /// Close transcript overlay and restore normal UI.
    pub(crate) fn close_transcript_overlay(&mut self, tui: &mut tui::Tui) {
        let _ = tui.leave_alt_screen();
        let was_backtrack = self.backtrack.overlay_preview_active;
        if !self.deferred_history_lines.is_empty() {
            let lines = std::mem::take(&mut self.deferred_history_lines);
            tui.insert_history_hyperlink_lines_with_wrap_policy(
                lines,
                self.history_line_wrap_policy(),
            );
        }
        self.overlay = None;
        if self.pending_thread_usage_history_refresh
            && let Err(err) = self.refresh_thread_usage_history_tail(tui)
        {
            tracing::warn!(error = %err, "failed to refresh thread usage after closing overlay");
        }
        self.backtrack.overlay_preview_active = false;
        tui.frame_requester().schedule_frame();
        if was_backtrack {
            self.reset_backtrack_state();
        }
    }

    /// Initialize backtrack state and show composer hint.
    fn prime_backtrack(&mut self) {
        self.backtrack.primed = true;
        self.backtrack.nth_user_message = usize::MAX;
        self.backtrack.base_id = self.chat_widget.thread_id();
        if has_backtrack_target(&self.transcript_cells) {
            self.chat_widget.show_esc_backtrack_hint();
        }
    }

    /// Schedules opening the rewind prompt picker (preloading file diff summaries asynchronously).
    pub(crate) fn open_backtrack_message_picker(&mut self, tui: &mut tui::Tui) {
        if self.chat_widget.blocks_direct_input() {
            self.reset_backtrack_state();
            self.chat_widget.add_error_message(
                "This subagent is managed by its parent thread and cannot be rewound directly."
                    .to_string(),
            );
            tui.frame_requester().schedule_frame();
            return;
        }
        if self.scrollback_has_older_history {
            if !self.backtrack.loading_older_history
                && let Some(thread_id) = self.chat_widget.thread_id()
            {
                self.backtrack.loading_older_history = true;
                self.app_event_tx
                    .send(AppEvent::RequestOlderScrollbackHistory { thread_id });
            }
            return;
        }
        if !has_backtrack_target(&self.transcript_cells) {
            self.reset_backtrack_state();
            self.chat_widget
                .add_info_message(NO_PREVIOUS_MESSAGE_TO_EDIT.to_string(), /*hint*/ None);
            tui.frame_requester().schedule_frame();
            return;
        }
        self.app_event_tx.send(AppEvent::OpenRewindPicker);
    }

    /// Collects all selectable prompt checkpoints (deduplicated by `turn_id`) for preview lookup.
    pub(crate) fn collect_rewind_prompt_selections(&self) -> Vec<(usize, BacktrackSelection)> {
        let Some(base_id) = self
            .backtrack
            .base_id
            .or_else(|| self.chat_widget.thread_id())
        else {
            return Vec::new();
        };
        let mut seen_turn_ids = HashSet::new();
        let mut selections = Vec::new();
        for (nth_user_message, position) in user_positions_iter(&self.transcript_cells).enumerate()
        {
            let Some(cell) = self.transcript_cells[position]
                .as_any()
                .downcast_ref::<UserHistoryCell>()
            else {
                continue;
            };
            if let Some(turn_id) = &cell.turn_id
                && !seen_turn_ids.insert(turn_id.clone())
            {
                // Steered prompts share their turn's checkpoint boundary; list each turn once.
                continue;
            }
            selections.push((
                position,
                BacktrackSelection {
                    thread_id: base_id,
                    nth_user_message,
                    turn_id: cell.turn_id.clone(),
                    prompt: user_message_from_history_cell(cell),
                },
            ));
        }
        selections
    }

    /// Opens the Claude Code-aligned prompt picker in the bottom pane using preloaded checkpoint
    /// diff summaries from `thread/rewind/preview`.
    pub(crate) fn show_backtrack_message_picker(
        &mut self,
        tui: &mut tui::Tui,
        checkpoint_summaries: &HashMap<String, ThreadRewindCheckpointSummary>,
    ) {
        if self.chat_widget.side_conversation_active() {
            self.reset_backtrack_state();
            self.chat_widget
                .add_error_message(SIDE_EDIT_PREVIOUS_UNAVAILABLE_MESSAGE.to_string());
            tui.frame_requester().schedule_frame();
            return;
        }
        if !has_backtrack_target(&self.transcript_cells) {
            self.reset_backtrack_state();
            self.chat_widget
                .add_info_message(NO_PREVIOUS_MESSAGE_TO_EDIT.to_string(), /*hint*/ None);
            tui.frame_requester().schedule_frame();
            return;
        }
        if self.backtrack.base_id.is_none() {
            self.backtrack.base_id = self.chat_widget.thread_id();
        }
        self.chat_widget.clear_esc_backtrack_hint();

        let selections = self.collect_rewind_prompt_selections();
        let mut items = selections
            .into_iter()
            .filter_map(|(_, selection)| {
                let before_turn_id = selection.turn_id.clone()?;
                let code_summary = checkpoint_summaries
                    .get(&before_turn_id)
                    .map(format_checkpoint_summary)
                    .unwrap_or_else(|| "⚠ No code restore".dim().into());
                let prompt = selection
                    .prompt
                    .text
                    .lines()
                    .next()
                    .unwrap_or("(no prompt)")
                    .to_string();
                Some(RewindPromptItem {
                    prompt,
                    code_summary: Some(code_summary),
                    is_current: false,
                    action: Box::new(move |tx| {
                        tx.send(AppEvent::SelectRewindPrompt {
                            thread_id: selection.thread_id,
                            nth_user_message: selection.nth_user_message,
                            before_turn_id: before_turn_id.clone(),
                            prompt: selection.prompt.clone(),
                        });
                    }),
                })
            })
            .collect::<Vec<_>>();

        if items.is_empty() {
            self.reset_backtrack_state();
            self.chat_widget
                .add_info_message(NO_PREVIOUS_MESSAGE_TO_EDIT.to_string(), /*hint*/ None);
            tui.frame_requester().schedule_frame();
            return;
        }

        items.push(RewindPromptItem {
            prompt: String::new(),
            code_summary: None,
            is_current: true,
            action: Box::new(|tx| tx.send(AppEvent::CancelBacktrackRestore)),
        });
        self.chat_widget
            .show_rewind_view(RewindViewParams::Prompts {
                view_id: BACKTRACK_MESSAGE_VIEW_ID,
                items,
                on_cancel: Box::new(|tx| tx.send(AppEvent::CancelBacktrackRestore)),
            });
        tui.frame_requester().schedule_frame();
    }

    pub(crate) fn show_backtrack_restore_picker(
        &mut self,
        selection: BacktrackSelection,
        before_turn_id: String,
        can_restore_code: bool,
        diff_stats: Option<&ThreadRewindDiffStats>,
    ) {
        let conversation_removed = "The selected message and everything after it will be removed.";
        let code_restored_line = format_restore_code_confirmation(diff_stats);

        let mut options = Vec::new();
        if can_restore_code {
            options.push(RewindRestoreOption {
                label: "Restore code and conversation".to_string(),
                details: vec![conversation_removed.into(), code_restored_line.clone()],
                input_placeholder: None,
                input_value: String::new(),
                action: backtrack_restore_action(
                    &selection,
                    &before_turn_id,
                    BacktrackRestoreMode::CodeAndConversation,
                ),
            });
        }
        options.push(RewindRestoreOption {
            label: "Restore conversation".to_string(),
            details: vec![
                conversation_removed.into(),
                "The code will be unchanged.".into(),
            ],
            input_placeholder: None,
            input_value: String::new(),
            action: backtrack_restore_action(
                &selection,
                &before_turn_id,
                BacktrackRestoreMode::Conversation,
            ),
        });
        if can_restore_code {
            options.push(RewindRestoreOption {
                label: "Restore code".to_string(),
                details: vec![
                    "The conversation will be unchanged.".into(),
                    code_restored_line,
                ],
                input_placeholder: None,
                input_value: String::new(),
                action: backtrack_restore_action(
                    &selection,
                    &before_turn_id,
                    BacktrackRestoreMode::Code,
                ),
            });
        }
        options.push(RewindRestoreOption {
            label: "Summarize from here".to_string(),
            details: vec![
                "Messages from this point onward will be summarized.".into(),
                "The code will be unchanged.".into(),
            ],
            input_placeholder: Some("add context (optional)"),
            input_value: String::new(),
            action: backtrack_restore_action(
                &selection,
                &before_turn_id,
                BacktrackRestoreMode::SummarizeFromHere,
            ),
        });
        options.push(RewindRestoreOption {
            label: "Never mind".to_string(),
            details: vec!["The code and conversation will be unchanged.".into()],
            input_placeholder: None,
            input_value: String::new(),
            action: Box::new(|tx, _| tx.send(AppEvent::CancelBacktrackRestore)),
        });

        let footer_note = if can_restore_code {
            "Rewinding does not affect files edited manually or via shell."
        } else {
            "No tracked file changes to restore for this point."
        };
        self.chat_widget
            .show_rewind_view(RewindViewParams::Restore {
                view_id: BACKTRACK_RESTORE_VIEW_ID,
                prompt: selection.prompt.text,
                options,
                warning: footer_note.into(),
                on_cancel: Box::new(|tx| tx.send(AppEvent::BacktrackRestoreBack)),
            });
    }

    /// Apply a computed backtrack selection to the overlay and internal counter.
    pub(crate) fn apply_backtrack_selection_internal(&mut self, nth_user_message: usize) {
        if let Some(cell_idx) = nth_user_position(&self.transcript_cells, nth_user_message) {
            self.backtrack.nth_user_message = nth_user_message;
            if let Some(Overlay::Transcript(t)) = &mut self.overlay {
                t.set_highlight_cell(Some(cell_idx));
            }
        } else {
            self.backtrack.nth_user_message = usize::MAX;
            if let Some(Overlay::Transcript(t)) = &mut self.overlay {
                t.set_highlight_cell(/*cell*/ None);
            }
        }
    }

    fn overlay_forward_event(&mut self, tui: &mut tui::Tui, event: TuiEvent) -> Result<()> {
        if matches!(
            &event,
            TuiEvent::Draw | TuiEvent::Resume | TuiEvent::Resize(_) | TuiEvent::FocusGained
        ) && let Some(Overlay::Transcript(t)) = &mut self.overlay
        {
            let active_key = self.chat_widget.active_cell_render_key();
            let chat_widget = &self.chat_widget;
            tui.draw(u16::MAX, |frame| {
                let width = frame.area().width.max(1);
                t.sync_live_tail(width, active_key, |w| {
                    chat_widget.active_cell_transcript_hyperlink_lines(w)
                });
                t.render(frame.area(), frame.buffer);
            })?;
            let close_overlay = t.is_done();
            if !close_overlay
                && active_key.is_some_and(|key| key.animation_tick.is_some())
                && t.is_scrolled_to_bottom()
            {
                tui.frame_requester()
                    .schedule_frame_in(std::time::Duration::from_millis(50));
            }
            if close_overlay {
                self.close_transcript_overlay(tui);
                tui.frame_requester().schedule_frame();
            }
            return Ok(());
        }

        if let Some(overlay) = &mut self.overlay {
            overlay.handle_event(tui, event)?;
            if overlay.is_done() {
                self.close_transcript_overlay(tui);
                tui.frame_requester().schedule_frame();
            }
        }
        Ok(())
    }

    #[cfg(test)]
    #[cfg_attr(test, allow(dead_code))]
    pub(crate) fn confirm_backtrack_from_main(&mut self) -> Option<BacktrackSelection> {
        let selection = self.backtrack_selection(self.backtrack.nth_user_message);
        self.reset_backtrack_state();
        selection
    }

    /// Clear all backtrack-related state and composer hints.
    pub(crate) fn reset_backtrack_state(&mut self) {
        self.backtrack.primed = false;
        self.backtrack.base_id = None;
        self.backtrack.nth_user_message = usize::MAX;
        self.backtrack.loading_older_history = false;
        self.backtrack.pending_turn_id_for_user_cell = None;
        self.chat_widget.clear_esc_backtrack_hint();
    }

    #[cfg(test)]
    #[cfg_attr(test, allow(dead_code))]
    fn backtrack_selection(&self, nth_user_message: usize) -> Option<BacktrackSelection> {
        let base_id = self.backtrack.base_id?;
        if self.chat_widget.thread_id() != Some(base_id) {
            return None;
        }
        let selected = nth_user_position(&self.transcript_cells, nth_user_message)
            .and_then(|idx| self.transcript_cells.get(idx))
            .and_then(|cell| cell.as_any().downcast_ref::<UserHistoryCell>())?;
        Some(BacktrackSelection {
            thread_id: base_id,
            nth_user_message,
            turn_id: selected.turn_id.clone(),
            prompt: user_message_from_history_cell(selected),
        })
    }
}

fn format_checkpoint_summary(summary: &ThreadRewindCheckpointSummary) -> Line<'static> {
    if !summary.can_restore {
        return "⚠ No code restore".dim().into();
    }
    let count = summary.files_changed.len();
    if count == 0 {
        return "No code changes".dim().into();
    }
    let label = if count == 1 {
        let name = basename(summary.files_changed[0].as_str());
        format!("{name} ")
    } else {
        format!("{count} files changed ")
    };
    Line::from(vec![
        Span::from(label).dim(),
        format!("+{}", summary.insertions).green(),
        " ".into(),
        format!("-{}", summary.deletions).red(),
    ])
}

fn format_restore_code_confirmation(diff_stats: Option<&ThreadRewindDiffStats>) -> Line<'static> {
    let Some(stats) = diff_stats else {
        return "The code has not changed (nothing will be restored).".into();
    };
    if stats.files.is_empty() {
        return "The code has not changed (nothing will be restored).".into();
    }
    let file_label = match stats.files.as_slice() {
        [only] => basename(only.path.as_str()).to_string(),
        [first, second] => format!(
            "{} and {}",
            basename(first.path.as_str()),
            basename(second.path.as_str())
        ),
        [first, rest @ ..] => format!(
            "{} and {} other files",
            basename(first.path.as_str()),
            rest.len()
        ),
        [] => String::new(),
    };
    Line::from(vec![
        "The code will be restored ".into(),
        format!("+{}", stats.insertions).green(),
        " ".into(),
        format!("-{}", stats.deletions).red(),
        format!(" in {file_label}.").into(),
    ])
}

fn basename(raw: &str) -> &str {
    Path::new(raw)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(raw)
}

fn user_message_from_history_cell(cell: &UserHistoryCell) -> UserMessage {
    UserMessage {
        text: cell.message.clone(),
        local_images: cell
            .local_image_paths
            .iter()
            .enumerate()
            .map(|(index, path)| LocalImageAttachment {
                placeholder: local_image_label_text(index + 1),
                path: path.clone(),
            })
            .collect(),
        local_audio: cell
            .local_audio_paths
            .iter()
            .enumerate()
            .map(|(index, path)| LocalAudioAttachment {
                placeholder: local_audio_label_text(index + 1),
                path: path.clone(),
            })
            .collect(),
        remote_image_urls: cell.remote_image_urls.clone(),
        text_elements: cell.text_elements.clone(),
        mention_bindings: Vec::new(),
    }
}

fn backtrack_restore_action(
    selection: &BacktrackSelection,
    before_turn_id: &str,
    mode: BacktrackRestoreMode,
) -> crate::bottom_pane::RewindRestoreAction {
    let thread_id = selection.thread_id;
    let nth_user_message = selection.nth_user_message;
    let prompt = selection.prompt.clone();
    let before_turn_id = before_turn_id.to_string();
    Box::new(move |tx, feedback| {
        tx.send(AppEvent::ApplyBacktrackRestore {
            thread_id,
            nth_user_message,
            before_turn_id: before_turn_id.clone(),
            prompt: prompt.clone(),
            mode,
            feedback,
        });
    })
}

pub(crate) fn user_count(cells: &[Arc<dyn crate::history_cell::HistoryCell>]) -> usize {
    user_positions_iter(cells).count()
}

fn has_backtrack_target(cells: &[Arc<dyn crate::history_cell::HistoryCell>]) -> bool {
    user_count(cells) > 0
}

pub(crate) fn nth_user_position(
    cells: &[Arc<dyn crate::history_cell::HistoryCell>],
    nth: usize,
) -> Option<usize> {
    user_positions_iter(cells)
        .enumerate()
        .find_map(|(i, idx)| (i == nth).then_some(idx))
}

fn user_position_by_turn_id(
    cells: &[Arc<dyn crate::history_cell::HistoryCell>],
    turn_id: &str,
) -> Option<usize> {
    user_positions_iter(cells).find(|&idx| {
        cells[idx]
            .as_any()
            .downcast_ref::<UserHistoryCell>()
            .and_then(|cell| cell.turn_id.as_deref())
            == Some(turn_id)
    })
}

fn has_compaction_boundary(cells: &[Arc<dyn crate::history_cell::HistoryCell>]) -> bool {
    let session_start_type = TypeId::of::<SessionInfoCell>();
    let compaction_boundary_type = TypeId::of::<CompactionBoundaryCell>();
    let type_of = |cell: &Arc<dyn crate::history_cell::HistoryCell>| cell.as_any().type_id();

    let session_start = cells
        .iter()
        .rposition(|cell| type_of(cell) == session_start_type)
        .map_or(0, |idx| idx + 1);

    cells[session_start..]
        .iter()
        .any(|cell| type_of(cell) == compaction_boundary_type)
}

fn user_positions_iter(
    cells: &[Arc<dyn crate::history_cell::HistoryCell>],
) -> impl Iterator<Item = usize> + '_ {
    let session_start_type = TypeId::of::<SessionInfoCell>();
    let user_type = TypeId::of::<UserHistoryCell>();
    let type_of = |cell: &Arc<dyn crate::history_cell::HistoryCell>| cell.as_any().type_id();

    let start = cells
        .iter()
        .rposition(|cell| type_of(cell) == session_start_type)
        .map_or(0, |idx| idx + 1);

    cells
        .iter()
        .enumerate()
        .skip(start)
        .filter_map(move |(idx, cell)| (type_of(cell) == user_type).then_some(idx))
}

/// Returns whether a turn is the reconstructed inline-review child with duplicated prompt inputs.
pub(crate) fn is_hidden_nested_review_turn(previous: &Turn, turn: &Turn) -> bool {
    if previous.status != TurnStatus::Completed
        || turn.status != TurnStatus::Interrupted
        || turn.completed_at.is_some()
        || !previous
            .items
            .iter()
            .any(|item| matches!(item, ThreadItem::EnteredReviewMode { .. }))
        || !previous
            .items
            .iter()
            .any(|item| matches!(item, ThreadItem::ExitedReviewMode { .. }))
    {
        return false;
    }

    let mut user_messages = turn.items.iter().filter_map(|item| match item {
        ThreadItem::UserMessage { content, .. } => Some(content),
        _ => None,
    });
    matches!(
        (
            user_messages.next(),
            user_messages.next(),
            user_messages.next(),
        ),
        (Some(first), Some(second), None) if first == second
    )
}

#[cfg(test)]
#[cfg_attr(test, allow(dead_code))]
fn agent_group_count(cells: &[Arc<dyn crate::history_cell::HistoryCell>]) -> usize {
    agent_group_positions_iter(cells).count()
}

#[cfg(test)]
#[cfg_attr(test, allow(dead_code))]
fn agent_group_positions_iter(
    cells: &[Arc<dyn crate::history_cell::HistoryCell>],
) -> impl Iterator<Item = usize> + '_ {
    let session_start_type = TypeId::of::<SessionInfoCell>();
    let type_of = |cell: &Arc<dyn crate::history_cell::HistoryCell>| cell.as_any().type_id();

    let start = cells
        .iter()
        .rposition(|cell| type_of(cell) == session_start_type)
        .map_or(0, |idx| idx + 1);

    cells
        .iter()
        .enumerate()
        .skip(start)
        .filter_map(move |(idx, cell)| {
            let is_agent = cell.as_any().downcast_ref::<AgentMessageCell>().is_some();
            let is_copy_source_group = is_agent && !cell.is_stream_continuation();
            is_copy_source_group.then_some(idx)
        })
}
