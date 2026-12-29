//! Live, atomic conversation & file-history rewind aligned with Claude Code.
//!
//! Unlike the legacy shutdown-and-reload `thread/revert` flow, [`Session::rewind`] operates
//! directly on the live [`Session`] without tearing down MCP servers or restarting the thread:
//! 1. Cancels any active turn cleanly (`onPreRestore`).
//! 2. Validates the target `before_turn_id` checkpoint BEFORE touching any file on disk.
//! 3. Restores tracked files via [`codex_file_checkpoint::FileCheckpointStore`] (idempotently,
//!    never destroying snapshots).
//! 4. Restores the exact in-memory [`crate::context_manager::ContextCheckpoint`], clears all
//!    transient queues/caches, and appends a durable `EventMsg::ThreadRewound` marker.

use std::sync::Arc;

use codex_file_checkpoint::CheckpointDiffSummary;
use codex_file_checkpoint::FileDiffEntry;
use codex_file_checkpoint::FileDiffStats;
use codex_file_checkpoint::FileRewindFailure;
use codex_file_checkpoint::FileSystemsByEnvironment;
use codex_history::RolloutItem;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::protocol::CodexErrorInfo;
use codex_protocol::protocol::ErrorEvent;
use codex_protocol::protocol::Event;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ThreadRewoundEvent;
use codex_protocol::protocol::ThreadRolledBackEvent;
use codex_protocol::protocol::WarningEvent;
use tracing::warn;

