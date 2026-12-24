use super::ThreadRequestProcessor;
use super::ensure_direct_input_allowed;
use crate::error_code::internal_error;
use crate::error_code::invalid_request;
use crate::request_processors::ConnectionRequestId;
use codex_app_server_protocol::ClientResponsePayload;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ThreadRewindCheckpointSummary;
use codex_app_server_protocol::ThreadRewindDiffStats;
use codex_app_server_protocol::ThreadRewindFileChangeKind;
use codex_app_server_protocol::ThreadRewindFileDiff;
use codex_app_server_protocol::ThreadRewindFileFailure;
use codex_app_server_protocol::ThreadRewindMode;
use codex_app_server_protocol::ThreadRewindParams;
use codex_app_server_protocol::ThreadRewindPreviewParams;
use codex_app_server_protocol::ThreadRewindPreviewResponse;
use codex_app_server_protocol::ThreadRewindResponse;
use codex_app_server_protocol::ThreadRewoundNotification;
use codex_core::ThreadRewindMode as CoreRewindMode;
use codex_core::ThreadRewindRequest;
use codex_file_checkpoint::CheckpointDiffSummary;
use codex_file_checkpoint::FileDiffEntry;
use codex_file_checkpoint::FileDiffStats;
use codex_file_checkpoint::FileRestoreChangeKind;
use codex_file_checkpoint::FileRewindFailure;
use codex_protocol::error::CodexErr;
use codex_protocol::error::CodexErrorDetails;

impl ThreadRequestProcessor {
    pub(crate) async fn thread_rewind_preview(
        &self,
        params: ThreadRewindPreviewParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let ThreadRewindPreviewParams {
            thread_id,
            before_turn_id,
            checkpoint_ids,
        } = params;
        let (_, thread) = self.load_thread(&thread_id).await?;
        ensure_direct_input_allowed(thread.as_ref()).await?;
        let checkpoint_ids = checkpoint_ids.unwrap_or_default();
        let preview = thread
            .preview_rewind(before_turn_id.as_deref(), &checkpoint_ids)
            .await
            .map_err(rewind_error)?;

        Ok(Some(
            ThreadRewindPreviewResponse {
                can_restore_code: preview.can_restore_code,
                diff_stats: preview.diff_stats.map(diff_stats_from_core),
                checkpoints: preview
                    .checkpoints
                    .into_iter()
                    .map(checkpoint_summary_from_core)
                    .collect(),
            }
            .into(),
        ))
    }

    pub(crate) async fn thread_rewind(
        &self,
        request_id: ConnectionRequestId,
        params: ThreadRewindParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let ThreadRewindParams {
            thread_id,
            before_turn_id,
            mode,
            feedback,
        } = params;
        let (thread_uuid, thread) = self.load_thread(&thread_id).await?;
        ensure_direct_input_allowed(thread.as_ref()).await?;

        let core_request = ThreadRewindRequest {
            before_turn_id: before_turn_id.clone(),
            mode: mode_to_core(mode),
            feedback,
        };
        // Validate target turn / file-history snapshot BEFORE cancelling pending server requests
        // or aborting any active turn so invalid requests have zero side effects.
        thread
            .validate_rewind(&core_request)
            .await
            .map_err(rewind_error)?;

        self.outgoing
            .cancel_requests_for_thread(thread_uuid, /*error*/ None)
            .await;

        let outcome = thread.rewind(core_request).await.map_err(rewind_error)?;

        let response = ThreadRewindResponse {
            thread_id: thread_uuid.to_string(),
            before_turn_id: outcome.before_turn_id.clone(),
            mode,
            restored_files: outcome
                .restored_files
                .into_iter()
                .map(file_diff_from_core)
                .collect(),
            failed_files: outcome
                .failed_files
                .into_iter()
                .map(file_failure_from_core)
                .collect(),
            conversation_rewound: outcome.conversation_rewound,
            summary: outcome.summary,
        };

        let rewound_notification =
            outcome
                .conversation_rewound
                .then(|| ThreadRewoundNotification {
                    thread_id: thread_uuid.to_string(),
                    before_turn_id: outcome.before_turn_id,
                    mode,
                });

        // Barrier through the thread listener command queue so pre-rewind events (`TurnAborted`,
        // `ItemCompleted`) drain and `ThreadState` resets before sending `ThreadRewindResponse`
        // and `ServerNotification::ThreadRewound`.
        if let Some(listener_tx) = self
            .thread_state_manager
            .current_listener_command_tx(thread_uuid)
        {
            let (completion_tx, completion_rx) = tokio::sync::oneshot::channel();
            if listener_tx
                .send(
                    crate::thread_state::ThreadListenerCommand::FinalizeThreadRewind {
                        completion_tx,
                    },
                )
                .is_ok()
            {
                let _ = completion_rx.await;
            }
        }

        self.outgoing.send_response(request_id, response).await;
        if let Some(notification) = rewound_notification {
            self.outgoing
                .send_server_notification(ServerNotification::ThreadRewound(notification))
                .await;
        }
        Ok(None)
    }
}

