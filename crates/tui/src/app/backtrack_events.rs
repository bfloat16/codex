use std::collections::HashMap;

use super::App;
use super::ThreadBufferedEvent;
use crate::app_backtrack::BacktrackSelection;
use crate::app_backtrack::PendingBacktrackRollback;
use crate::app_event::AppEvent;
use crate::app_event::BacktrackRestoreMode;
use crate::app_server_session::AppServerSession;
use crate::chatwidget::UserMessage;
use crate::tui;
use codex_app_server_protocol::ThreadRewindMode;
use codex_protocol::ThreadId;
use color_eyre::eyre::Result;

pub(super) struct BacktrackRestoreRequest {
    pub(super) thread_id: ThreadId,
    pub(super) nth_user_message: usize,
    pub(super) before_turn_id: String,
    pub(super) prompt: UserMessage,
    pub(super) mode: BacktrackRestoreMode,
    pub(super) feedback: Option<String>,
}

impl App {
    pub(super) fn discard_reverted_thread_events(&mut self, thread_id: ThreadId) {
        let Some(channel) = self.thread_event_channels.get_mut(&thread_id) else {
            return;
        };
        channel.pending_revert_notifications = channel
            .pending_revert_notifications
            .saturating_add(/*rhs*/ 1);
        let (sender, receiver) = tokio::sync::mpsc::channel(super::THREAD_EVENT_CHANNEL_CAPACITY);
        channel.sender = sender;
        let previous = if self.active_thread_id == Some(thread_id) {
            self.active_thread_rx.replace(receiver)
        } else {
            channel.receiver.replace(receiver)
        };
        if let Some(mut previous) = previous {
            while let Ok(event) = previous.try_recv() {
                match event {
                    ThreadBufferedEvent::HistoryEntryResponse(_)
                    | ThreadBufferedEvent::FeedbackSubmission(_) => {
                        let _ = channel.sender.try_send(event);
                    }
                    ThreadBufferedEvent::Notification(_) | ThreadBufferedEvent::Request(_) => {}
                }
            }
        }
    }

    pub(super) async fn handle_open_rewind_picker(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
    ) -> Result<()> {
        if self.chat_widget.blocks_direct_input() {
            self.reset_backtrack_state();
            self.chat_widget.add_error_message(
                "This subagent is managed by its parent thread and cannot be rewound directly."
                    .to_string(),
            );
            tui.frame_requester().schedule_frame();
            return Ok(());
        }
        if self.scrollback_has_older_history {
            if !self.backtrack.loading_older_history
                && let Some(thread_id) = self.chat_widget.thread_id()
            {
                self.backtrack.loading_older_history = true;
                self.app_event_tx
                    .send(AppEvent::RequestOlderScrollbackHistory { thread_id });
            }
            return Ok(());
        }

        let Some(thread_id) = self.chat_widget.thread_id() else {
            return Ok(());
        };
        self.backtrack.base_id = Some(thread_id);

        let turn_ids = self
            .collect_rewind_prompt_selections()
            .into_iter()
            .filter_map(|(_, selection)| selection.turn_id)
            .collect::<Vec<_>>();

        let summaries = if turn_ids.is_empty() {
            HashMap::new()
        } else {
            match app_server
                .thread_rewind_preview(thread_id, /*before_turn_id*/ None, Some(turn_ids))
                .await
            {
                Ok(preview) => preview
                    .checkpoints
                    .into_iter()
                    .map(|summary| (summary.checkpoint_id.clone(), summary))
                    .collect(),
                Err(err) => {
                    tracing::warn!("failed to load rewind checkpoint summaries: {err}");
                    HashMap::new()
                }
            }
        };

        self.show_backtrack_message_picker(tui, &summaries);
        Ok(())
    }

    pub(super) async fn handle_select_rewind_prompt(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        selection: BacktrackSelection,
        before_turn_id: String,
    ) -> Result<()> {
        let thread_id = selection.thread_id;
        if self.chat_widget.thread_id() != Some(thread_id) {
            return Ok(());
        }
        // Prevent double-Enter while preview RPC is in flight from stacking duplicate Restore views.
        self.chat_widget.dismiss_backtrack_restore_view();
        self.backtrack.pending_rollback = Some(PendingBacktrackRollback {
            selection: selection.clone(),
        });

        let (can_restore_code, diff_stats) = match app_server
            .thread_rewind_preview(
                thread_id,
                Some(before_turn_id.clone()),
                /*checkpoint_ids*/ None,
            )
            .await
        {
            Ok(preview) => (preview.can_restore_code, preview.diff_stats),
            Err(err) => {
                tracing::warn!("failed to preview rewind diff stats: {err}");
                (false, None)
            }
        };

        self.show_backtrack_restore_picker(
            selection,
            before_turn_id,
            can_restore_code,
            diff_stats.as_ref(),
        );
        tui.frame_requester().schedule_frame();
        Ok(())
    }

