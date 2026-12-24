use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;

use crate::model::ExecutionStatus;
use crate::model::RolloutStatus;
use crate::payload::RawPayloadKind;
use crate::raw_event::RawTraceEventPayload;
use crate::replay_bundle;
use crate::writer::TraceWriter;

#[test]
fn writer_records_payload_refs_and_replays_rollout_status() -> anyhow::Result<()> {
    let temp = TempDir::new()?;
    let writer = TraceWriter::create(
        temp.path(),
        "trace-1".to_string(),
        "rollout-1".to_string(),
        "thread-root".to_string(),
    )?;

    writer.append(RawTraceEventPayload::RolloutStarted {
        trace_id: "trace-1".to_string(),
        root_thread_id: "thread-root".to_string(),
    })?;
    let metadata_payload = writer.write_json_payload(
        RawPayloadKind::ProtocolEvent,
        &json!({
            "source": "test",
            "model": "gpt-test",
        }),
    )?;
    writer.append(RawTraceEventPayload::ThreadStarted {
        thread_id: "thread-root".to_string(),
        agent_path: "/root".to_string(),
        metadata_payload: Some(metadata_payload.clone()),
    })?;
    writer.append(RawTraceEventPayload::CodexTurnStarted {
        codex_turn_id: "turn-1".to_string(),
        thread_id: "thread-root".to_string(),
    })?;
    let inference_request = writer.write_json_payload(
        RawPayloadKind::InferenceRequest,
        &json!({
            "model": "gpt-test",
            "input": [{
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "hello"}]
            }],
        }),
    )?;
    writer.append(RawTraceEventPayload::InferenceStarted {
        inference_call_id: "inference-1".to_string(),
        thread_id: "thread-root".to_string(),
        codex_turn_id: "turn-1".to_string(),
        model: "gpt-test".to_string(),
        provider_name: "test-provider".to_string(),
        request_payload: inference_request.clone(),
    })?;
    let inference_response = writer.write_json_payload(
        RawPayloadKind::InferenceResponse,
        &json!({
            "response_id": "resp-1",
            "output_items": [],
        }),
    )?;
    writer.append(RawTraceEventPayload::InferenceCompleted {
        inference_call_id: "inference-1".to_string(),
        response_id: Some("resp-1".to_string()),
        upstream_request_id: Some("req-1".to_string()),
        response_payload: inference_response.clone(),
    })?;
    writer.append(RawTraceEventPayload::CodexTurnEnded {
        codex_turn_id: "turn-1".to_string(),
        status: ExecutionStatus::Completed,
    })?;
    writer.append(RawTraceEventPayload::RolloutEnded {
        status: RolloutStatus::Completed,
    })?;

    let rollout = replay_bundle(temp.path())?;

    assert_eq!(rollout.status, RolloutStatus::Completed);
    assert_eq!(rollout.root_thread_id, "thread-root");
    assert_eq!(rollout.threads["thread-root"].agent_path, "/root");
    assert_eq!(rollout.codex_turns["turn-1"].thread_id, "thread-root");
    assert_eq!(
        rollout.codex_turns["turn-1"].execution.status,
        ExecutionStatus::Completed,
    );
    assert_eq!(
        rollout.inference_calls["inference-1"].raw_request_payload_id,
        inference_request.raw_payload_id,
    );
    assert_eq!(
        rollout.inference_calls["inference-1"].raw_response_payload_id,
        Some(inference_response.raw_payload_id),
    );
    assert_eq!(
        rollout.raw_payloads[&metadata_payload.raw_payload_id].path,
        "payloads/1.json"
    );

    Ok(())
}
