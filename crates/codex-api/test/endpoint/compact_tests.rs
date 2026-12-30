use super::*;
use codex_client::Request;
use codex_client::Response;
use codex_client::StreamResponse;
use codex_client::TransportError;
use pretty_assertions::assert_eq;
use serde_json::json;

#[derive(Clone, Default)]
struct DummyTransport;

impl HttpTransport for DummyTransport {
    async fn execute(&self, _req: Request) -> Result<Response, TransportError> {
        Err(TransportError::Build("execute should not run".to_string()))
    }

    async fn stream(&self, _req: Request) -> Result<StreamResponse, TransportError> {
        Err(TransportError::Build("stream should not run".to_string()))
    }
}

#[test]
fn path_is_responses_compact() {
    assert_eq!(CompactClient::<DummyTransport>::path(), "responses/compact");
}

#[test]
fn retained_output_is_decoded_like_streamed_items_in_replay_order() {
    let compact = json!({"type": "compaction", "id": "cmp_1", "encrypted_content": "opaque"});
    let call = json!({
        "type": "function_call", "id": "fc_1", "call_id": "call_1", "namespace": "crm",
        "name": "lookup", "arguments": "{\"id\":1}"
    });
    let parsed: CompactHistoryResponse = serde_json::from_value(json!({
        "object": "response.compaction",
        "output": [
            compact,
            {"type": "reasoning", "id": "rs_1", "summary": null, "encrypted_content": "final"},
            call,
            {"type": "message", "role": "assistant", "id": "msg_1", "status": "completed",
             "phase": "final_answer", "content": [{"type": "refusal", "refusal": "Unavailable."}]}
        ]
    }))
    .expect("retained output items");
    assert_eq!(
        json!(parsed.output),
        json!([
            compact,
            {"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "final"},
            call,
            {"type": "message", "role": "assistant", "id": "msg_1", "phase": "final_answer",
             "content": [{"type": "output_text", "text": "Unavailable."}]}
        ])
    );
}
