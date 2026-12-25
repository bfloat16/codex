//! Partial "Summarize from here" compaction aligned with Claude Code's `partialCompactConversation`.
//!
//! Keeps every model-visible item strictly before `before_turn_id` verbatim (preserving the prompt
//! cache prefix and context baselines), asks the model to summarize only the conversation tail
//! starting at `before_turn_id` (optionally guided by user `feedback`), and replaces the tail with
//! a canonical compaction summary persisted as a `RolloutItem::Compacted` checkpoint.

use std::sync::Arc;

use codex_analytics::CompactionImplementation;
use codex_analytics::CompactionPhase;
use codex_analytics::CompactionReason;
use codex_analytics::CompactionTrigger;
use codex_history::CompactedItem;
use codex_history::ResponseItemEnvelope;
use codex_history::RolloutItem;
use codex_protocol::error::CodexErr;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::items::ContextCompactionItem;
use codex_protocol::items::TurnItem;
use codex_protocol::models::ResponseInputItem;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::TurnCompleteEvent;
use codex_protocol::protocol::TurnStartedEvent;
use codex_protocol::protocol::WorldStateItem;
use codex_protocol::user_input::UserInput;
use codex_rollout_trace::InferenceTraceContext;
use futures::StreamExt;
use tracing::error;

use crate::Prompt;
use crate::client::ModelClientSession;
use crate::client_common::ResponseEvent;
use crate::compact::PARTIAL_SUMMARIZATION_PROMPT;
use crate::compact::PARTIAL_SUMMARIZATION_TRAILER;
use crate::compact::PARTIAL_SUMMARY_SUFFIX;
use crate::compact::normalize_compaction_summary;
use crate::context::CompactionSummary;
use crate::context::ContextualUserFragment;
use crate::context_manager::is_user_turn_boundary;
use crate::hook_runtime::PostCompactHookOutcome;
use crate::hook_runtime::PreCompactHookOutcome;
use crate::hook_runtime::run_post_compact_hooks;
use crate::hook_runtime::run_pre_compact_hooks;
use crate::responses_metadata::CodexResponsesMetadata;
use crate::responses_metadata::CodexResponsesRequestKind;
use crate::responses_metadata::CompactionTurnMetadata;
use crate::responses_retry::ResponsesStreamRequest;
use crate::responses_retry::ResponsesStreamRetryState;
use crate::responses_retry::handle_retryable_response_stream_error;
use crate::session::RequestEffortUsage;
use crate::session::session::Session;
use crate::session::turn::get_last_assistant_message_from_turn;
use crate::session::turn_context::TurnContext;

const MAX_PIVOT_EXCERPT_CHARS: usize = 500;

