use std::sync::Arc;

use super::SessionTask;
use super::SessionTaskResult;
use super::emit_compact_metric;
use crate::session::TurnInput;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use crate::state::TaskKind;
use codex_features::Feature;
use codex_model_provider::RemoteCompactionSupport;
use codex_model_provider_info::ModelProviderApiStyle;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::protocol::CompactionMode;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::TurnStartedEvent;
use codex_protocol::user_input::UserInput;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Default)]
pub(crate) struct CompactTask {
    pub(crate) mode: Option<CompactionMode>,
}

impl SessionTask for CompactTask {
    fn kind(&self) -> TaskKind {
        TaskKind::Compact
    }

    fn span_name(&self) -> &'static str {
        "session_task.compact"
    }

    async fn run(
        self: Arc<Self>,
        session: Arc<Session>,
        ctx: Arc<TurnContext>,
        _input: Vec<TurnInput>,
        cancellation_token: CancellationToken,
    ) -> SessionTaskResult {
        let _profile_guard = ctx.turn_timing_state.begin_compaction();
        session
            .capture_turn_checkpoint(&ctx.sub_id, /*is_user_turn*/ false)
            .await;
        session.make_file_history_snapshot(&ctx.sub_id).await;
        let start_event = EventMsg::TurnStarted(TurnStartedEvent {
            turn_id: ctx.sub_id.clone(),
            trace_id: ctx.trace_id.clone(),
            started_at: ctx.turn_timing_state.started_at_unix_secs().await,
            model_context_window: ctx.model_context_window(),
            collaboration_mode_kind: ctx.mode(),
        });
        session.send_event(&ctx, start_event).await;
        let command = match self.mode {
            Some(CompactionMode::Local) => "/compact local",
            Some(CompactionMode::RemoteV1) => "/compact remotev1",
            Some(CompactionMode::RemoteV2) => "/compact remotev2",
            None => "/compact",
        };
        crate::compact::record_manual_compact_command(&session, &ctx, command).await;

        let mode = if ctx.model_info().open_source {
            Some(CompactionMode::Local)
        } else if ctx.provider.info().api_style == ModelProviderApiStyle::AnthropicStyle
            && matches!(self.mode, Some(CompactionMode::RemoteV2))
        {
            Some(CompactionMode::RemoteV1)
        } else {
            self.mode.or(ctx.provider.info().compact)
        };
        let support = match mode {
            Some(CompactionMode::Local) => RemoteCompactionSupport::Unsupported,
            Some(CompactionMode::RemoteV1) => RemoteCompactionSupport::V1,
            Some(CompactionMode::RemoteV2) => RemoteCompactionSupport::V2,
            None => ctx.provider.capabilities().remote_compaction,
        };
        let compact_fut = async {
            if ctx.config.features.enabled(Feature::TokenBudget)
                && !matches!(
                    mode,
                    Some(CompactionMode::RemoteV1 | CompactionMode::RemoteV2)
                )
            {
                return crate::compact_token_budget::run_manual_compact_task(session, ctx).await;
            }

            match support {
                RemoteCompactionSupport::V2
                    if ctx.config.features.enabled(Feature::RemoteCompactionV2)
                        || mode == Some(CompactionMode::RemoteV2) =>
                {
                    emit_compact_metric(
                        &session.services.session_telemetry,
                        "remote_v2",
                        /*manual*/ true,
                    );
                    crate::compact_remote_v2::run_remote_compact_task(session.clone(), ctx).await
                }
                RemoteCompactionSupport::V2 | RemoteCompactionSupport::V1 => {
                    emit_compact_metric(
                        &session.services.session_telemetry,
                        "remote",
                        /*manual*/ true,
                    );
                    crate::compact_remote::run_remote_compact_task(session.clone(), ctx).await
                }
                RemoteCompactionSupport::Unsupported => {
                    emit_compact_metric(
                        &session.services.session_telemetry,
                        "local",
                        /*manual*/ true,
                    );
                    let input = vec![UserInput::Text {
                        text: ctx
                            .config
                            .compact_prompt
                            .as_deref()
                            .unwrap_or(crate::compact::SUMMARIZATION_PROMPT)
                            .to_string(),
                        // Compaction prompt is synthesized; no UI element ranges to preserve.
                        text_elements: Vec::new(),
                    }];
                    crate::compact::run_compact_task(session.clone(), ctx, input).await
                }
            }
        };
        let result = tokio::select! {
            biased;
            _ = cancellation_token.cancelled() => {
                Err(codex_protocol::error::CodexErr::TurnAborted)
            }
            res = compact_fut => res,
        };
        if let Err(err) = result
            && matches!(err.details(), CodexErrorDetails::TurnAborted)
        {
            return Err(err);
        }
        Ok(None)
    }
}