use crate::context::NodeReplReviewEvidence;
use crate::session::session::Session;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThreadRewindMode {
    CodeAndConversation,
    Conversation,
    Code,
    SummarizeFromHere,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThreadRewindRequest {
    pub before_turn_id: String,
    pub mode: ThreadRewindMode,
    pub feedback: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ThreadRewindPreview {
    pub can_restore_code: bool,
    pub diff_stats: Option<FileDiffStats>,
    pub checkpoints: Vec<CheckpointDiffSummary>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThreadRewindOutcome {
    pub before_turn_id: String,
    pub mode: ThreadRewindMode,
    pub restored_files: Vec<FileDiffEntry>,
    pub failed_files: Vec<FileRewindFailure>,
    pub conversation_rewound: bool,
    pub summary: Option<String>,
}

impl Session {
    /// Captures the exact pre-turn [`crate::context_manager::ContextCheckpoint`] at `TurnStarted`.
    pub(crate) async fn capture_turn_checkpoint(&self, turn_id: &str, is_user_turn: bool) {
        let mut state = self.state.lock().await;
        let mode = state
            .session_configuration
            .step_settings
            .collaboration_mode
            .mode;
        state.capture_context_checkpoint(turn_id.to_string(), mode, is_user_turn);
    }

    pub(crate) async fn find_context_checkpoint(
        &self,
        turn_id: &str,
    ) -> Option<crate::context_manager::ContextCheckpoint> {
        let state = self.state.lock().await;
        state.find_context_checkpoint(turn_id)
    }

    /// Returns whether `before_turn_id` exists in the active post-compaction checkpoints.
    ///
    /// Pre-compaction checkpoints are intentionally dropped on compaction and on resume so
    /// sessions cannot rewind across the latest compaction boundary.
    pub(crate) async fn ensure_context_checkpoint(&self, before_turn_id: &str) -> bool {
        self.find_context_checkpoint(before_turn_id).await.is_some()
    }

    pub(crate) async fn install_partial_compaction(
        &self,
        before_turn_id: &str,
        new_history: Vec<codex_history::ResponseItemEnvelope>,
        reference_context_item: Option<codex_protocol::protocol::TurnContextItem>,
        world_state_baseline: Option<crate::context::world_state::WorldStateSnapshot>,
        compacted_item: &mut codex_history::CompactedItem,
    ) {
        let mut state = self.state.lock().await;
        // Restore the checkpoint FIRST so auto-compact window and `latest_token_usage_record`
        // advance cleanly from the kept prefix's exact state (matching cold resume).
        let _ = state.restore_context_checkpoint(before_turn_id);
        let (window_number, window_ids) = state.advance_auto_compact_window();
        compacted_item.window_number = Some(window_number);
        compacted_item.first_window_id = Some(window_ids.first_window_id.to_string());
        compacted_item.previous_window_id = window_ids.previous_window_id.map(|id| id.to_string());
        compacted_item.window_id = Some(window_ids.window_id.to_string());
        state.reasoning_effort_pin = crate::state::ReasoningEffortPin::UseFirstRequest;
        compacted_item.latest_token_usage_record = state.latest_token_usage_record.clone();

        state.replace_annotated_history(
            new_history,
            reference_context_item,
            crate::context_manager::HistoryReplacement::Compaction,
        );
        // Compaction establishes a hard rewind boundary; drop pre-compaction checkpoints.
        state.clear_context_checkpoints();
        if let Some(baseline) = world_state_baseline {
            state.history.set_world_state_baseline(baseline);
        }
        compacted_item.guardian_history = state.history.guardian_history_checkpoint();
        compacted_item.retained_context = Some(state.history.retained_context().clone());
        state.queue_pending_session_start_source(codex_hooks::SessionStartSource::Compact);
        drop(state);
        if let Some(store) = &self.services.file_checkpoints
            && let Err(err) = store.prune_all_snapshots().await
        {
            warn!(
                error = %err,
                "failed to prune pre-compaction file history snapshots after partial compaction"
            );
        }
    }

    /// Snapshots all tracked workspace files for `turn_id` before any tool in the turn runs.
    pub(crate) async fn make_file_history_snapshot(&self, turn_id: &str) {
        let Some(store) = &self.services.file_checkpoints else {
            return;
        };
        let file_systems = self.file_history_file_systems().await;
        if let Err(err) = store.make_snapshot(turn_id, &file_systems).await {
            warn!(turn_id, error = %err, "failed to create file history snapshot");
        }
    }

    pub(crate) async fn file_history_file_systems(&self) -> FileSystemsByEnvironment {
        self.services
            .turn_environments
            .snapshot()
            .await
            .turn_environments()
            .map(|environment| {
                (
                    environment.selection.environment_id.clone(),
                    environment.environment.get_filesystem(),
                )
            })
            .collect()
    }

    pub(crate) async fn preview_rewind(
        &self,
        before_turn_id: Option<&str>,
        checkpoint_ids: &[String],
    ) -> CodexResult<ThreadRewindPreview> {
        let Some(store) = &self.services.file_checkpoints else {
            return Ok(ThreadRewindPreview::default());
        };
        let file_systems = self.file_history_file_systems().await;
        let ids_to_summarize = if checkpoint_ids.is_empty() {
            self.state.lock().await.context_checkpoint_turn_ids()
        } else {
            checkpoint_ids.to_vec()
        };

        let checkpoints = store
            .checkpoint_summaries(&ids_to_summarize, &file_systems)
            .await
            .map_err(|err| {
                CodexErr::InvalidRequest(format!("failed to compute rewind summaries: {err}"))
            })?;

        let (can_restore_code, diff_stats) = match before_turn_id {
            Some(target_id) if store.can_restore(target_id) => {
                let stats = store
                    .diff_stats(target_id, &file_systems)
                    .await
                    .map_err(|err| {
                        CodexErr::InvalidRequest(format!(
                            "failed to compute rewind diff stats: {err}"
                        ))
                    })?;
                (stats.has_changes(), Some(stats))
            }
            Some(_) | None => (false, None),
        };

        Ok(ThreadRewindPreview {
            can_restore_code,
            diff_stats,
            checkpoints,
        })
    }

    /// Validates that `request` targets an existing checkpoint and/or file-history snapshot
    /// without mutating session state or aborting an active turn.
    pub(crate) async fn validate_rewind(&self, request: &ThreadRewindRequest) -> CodexResult<()> {
        let needs_conversation = matches!(
            request.mode,
            ThreadRewindMode::CodeAndConversation
                | ThreadRewindMode::Conversation
                | ThreadRewindMode::SummarizeFromHere
        );
        let needs_code = matches!(
            request.mode,
            ThreadRewindMode::CodeAndConversation | ThreadRewindMode::Code
        );
        if needs_conversation
            && !self
                .ensure_context_checkpoint(&request.before_turn_id)
                .await
        {
            let has_compaction = self.state.lock().await.auto_compact_window_number() > 0;
            let message = if has_compaction {
                format!(
                    "cannot rewind before the latest compaction boundary (turn `{}` is no longer rewindable)",
                    request.before_turn_id
                )
            } else {
                format!(
                    "rewind target turn `{}` was not found in thread context",
                    request.before_turn_id
                )
            };
            return Err(CodexErr::InvalidRequest(message));
        }
        if needs_code {
            let Some(store) = &self.services.file_checkpoints else {
                return Err(CodexErr::InvalidRequest(
                    "file history storage is unavailable for this thread".to_string(),
                ));
            };
            if !store.can_restore(&request.before_turn_id) {
                return Err(CodexErr::InvalidRequest(format!(
                    "no file history snapshot exists for turn `{}`",
                    request.before_turn_id
                )));
            }
        }
        Ok(())
    }

    /// Executes an atomic in-place rewind (code, conversation, both, or partial summarize) on
    /// this live session without shutting down the session or MCP servers.
    pub(crate) async fn rewind(
        self: &Arc<Self>,
        request: ThreadRewindRequest,
    ) -> CodexResult<ThreadRewindOutcome> {
        let ThreadRewindRequest {
            before_turn_id,
            mode,
            feedback,
        } = request;

        let needs_conversation = matches!(
            mode,
            ThreadRewindMode::CodeAndConversation
                | ThreadRewindMode::Conversation
                | ThreadRewindMode::SummarizeFromHere
        );
        let needs_code = matches!(
            mode,
            ThreadRewindMode::CodeAndConversation | ThreadRewindMode::Code
        );

        // 1. Validate targets BEFORE aborting any active turn or mutating files on disk.
        if needs_conversation && !self.ensure_context_checkpoint(&before_turn_id).await {
            return Err(CodexErr::InvalidRequest(format!(
                "rewind target turn `{before_turn_id}` was not found in thread context"
            )));
        }

        if needs_code {
            let Some(store) = &self.services.file_checkpoints else {
                return Err(CodexErr::InvalidRequest(
                    "file history storage is unavailable for this thread".to_string(),
                ));
            };
            if !store.can_restore(&before_turn_id) {
                return Err(CodexErr::InvalidRequest(format!(
                    "no file history snapshot exists for turn `{before_turn_id}`"
                )));
            }
        }

        // 2. Serialize against `start_task` and cancel any running turn cleanly WITHOUT
        //    auto-spawning pending background/mailbox turns (`onPreRestore`).
        let _access_permit =
            self.file_checkpoint_access.acquire().await.map_err(|_| {
                CodexErr::Fatal("file checkpoint access lock was closed".to_string())
            })?;
        self.abort_all_tasks_for_rewind().await;

        // Re-verify conversation target after aborting in case another rewind raced ahead.
        if needs_conversation && !self.ensure_context_checkpoint(&before_turn_id).await {
            return Err(CodexErr::InvalidRequest(format!(
                "rewind target turn `{before_turn_id}` was not found in thread context"
            )));
        }

        // 3. Handle "Summarize from here" partial compaction.
        if mode == ThreadRewindMode::SummarizeFromHere {
            let turn_context = self
                .new_turn_with_default_settings(
                    uuid::Uuid::now_v7().to_string(),
                    Default::default(),
                )
                .await;
            let summary = crate::compact_partial::run_partial_compact_from_turn(
                Arc::clone(self),
                turn_context,
                &before_turn_id,
                feedback.as_deref(),
            )
            .await?;
            self.clear_transient_runtime_state_after_rewind().await;
            return Ok(ThreadRewindOutcome {
                before_turn_id,
                mode,
                restored_files: Vec::new(),
                failed_files: Vec::new(),
                conversation_rewound: true,
                summary: Some(summary),
            });
        }

        // 4. Restore files (pure, idempotent filesystem side-effect; never deletes snapshots).
        let (restored_files, failed_files) = if needs_code {
            // Stop background terminals from discarded work before overwriting workspace files.
            self.services
                .unified_exec_manager
                .terminate_all_processes()
                .await;
            let file_systems = self.file_history_file_systems().await;
            let store =
                self.services.file_checkpoints.as_ref().ok_or_else(|| {
                    CodexErr::InvalidRequest("file history unavailable".to_string())
                })?;
            let outcome = store
                .rewind(&before_turn_id, &file_systems)
                .await
                .map_err(|err| {
                    CodexErr::InvalidRequest(format!("failed to restore files: {err}"))
                })?;
            (outcome.restored, outcome.failed)
        } else {
            (Vec::new(), Vec::new())
        };

        // 5. Atomically restore in-memory context checkpoint & persist append-only rewind marker.
        let conversation_rewound = if needs_conversation {
            self.apply_in_place_conversation_rewind(&before_turn_id)
                .await?;
            true
        } else {
            false
        };

        Ok(ThreadRewindOutcome {
            before_turn_id,
            mode,
            restored_files,
            failed_files,
            conversation_rewound,
            summary: None,
        })
    }

    /// Legacy `Op::ThreadRollback { num_turns }` adapter backed by exact [`ContextCheckpoint`]
    /// rewind when checkpoints are available.
    pub(crate) async fn rewind_last_n_turns(self: &Arc<Self>, sub_id: String, num_turns: u32) {
        if num_turns == 0 {
            self.send_event_raw(Event {
                id: sub_id,
                msg: EventMsg::Error(ErrorEvent {
                    misalignment: None,
                    message: "num_turns must be >= 1".to_string(),
                    codex_error_info: Some(CodexErrorInfo::ThreadRollbackFailed),
                }),
            })
            .await;
            return;
        }
        let Ok(_access_permit) = self.file_checkpoint_access.acquire().await else {
            return;
        };
        if self.active_turn.lock().await.is_some() {
            self.send_event_raw(Event {
                id: sub_id,
                msg: EventMsg::Error(ErrorEvent {
                    misalignment: None,
                    message: "Cannot rollback while a turn is in progress.".to_string(),
                    codex_error_info: Some(CodexErrorInfo::ThreadRollbackFailed),
                }),
            })
            .await;
            return;
        }

        let (has_checkpoints, has_compaction, target_turn_id) = {
            let state = self.state.lock().await;
            (
                state.has_context_checkpoints(),
                state.auto_compact_window_number() > 0,
                state.nth_checkpoint_turn_id_from_end(num_turns),
            )
        };
        if let Some(before_turn_id) = target_turn_id {
            if let Err(err) = self
                .apply_in_place_conversation_rewind(&before_turn_id)
                .await
            {
                self.send_event_raw(Event {
                    id: sub_id,
                    msg: EventMsg::Error(ErrorEvent {
                        misalignment: None,
                        message: format!("failed to rewind thread: {err}"),
                        codex_error_info: Some(CodexErrorInfo::ThreadRollbackFailed),
                    }),
                })
                .await;
                return;
            }
            self.deliver_event_raw(Event {
                id: sub_id,
                msg: EventMsg::ThreadRolledBack(ThreadRolledBackEvent { num_turns }),
            })
            .await;
            return;
        }

        if has_compaction {
            self.send_event_raw(Event {
                id: sub_id,
                msg: EventMsg::Error(ErrorEvent {
                    misalignment: None,
                    message: "Cannot rollback before the latest compaction boundary.".to_string(),
                    codex_error_info: Some(CodexErrorInfo::ThreadRollbackFailed),
                }),
            })
            .await;
            return;
        }

        // Legacy fallback for rollouts without `TurnStarted` events (no recorded checkpoints):
        // drop `num_turns` user turns directly and persist `ThreadRolledBack`.
        if !has_checkpoints {
            {
                let mut state = self.state.lock().await;
                state.history.drop_last_n_user_turns(num_turns);
                state.set_previous_turn_settings(/*settings*/ None);
                state.set_reference_context_item(/*item*/ None);
                if !state
                    .history
                    .raw_items()
                    .any(crate::context_manager::is_user_turn_boundary)
                {
                    state.reasoning_effort_pin = crate::state::ReasoningEffortPin::UseFirstRequest;
                    state.session_configuration.initial_model = None;
                }
            }
            self.clear_transient_runtime_state_after_rewind().await;
            let rollback_event = EventMsg::ThreadRolledBack(ThreadRolledBackEvent { num_turns });
            self.persist_rollout_items(&[RolloutItem::EventMsg(rollback_event)])
                .await;
            let _ = self.flush_rollout().await;
        }
        self.deliver_event_raw(Event {
            id: sub_id,
            msg: EventMsg::ThreadRolledBack(ThreadRolledBackEvent { num_turns }),
        })
        .await;
    }

    async fn apply_in_place_conversation_rewind(&self, before_turn_id: &str) -> CodexResult<()> {
        let restored = {
            let mut state = self.state.lock().await;
            let previous_window_id = state.auto_compact_window_ids().window_id;
            let checkpoint = state.restore_context_checkpoint(before_turn_id);
            if let Some(cp) = &checkpoint {
                let collab = &mut Arc::make_mut(&mut state.session_configuration.step_settings)
                    .collaboration_mode;
                collab.mode = cp.collaboration_mode;
                if collab.settings.developer_instructions.is_none() {
                    collab.settings.developer_instructions =
                        codex_models_manager::collaboration_mode_presets::builtin_collaboration_mode_presets()
                            .into_iter()
                            .find(|preset| preset.mode == Some(cp.collaboration_mode))
                            .and_then(|preset| preset.developer_instructions)
                            .flatten();
                }
                let has_surviving_user_turn = cp
                    .items
                    .iter()
                    .any(|env| crate::context_manager::is_user_turn_boundary(&env.item));
                let has_compaction_boundary = cp.auto_compact_window.window_number() > 0
                    || cp.items.iter().any(|env| {
                        matches!(
                            env.item,
                            codex_protocol::models::ResponseItem::Compaction { .. }
                                | codex_protocol::models::ResponseItem::ContextCompaction { .. }
                        )
                    });
                if !has_compaction_boundary && (cp.items.is_empty() || !has_surviving_user_turn) {
                    state.reasoning_effort_pin = crate::state::ReasoningEffortPin::UseFirstRequest;
                    state.session_configuration.initial_model = None;
                } else if cp.auto_compact_window.ids().window_id != previous_window_id {
                    state.reasoning_effort_pin = crate::state::ReasoningEffortPin::Unset;
                }
                // Same compaction window with surviving prefix keeps the live `Active` pin
                // so the next request reuses the surviving prefix's prompt cache!
            }
            checkpoint
        };
        let Some(restored) = restored else {
            return Err(CodexErr::InvalidRequest(format!(
                "rewind target turn `{before_turn_id}` was not found"
            )));
        };

        self.clear_transient_runtime_state_after_rewind().await;

        let turn_context = self
            .new_turn_with_default_settings(uuid::Uuid::now_v7().to_string(), Default::default())
            .await;

        // Persist `ThreadRewound` BEFORE publishing any token-usage event so cold resume always
        // sees the rewind marker first and matches warm memory identically.
        let rewind_event = EventMsg::ThreadRewound(ThreadRewoundEvent {
            before_turn_id: before_turn_id.to_string(),
        });
        self.persist_rollout_items(&[RolloutItem::EventMsg(rewind_event)])
            .await;
        if let Err(err) = self.flush_rollout().await {
            self.send_event(
                turn_context.as_ref(),
                EventMsg::Warning(WarningEvent {
                    message: format!(
                        "Rewound the thread, but failed to flush the rewind marker to disk. Error: {err}"
                    ),
                }),
            )
            .await;
        }

        // Publish the restored server-observed token info (without clobbering it with a local
        // estimate) so clients update their context meter immediately.
        if restored.token_info.is_some() {
            self.send_token_count_event(turn_context.as_ref()).await;
        } else if !restored.items.is_empty() {
            self.recompute_token_usage(turn_context.as_ref()).await;
        }
        Ok(())
    }

    async fn clear_transient_runtime_state_after_rewind(&self) {
        self.input_queue
            .clear_all_pending_for_rewind(&self.active_turn)
            .await;
        while self.async_hook_results.try_recv().is_ok() {}
        if let Some(executed_tool_calls) = &self.services.executed_tool_calls {
            executed_tool_calls.clear();
        }
        self.services
            .thread_extension_data
            .remove::<NodeReplReviewEvidence>();
        self.guardian_review_session.invalidate().await;
        self.services
            .agent_control
            .rollout_budget()
            .rearm_reminder(self.thread_id());
    }
}