pub(crate) async fn run_partial_compact_from_turn(
    sess: Arc<Session>,
    turn_context: Arc<TurnContext>,
    before_turn_id: &str,
    feedback: Option<&str>,
) -> CodexResult<String> {
    let checkpoint = sess
        .find_context_checkpoint(before_turn_id)
        .await
        .ok_or_else(|| {
            CodexErr::InvalidRequest(format!(
                "checkpoint for turn `{before_turn_id}` was not found"
            ))
        })?;

    let current_history = sess.clone_history().await;
    if current_history.annotated_items().len() <= checkpoint.items.len()
        && current_history.annotated_items() == checkpoint.items.as_slice()
    {
        return Err(CodexErr::InvalidRequest(
            "nothing to summarize from the selected message onward".to_string(),
        ));
    }

    if let PreCompactHookOutcome::Stopped =
        run_pre_compact_hooks(&sess, &turn_context, CompactionTrigger::Manual).await
    {
        return Err(CodexErr::TurnAborted);
    }

    let compaction_item = TurnItem::ContextCompaction(ContextCompactionItem::new());
    let pivot_excerpt = current_history
        .annotated_items()
        .get(checkpoint.items.len()..)
        .and_then(extract_pivot_user_message_excerpt);
    let prompt_text = build_partial_summarize_prompt(pivot_excerpt.as_deref(), feedback);
    let summary_input = ResponseInputItem::from(vec![UserInput::Text {
        text: prompt_text,
        text_elements: Vec::new(),
    }]);

    let mut request_history = current_history;
    request_history.record_items(
        &[summary_input.into()],
        turn_context.model_info().truncation_policy.into(),
    );

    let max_retries = turn_context.provider.info().stream_max_retries();
    let mut retry_state = ResponsesStreamRetryState::default();
    let mut client_session = sess.services.model_client.new_session();
    let compaction_metadata = CompactionTurnMetadata::new(
        CompactionTrigger::Manual,
        CompactionReason::UserRequested,
        CompactionImplementation::Responses,
        CompactionPhase::StandaloneTurn,
    );
    let responses_metadata = sess
        .responses_metadata(
            turn_context.as_ref(),
            CodexResponsesRequestKind::Compaction(compaction_metadata),
        )
        .await;

    let (compaction_response_id, output_items) = loop {
        let turn_input = request_history
            .clone()
            .for_prompt(&turn_context.model_info().input_modalities);
        let turn_input_len = turn_input.len();
        let prompt = Prompt {
            input: turn_input,
            base_instructions: sess.get_prompt_base_instructions().await,
            ..Default::default()
        };
        match collect_compaction_output(
            &sess,
            turn_context.as_ref(),
            &mut client_session,
            &responses_metadata,
            &prompt,
        )
        .await
        {
            Ok(result) => break result,
            Err(err)
                if matches!(
                    err.details(),
                    CodexErrorDetails::Interrupted | CodexErrorDetails::TurnAborted
                ) =>
            {
                return Err(err);
            }
            Err(err) if matches!(err.details(), CodexErrorDetails::ContextWindowExceeded) => {
                if turn_input_len > 1 {
                    error!(
                        "Context window exceeded while partially compacting; trimming oldest item. Error: {err}"
                    );
                    request_history.remove_first_item();
                    retry_state = ResponsesStreamRetryState::default();
                    continue;
                }
                return Err(err);
            }
            Err(err) => {
                handle_retryable_response_stream_error(
                    &mut retry_state,
                    max_retries,
                    err,
                    &mut client_session,
                    &sess,
                    &turn_context,
                    ResponsesStreamRequest::Compaction,
                )
                .await?;
            }
        }
    };

    let raw_summary =
        get_last_assistant_message_from_turn(output_items.iter()).ok_or_else(|| {
            CodexErr::Stream(
                "failed to generate conversation summary: model returned no text".to_string(),
            )
        })?;
    let summary_body = normalize_compaction_summary(raw_summary);
    if summary_body.is_empty() {
        return Err(CodexErr::Stream(
            "failed to generate conversation summary: summary was empty".to_string(),
        ));
    }
    let summary_text = format!("{summary_body}\n{}", PARTIAL_SUMMARY_SUFFIX.trim());

    let mut new_history = (*checkpoint.items).clone();
    let mut summary_item =
        ContextualUserFragment::into(CompactionSummary::new(summary_text.clone()));
    Session::assign_missing_response_item_id(&mut summary_item);
    let mut summary_envelope = ResponseItemEnvelope::new(summary_item);
    summary_envelope.set_turn_id_if_missing(&turn_context.sub_id);
    new_history.push(summary_envelope);

    // Hold the thread-settings persistence lock so freezing the kept prefix's `TurnContext`
    // cannot clobber newer thread settings on cold resume.
    let _settings_guard = crate::session::thread_settings::acquire_persistence_lock(&sess).await;
    let world_state_item = checkpoint
        .world_state_baseline
        .as_ref()
        .map(|snapshot| WorldStateItem::full(snapshot.clone().into_object()));

    let mut compacted_item = CompactedItem {
        message: summary_text,
        replacement_history: Some(new_history.clone()),
        retained_context: None,
        guardian_history: None,
        mcp_resource_origins: sess.services.mcp_runtime.resource_origin_checkpoint(),
        window_number: None,
        first_window_id: None,
        previous_window_id: None,
        window_id: None,
        compaction_response_id: Some(compaction_response_id),
        latest_token_usage_record: None,
    };

    sess.install_partial_compaction(
        before_turn_id,
        new_history,
        checkpoint.reference_context_item.clone(),
        checkpoint.world_state_baseline.clone(),
        &mut compacted_item,
    )
    .await;

    let mut rollout_items = vec![
        RolloutItem::EventMsg(EventMsg::ThreadRewound(
            codex_protocol::protocol::ThreadRewoundEvent {
                before_turn_id: before_turn_id.to_string(),
            },
        )),
        RolloutItem::Compacted(compacted_item),
    ];
    if let Some(world_state_item) = world_state_item {
        rollout_items.push(RolloutItem::WorldState(world_state_item));
    }
    if let Some(reference_context_item) = checkpoint.reference_context_item {
        rollout_items.push(RolloutItem::TurnContext(reference_context_item));
    }
    rollout_items.push(RolloutItem::EventMsg(
        crate::session::thread_settings::applied_event(&sess).await,
    ));
    sess.persist_rollout_items(&rollout_items).await;
    let _ = sess.flush_rollout().await;
    drop(_settings_guard);

    // Emit a complete, self-contained compaction turn lifecycle AFTER `ThreadRewound` so
    // SQLite `thread_turns`/`thread_items` and live clients record the compaction cleanly
    // with zero orphaned items (and failed streams emit nothing at all).
    let started_at = turn_context.turn_timing_state.started_at_unix_secs().await;
    sess.send_event(
        turn_context.as_ref(),
        EventMsg::TurnStarted(TurnStartedEvent {
            turn_id: turn_context.sub_id.clone(),
            trace_id: turn_context.trace_id.clone(),
            started_at,
            model_context_window: turn_context.model_context_window(),
            collaboration_mode_kind: turn_context.mode(),
        }),
    )
    .await;
    sess.emit_turn_item_started(&turn_context, &compaction_item)
        .await;
    sess.emit_turn_item_completed(&turn_context, compaction_item)
        .await;
    sess.recompute_token_usage(&turn_context).await;
    sess.send_event(
        turn_context.as_ref(),
        EventMsg::TurnComplete(TurnCompleteEvent {
            turn_id: turn_context.sub_id.clone(),
            last_agent_message: Some(summary_body.clone()),
            error: None,
            started_at,
            completed_at: Some(chrono::Utc::now().timestamp()),
            duration_ms: None,
            time_to_first_token_ms: None,
        }),
    )
    .await;

    if let PostCompactHookOutcome::Stopped =
        run_post_compact_hooks(&sess, &turn_context, CompactionTrigger::Manual).await
    {
        tracing::info!("PostCompact hook requested stop after partial compaction committed");
    }

    Ok(summary_body)
}