    pub(super) async fn handle_apply_backtrack_restore(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        request: BacktrackRestoreRequest,
    ) -> Result<()> {
        let BacktrackRestoreRequest {
            thread_id,
            nth_user_message,
            before_turn_id,
            prompt,
            mode,
            feedback,
        } = request;
        if self
            .backtrack
            .pending_rollback
            .as_ref()
            .is_none_or(|pending| {
                pending.selection.thread_id != thread_id
                    || pending.selection.nth_user_message != nth_user_message
            })
        {
            return Ok(());
        }
        if self.chat_widget.thread_id() != Some(thread_id) {
            self.handle_backtrack_rollback_failed();
            return Ok(());
        }

        let api_mode = match mode {
            BacktrackRestoreMode::CodeAndConversation => ThreadRewindMode::CodeAndConversation,
            BacktrackRestoreMode::Conversation => ThreadRewindMode::Conversation,
            BacktrackRestoreMode::Code => ThreadRewindMode::Code,
            BacktrackRestoreMode::SummarizeFromHere => ThreadRewindMode::SummarizeFromHere,
        };

        match app_server
            .thread_rewind(thread_id, before_turn_id.clone(), api_mode, feedback)
            .await
        {
            Ok(response) => {
                if response.conversation_rewound {
                    if let Some(channel) = self.thread_event_channels.get(&thread_id) {
                        let mut store = channel.store.lock().await;
                        store.truncate_before_turn(&before_turn_id);
                    }
                    app_server.clear_thread_history_pagination(thread_id);
                    self.agent_navigation.mark_stopped(thread_id);
                    self.discard_reverted_thread_events(thread_id);
                    if matches!(
                        mode,
                        BacktrackRestoreMode::CodeAndConversation
                            | BacktrackRestoreMode::Conversation
                    ) {
                        self.chat_widget.restore_user_message_to_composer(prompt);
                    }
                    self.handle_backtrack_rollback_succeeded(
                        nth_user_message,
                        Some(&before_turn_id),
                    );
                } else {
                    self.handle_backtrack_rollback_failed();
                    self.reset_backtrack_state();
                }

                if !response.restored_files.is_empty() {
                    let restored = response.restored_files.len();
                    let total_ins: u64 = response
                        .restored_files
                        .iter()
                        .map(|file| file.insertions)
                        .sum();
                    let total_del: u64 = response
                        .restored_files
                        .iter()
                        .map(|file| file.deletions)
                        .sum();
                    self.chat_widget.add_info_message(
                        format!(
                            "Restored {restored} tracked {} (+{total_ins} -{total_del}).",
                            if restored == 1 { "file" } else { "files" }
                        ),
                        /*hint*/ None,
                    );
                }

                if !response.failed_files.is_empty() {
                    let details = response
                        .failed_files
                        .iter()
                        .take(5)
                        .map(|failure| format!("{} ({})", failure.path.as_str(), failure.detail))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let suffix = if response.failed_files.len() > 5 {
                        format!(" (+{} more)", response.failed_files.len() - 5)
                    } else {
                        String::new()
                    };
                    self.chat_widget.add_error_message(format!(
                        "Failed to restore {} tracked {}: {details}{suffix}",
                        response.failed_files.len(),
                        if response.failed_files.len() == 1 {
                            "file"
                        } else {
                            "files"
                        }
                    ));
                }

                if mode == BacktrackRestoreMode::SummarizeFromHere {
                    let summary_hint = response
                        .summary
                        .as_deref()
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                        .map(str::to_string);
                    self.chat_widget.add_info_message(
                        "Context compacted (summarized from selected message)".to_string(),
                        summary_hint,
                    );
                }
            }
            Err(err) => {
                self.handle_backtrack_rollback_failed();
                self.reset_backtrack_state();
                if matches!(
                    mode,
                    BacktrackRestoreMode::CodeAndConversation | BacktrackRestoreMode::Conversation
                ) {
                    self.restore_backtrack_prompt_after_rollback_error(prompt, format!("{err:#}"));
                } else if mode == BacktrackRestoreMode::SummarizeFromHere {
                    self.chat_widget.add_error_message(format!(
                        "Failed to summarize conversation from the selected message: {err:#}"
                    ));
                } else {
                    self.chat_widget
                        .add_error_message(format!("Failed to restore tracked files: {err:#}"));
                }
            }
        }

        tui.frame_requester().schedule_frame();
        Ok(())
    }
}