fn mode_to_core(mode: ThreadRewindMode) -> CoreRewindMode {
    match mode {
        ThreadRewindMode::CodeAndConversation => CoreRewindMode::CodeAndConversation,
        ThreadRewindMode::Conversation => CoreRewindMode::Conversation,
        ThreadRewindMode::Code => CoreRewindMode::Code,
        ThreadRewindMode::SummarizeFromHere => CoreRewindMode::SummarizeFromHere,
    }
}

fn change_kind_from_core(kind: FileRestoreChangeKind) -> ThreadRewindFileChangeKind {
    match kind {
        FileRestoreChangeKind::Create => ThreadRewindFileChangeKind::Create,
        FileRestoreChangeKind::Update => ThreadRewindFileChangeKind::Update,
        FileRestoreChangeKind::Delete => ThreadRewindFileChangeKind::Delete,
    }
}

fn file_diff_from_core(entry: FileDiffEntry) -> ThreadRewindFileDiff {
    ThreadRewindFileDiff {
        environment_id: entry.environment_id,
        path: entry.path,
        change_kind: change_kind_from_core(entry.change_kind),
        insertions: u64::try_from(entry.insertions).unwrap_or(u64::MAX),
        deletions: u64::try_from(entry.deletions).unwrap_or(u64::MAX),
    }
}

fn file_failure_from_core(entry: FileRewindFailure) -> ThreadRewindFileFailure {
    ThreadRewindFileFailure {
        environment_id: entry.environment_id,
        path: entry.path,
        detail: entry.detail,
    }
}

fn diff_stats_from_core(stats: FileDiffStats) -> ThreadRewindDiffStats {
    ThreadRewindDiffStats {
        files: stats.files.into_iter().map(file_diff_from_core).collect(),
        insertions: u64::try_from(stats.insertions).unwrap_or(u64::MAX),
        deletions: u64::try_from(stats.deletions).unwrap_or(u64::MAX),
    }
}

fn checkpoint_summary_from_core(summary: CheckpointDiffSummary) -> ThreadRewindCheckpointSummary {
    ThreadRewindCheckpointSummary {
        checkpoint_id: summary.checkpoint_id,
        can_restore: summary.can_restore,
        files_changed: summary.files_changed,
        insertions: u64::try_from(summary.insertions).unwrap_or(u64::MAX),
        deletions: u64::try_from(summary.deletions).unwrap_or(u64::MAX),
    }
}

fn rewind_error(err: CodexErr) -> JSONRPCErrorError {
    match err.details() {
        CodexErrorDetails::InvalidRequest(message) => invalid_request(message.clone()),
        _ => internal_error(format!("failed to rewind thread: {err}")),
    }
}
