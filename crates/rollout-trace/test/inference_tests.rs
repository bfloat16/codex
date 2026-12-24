use std::sync::Arc;

use codex_protocol::ResponseItemId;
use codex_protocol::models::ReasoningItemContent;
use codex_protocol::models::ReasoningItemReasoningSummary;
use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;

use super::*;
use crate::model::ExecutionStatus;
use crate::replay_bundle;

#[test]
fn disabled_attempt_adds_no_request_headers() {
    let mut headers = HeaderMap::new();

    InferenceTraceAttempt::disabled().add_request_headers(&mut headers);

    assert!(headers.is_empty());
}

#[test]
fn enabled_attempt_adds_inference_request_header() -> anyhow::Result<()> {
    let temp = TempDir::new()?;
    let writer = Arc::new(TraceWriter::create(
        temp.path(),
        "trace-1".to_string(),
        "rollout-1".to_string(),
        "thread-root".to_string(),
    )?);
    let context = InferenceTraceContext::enabled(
        writer,
        "thread-root".to_string(),
        "turn-1".to_string(),
        "gpt-test".to_string(),
        "test-provider".to_string(),
    );
    let attempt = context.start_attempt();
    let mut headers = HeaderMap::new();

    attempt.add_request_headers(&mut headers);

    let header = headers
        .get(INFERENCE_CALL_ID_HEADER)
        .expect("inference header present");
    assert_eq!(Some(header.to_str()?), attempt.inference_call_id());
    assert!(Uuid::parse_str(header.to_str()?).is_ok());
    Ok(())
}

#[test]
fn enabled_context_records_replayable_inference_attempt() -> anyhow::Result<()> {
    let temp = TempDir::new()?;
    let writer = Arc::new(TraceWriter::create(
        temp.path(),
        "trace-1".to_string(),
        "rollout-1".to_string(),
        "thread-root".to_string(),
    )?);
    writer.append(RawTraceEventPayload::ThreadStarted {
        thread_id: "thread-root".to_string(),
        agent_path: "/root".to_string(),
        metadata_payload: None,
    })?;
    writer.append(RawTraceEventPayload::CodexTurnStarted {
        codex_turn_id: "turn-1".to_string(),
        thread_id: "thread-root".to_string(),
    })?;
    let context = InferenceTraceContext::enabled(
        writer,
        "thread-root".to_string(),
        "turn-1".to_string(),
        "gpt-test".to_string(),
        "test-provider".to_string(),
    );

    let attempt = context.start_attempt();
    attempt.record_started(&json!({
        "model": "gpt-test",
        "input": [{
            "type": "message",
            "role": "user",
            "content": [{"type": "input_text", "text": "hello"}]
        }],
    }));
    attempt.record_completed("resp-1", Some("req-1"), &None, &[]);

    let rollout = replay_bundle(temp.path())?;
    let inference = rollout
        .inference_calls
        .values()
        .next()
        .expect("recorded inference call");

    assert_eq!(rollout.inference_calls.len(), 1);
    assert_eq!(inference.thread_id, "thread-root");
    assert_eq!(inference.codex_turn_id, "turn-1");
    assert_eq!(inference.execution.status, ExecutionStatus::Completed);
    assert_eq!(inference.upstream_request_id, Some("req-1".to_string()));
    assert_eq!(rollout.raw_payloads.len(), 2);

    Ok(())
}

#[test]
fn traced_response_item_preserves_reasoning_content_omitted_by_normal_serializer() {
    let item = ResponseItem::Reasoning {
        id: Some(ResponseItemId::with_suffix("rs", "1")),
        summary: vec![ReasoningItemReasoningSummary::SummaryText {
            text: "summary".to_string(),
        }],
        content: Some(vec![ReasoningItemContent::Text {
            text: "raw reasoning".to_string(),
        }]),
        encrypted_content: Some("encoded".to_string()),
        internal_chat_message_metadata_passthrough: None,
    };

    let normal = serde_json::to_value(&item).expect("response item serializes");
    let traced = trace_response_item_json(&item);

    assert_eq!(normal.get("content"), None);
    assert_eq!(
        traced,
        json!({
            "type": "reasoning",
            "id": "rs_1",
            "summary": [{"type": "summary_text", "text": "summary"}],
            "content": [{"type": "text", "text": "raw reasoning"}],
            "encrypted_content": "encoded",
        }),
    );
}