fn build_partial_summarize_prompt(pivot_excerpt: Option<&str>, feedback: Option<&str>) -> String {
    let mut prompt = PARTIAL_SUMMARIZATION_PROMPT.trim_end().to_string();
    if let Some(excerpt) = pivot_excerpt.map(str::trim).filter(|text| !text.is_empty()) {
        prompt.push_str(
            "\n\nBoundary anchor — start summarizing from the following selected user message onward (keep everything before it out of this summary):\n> ",
        );
        prompt.push_str(&excerpt.replace('\n', "\n> "));
    }
    if let Some(feedback) = feedback.map(str::trim).filter(|text| !text.is_empty()) {
        prompt.push_str(&format!(
            "\n\nAdditional Instructions:\nUser context: {feedback}"
        ));
    }
    prompt.push_str(PARTIAL_SUMMARIZATION_TRAILER);
    prompt
}

fn extract_pivot_user_message_excerpt(tail_items: &[ResponseItemEnvelope]) -> Option<String> {
    let user_item = tail_items
        .iter()
        .find(|envelope| is_user_turn_boundary(&envelope.item))?;
    let ResponseItem::Message { content, .. } = &user_item.item else {
        return None;
    };
    let text = content
        .iter()
        .filter_map(|part| match part {
            codex_protocol::models::ContentItem::InputText { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut chars = trimmed.chars();
    let excerpt: String = chars.by_ref().take(MAX_PIVOT_EXCERPT_CHARS).collect();
    if chars.next().is_some() {
        Some(format!("{excerpt}…"))
    } else {
        Some(excerpt)
    }
}

async fn collect_compaction_output(
    sess: &Session,
    turn_context: &TurnContext,
    client_session: &mut ModelClientSession,
    responses_metadata: &CodexResponsesMetadata,
    prompt: &Prompt,
) -> CodexResult<(String, Vec<ResponseItem>)> {
    let mut stream = client_session
        .stream(
            prompt,
            turn_context.model_info(),
            &turn_context.session_telemetry,
            sess.reasoning_effort_for_request(
                &turn_context.initial_settings,
                RequestEffortUsage::Compaction,
            )
            .await,
            turn_context.reasoning_summary(),
            turn_context.config.service_tier.clone(),
            responses_metadata,
            &InferenceTraceContext::disabled(),
        )
        .await?;
    let mut output_items = Vec::new();
    loop {
        let Some(event) = stream.next().await else {
            return Err(CodexErr::Stream(
                "stream closed before response.completed".into(),
            ));
        };
        match event {
            Ok(ResponseEvent::OutputItemDone(item)) => output_items.push(item),
            Ok(ResponseEvent::ServerReasoningIncluded(included)) => {
                sess.set_server_reasoning_included(included).await;
            }
            Ok(ResponseEvent::RateLimits(snapshot)) => {
                sess.update_rate_limits(turn_context, snapshot).await;
            }
            Ok(ResponseEvent::Completed {
                response_id,
                token_usage,
                usage_metadata,
                ..
            }) => {
                sess.record_observed_response_completed(
                    turn_context,
                    &response_id,
                    token_usage.as_ref(),
                    usage_metadata.as_ref(),
                )
                .await;
                sess.update_token_usage_info(turn_context, token_usage.as_ref())
                    .await?;
                return Ok((response_id, output_items));
            }
            Ok(_) => continue,
            Err(err) => return Err(err),
        }
    }
}
