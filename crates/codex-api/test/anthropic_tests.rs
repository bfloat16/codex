use std::collections::HashSet;

use codex_protocol::models::ContentItem;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::FunctionCallOutputPayload;
use codex_protocol::models::ReasoningItemContent;
use codex_protocol::models::ReasoningItemReasoningSummary;
use codex_protocol::models::ResponseItem;
use codex_protocol::openai_models::ReasoningEffort;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::common::Reasoning;
use crate::common::ResponseEvent;
use crate::common::ResponsesApiRequest;
use crate::error::ApiError;
use crate::requests::anthropic::AnthropicThinkingReplay;
use crate::requests::anthropic::build_anthropic_messages_request;
use crate::sse::anthropic::AnthropicSseState;

fn base_request(input: Vec<ResponseItem>) -> ResponsesApiRequest {
    ResponsesApiRequest {
        model: "claude-sonnet-4-5".to_string(),
        instructions: "Base system prompt".to_string(),
        input,
        tools: None,
        tool_choice: "auto".to_string(),
        parallel_tool_calls: true,
        reasoning: Some(Reasoning {
            effort: Some(ReasoningEffort::Medium),
            summary: None,
            context: None,
        }),
        store: false,
        stream: true,
        stream_options: None,
        include: Vec::new(),
        service_tier: None,
        prompt_cache_key: None,
        text: None,
        client_metadata: None,
        access_programs: None,
    }
}

#[test]
fn translates_tools_namespaces_freeform_and_merges_same_role_messages() {
    let request = base_request(vec![
        ResponseItem::AdditionalTools {
            id: None,
            role: "developer".to_string(),
            tools: vec![json!({
                "type": "namespace",
                "name": "functions",
                "tools": [
                    {
                        "type": "function",
                        "name": "exec_command",
                        "description": "Run a shell command",
                        "parameters": {
                            "type": "object",
                            "properties": { "cmd": { "type": "string" } },
                            "required": ["cmd"]
                        }
                    },
                    {
                        "type": "custom",
                        "name": "apply_patch",
                        "description": "Apply a freeform patch"
                    }
                ]
            })],
        },
        ResponseItem::Message {
            id: None,
            role: "developer".to_string(),
            content: vec![ContentItem::InputText {
                text: "Dev instructions".to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
        ResponseItem::Message {
            id: None,
            role: "user".to_string(),
            content: vec![ContentItem::InputText {
                text: "hello".to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
        ResponseItem::Message {
            id: None,
            role: "user".to_string(),
            content: vec![ContentItem::InputText {
                text: "second user chunk".to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
        ResponseItem::Reasoning {
            id: None,
            summary: vec![ReasoningItemReasoningSummary::SummaryText {
                text: "thinking".to_string(),
            }],
            content: Some(vec![ReasoningItemContent::ReasoningText {
                text: "thinking".to_string(),
            }]),
            encrypted_content: Some("sig-123".to_string()),
            internal_chat_message_metadata_passthrough: None,
        },
        ResponseItem::CustomToolCall {
            id: None,
            status: None,
            call_id: "call-patch".to_string(),
            name: "apply_patch".to_string(),
            namespace: None,
            input: "*** Begin Patch\n*** End Patch\n".to_string(),
            internal_chat_message_metadata_passthrough: None,
        },
        ResponseItem::CustomToolCallOutput {
            id: None,
            call_id: "call-patch".to_string(),
            name: Some("apply_patch".to_string()),
            output: FunctionCallOutputPayload {
                body: FunctionCallOutputBody::Text("ok".to_string()),
                success: Some(true),
            },
            internal_chat_message_metadata_passthrough: None,
        },
    ]);

    let built = build_anthropic_messages_request(&request, AnthropicThinkingReplay::SignedOnly);
    assert!(built.freeform_tool_names.contains("apply_patch"));
    assert!(!built.freeform_tool_names.contains("exec_command"));
    assert_eq!(built.body.system.len(), 2);
    assert_eq!(built.body.tools.len(), 2);
    assert_eq!(built.body.messages.len(), 3);
    assert_eq!(built.body.messages[0].role, "user");
    assert_eq!(built.body.messages[0].content.len(), 2);
    assert_eq!(built.body.messages[1].role, "assistant");
    assert_eq!(built.body.messages[1].content[0]["type"], "thinking");
    assert_eq!(built.body.messages[1].content[0]["signature"], "sig-123");
    assert_eq!(built.body.messages[1].content[1]["type"], "tool_use");
    assert_eq!(built.body.messages[1].content[1]["name"], "apply_patch");
    assert_eq!(built.body.messages[2].role, "user");
    assert_eq!(built.body.messages[2].content[0]["type"], "tool_result");
    assert_eq!(
        built.body.thinking.as_ref().map(|t| t.budget_tokens),
        Some(8_192)
    );
    assert!(built.body.max_tokens > 8_192);
}

#[test]
fn sse_state_translates_thinking_text_function_and_freeform_tools() {
    let mut state = AnthropicSseState::new(HashSet::from(["apply_patch".to_string()]));

    let evs = state
        .handle_event(
            "message_start",
            r#"{"type":"message_start","message":{"id":"msg_1","usage":{"input_tokens":100,"cache_read_input_tokens":40,"output_tokens":0}}}"#,
        )
        .expect("message_start");
    assert!(matches!(
        evs.as_slice(),
        [ResponseEvent::Created { response_id: Some(id) }] if id == "msg_1"
    ));

    // Thinking block with signature
    let thinking_start = state
        .handle_event(
            "content_block_start",
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
        )
        .expect("thinking start");
    assert!(matches!(
        thinking_start.as_slice(),
        [
            ResponseEvent::OutputItemAdded(ResponseItem::Reasoning { .. }),
            ResponseEvent::ReasoningSummaryPartAdded { summary_index: 0 },
        ]
    ));
    state
        .handle_event(
            "content_block_delta",
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"plan"}}"#,
        )
        .expect("thinking delta");
    state
        .handle_event(
            "content_block_delta",
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig_abc"}}"#,
        )
        .expect("signature delta");
    let thinking_done = state
        .handle_event(
            "content_block_stop",
            r#"{"type":"content_block_stop","index":0}"#,
        )
        .expect("thinking stop");
    assert!(thinking_done.iter().any(|ev| matches!(
        ev,
        ResponseEvent::OutputItemDone(ResponseItem::Reasoning { encrypted_content: Some(sig), .. }) if sig == "sig_abc"
    )));

    // Freeform apply_patch tool_use -> CustomToolCall
    state
        .handle_event(
            "content_block_start",
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"apply_patch","input":{}}}"#,
        )
        .expect("tool start");
    state
        .handle_event(
            "content_block_delta",
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"input\":\"*** Begin Patch\\n*** End Patch\\n\"}"}}"#,
        )
        .expect("tool delta");
    let patch_done = state
        .handle_event(
            "content_block_stop",
            r#"{"type":"content_block_stop","index":1}"#,
        )
        .expect("tool stop");
    assert!(matches!(
        patch_done.as_slice(),
        [ResponseEvent::OutputItemDone(ResponseItem::CustomToolCall {
            call_id,
            name,
            input,
            ..
        })] if call_id == "toolu_1" && name == "apply_patch" && input == "*** Begin Patch\n*** End Patch\n"
    ));

    // Standard function tool_use -> FunctionCall
    state
        .handle_event(
            "content_block_start",
            r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_2","name":"exec_command","input":{}}}"#,
        )
        .expect("fn start");
    state
        .handle_event(
            "content_block_delta",
            r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"cmd\":\"echo hi\"}"}}"#,
        )
        .expect("fn delta");
    let fn_done = state
        .handle_event(
            "content_block_stop",
            r#"{"type":"content_block_stop","index":2}"#,
        )
        .expect("fn stop");
    assert!(matches!(
        fn_done.as_slice(),
        [ResponseEvent::OutputItemDone(ResponseItem::FunctionCall {
            call_id,
            name,
            arguments,
            ..
        })] if call_id == "toolu_2" && name == "exec_command" && arguments == r#"{"cmd":"echo hi"}"#
    ));

    state
        .handle_event(
            "message_delta",
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":55}}"#,
        )
        .expect("message_delta");
    let stop = state
        .handle_event("message_stop", r#"{"type":"message_stop"}"#)
        .expect("message_stop");
    match stop.as_slice() {
        [
            ResponseEvent::Completed {
                response_id,
                token_usage: Some(usage),
                end_turn,
                ..
            },
        ] => {
            assert_eq!(response_id, "msg_1");
            assert_eq!(usage.input_tokens, 140);
            assert_eq!(usage.cached_input_tokens, 40);
            assert_eq!(usage.output_tokens, 55);
            assert_eq!(usage.total_tokens, 195);
            assert_eq!(*end_turn, Some(false));
        }
        other => panic!("unexpected completion events: {other:?}"),
    }
}

#[test]
fn sse_state_maps_anthropic_errors_and_max_tokens() {
    let mut state = AnthropicSseState::new(HashSet::new());
    let err = state
        .handle_event(
            "error",
            r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
        )
        .expect_err("overloaded error");
    assert!(matches!(err, ApiError::ServerOverloaded));

    state
        .handle_event(
            "message_delta",
            r#"{"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":10}}"#,
        )
        .expect("delta");
    let incomplete = state
        .handle_event("message_stop", r#"{"type":"message_stop"}"#)
        .expect_err("max_tokens should surface as incomplete stream error");
    assert!(incomplete.to_string().contains("max_tokens"));
}

#[test]
fn sse_state_merges_message_delta_usage_and_handles_redacted_and_unsigned_thinking() {
    // 1) Open-source Anthropic-compatible endpoint: usage arrives in message_delta,
    //    and thinking block has no signature (unencrypted reasoning).
    let mut oss_state = AnthropicSseState::new(HashSet::new());
    oss_state
        .handle_event(
            "message_start",
            r#"{"type":"message_start","message":{"id":"msg_oss","usage":{"input_tokens":0,"output_tokens":0}}}"#,
        )
        .expect("message_start");
    oss_state
        .handle_event(
            "content_block_start",
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
        )
        .expect("thinking start");
    oss_state
        .handle_event(
            "content_block_delta",
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"open-source thinking"}}"#,
        )
        .expect("thinking delta");
    let oss_thinking_done = oss_state
        .handle_event(
            "content_block_stop",
            r#"{"type":"content_block_stop","index":0}"#,
        )
        .expect("thinking stop");
    let oss_reasoning_item = oss_thinking_done
        .into_iter()
        .find_map(|ev| match ev {
            ResponseEvent::OutputItemDone(item @ ResponseItem::Reasoning { .. }) => Some(item),
            _ => None,
        })
        .expect("reasoning item");
    assert!(matches!(
        &oss_reasoning_item,
        ResponseItem::Reasoning {
            encrypted_content: None,
            ..
        }
    ));
    oss_state
        .handle_event(
            "message_delta",
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"input_tokens":1200,"cache_read_input_tokens":800,"cache_creation_input_tokens":300,"output_tokens":450}}"#,
        )
        .expect("message_delta");
    let oss_stop = oss_state
        .handle_event("message_stop", r#"{"type":"message_stop"}"#)
        .expect("message_stop");
    match oss_stop.as_slice() {
        [
            ResponseEvent::Completed {
                token_usage: Some(usage),
                ..
            },
        ] => {
            assert_eq!(usage.input_tokens, 2_300);
            assert_eq!(usage.cached_input_tokens, 800);
            assert_eq!(usage.cache_write_input_tokens, 300);
            assert_eq!(usage.output_tokens, 450);
            assert_eq!(usage.total_tokens, 2_750);
        }
        other => panic!("unexpected oss completion events: {other:?}"),
    }

    // 2) Claude redacted_thinking block + message_delta with zero input_tokens must not
    //    clobber message_start input_tokens.
    let mut claude_state = AnthropicSseState::new(HashSet::new());
    claude_state
        .handle_event(
            "message_start",
            r#"{"type":"message_start","message":{"id":"msg_claude","usage":{"input_tokens":1000,"cache_read_input_tokens":500,"cache_creation_input_tokens":200,"output_tokens":0}}}"#,
        )
        .expect("message_start");
    claude_state
        .handle_event(
            "content_block_start",
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"redacted_thinking","data":"EmwKAhgB_encrypted_blob"}}"#,
        )
        .expect("redacted_thinking start");
    let redacted_done = claude_state
        .handle_event(
            "content_block_stop",
            r#"{"type":"content_block_stop","index":0}"#,
        )
        .expect("redacted_thinking stop");
    let redacted_item = redacted_done
        .into_iter()
        .find_map(|ev| match ev {
            ResponseEvent::OutputItemDone(item @ ResponseItem::Reasoning { .. }) => Some(item),
            _ => None,
        })
        .expect("redacted reasoning item");
    assert!(matches!(
        &redacted_item,
        ResponseItem::Reasoning {
            summary,
            content: None,
            encrypted_content: Some(data),
            ..
        } if summary.is_empty() && data == "EmwKAhgB_encrypted_blob"
    ));
    claude_state
        .handle_event(
            "message_delta",
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"input_tokens":0,"output_tokens":300}}"#,
        )
        .expect("message_delta");
    let claude_stop = claude_state
        .handle_event("message_stop", r#"{"type":"message_stop"}"#)
        .expect("message_stop");
    match claude_stop.as_slice() {
        [
            ResponseEvent::Completed {
                token_usage: Some(usage),
                ..
            },
        ] => {
            assert_eq!(usage.input_tokens, 1_700);
            assert_eq!(usage.cached_input_tokens, 500);
            assert_eq!(usage.cache_write_input_tokens, 200);
            assert_eq!(usage.output_tokens, 300);
            assert_eq!(usage.total_tokens, 2_000);
        }
        other => panic!("unexpected claude completion events: {other:?}"),
    }

    // 3) Replaying both items back into build_anthropic_messages_request:
    //    unsigned reasoning is omitted; redacted_thinking is replayed as redacted_thinking.
    let empty_signed_thinking = ResponseItem::Reasoning {
        id: None,
        summary: vec![ReasoningItemReasoningSummary::SummaryText {
            text: String::new(),
        }],
        content: Some(vec![ReasoningItemContent::ReasoningText {
            text: String::new(),
        }]),
        encrypted_content: Some("sig_empty_thinking".to_string()),
        internal_chat_message_metadata_passthrough: None,
    };

    // Round-trip every reasoning item through JSON (as persisted in rollout JSONL) before replay.
    let round_trip = |item: ResponseItem| -> ResponseItem {
        let json = serde_json::to_string(&item).expect("serialize reasoning");
        serde_json::from_str(&json).expect("deserialize reasoning")
    };
    let oss_reasoning_item = round_trip(oss_reasoning_item);
    let redacted_item = round_trip(redacted_item);
    let empty_signed_thinking = round_trip(empty_signed_thinking);

    let request = ResponsesApiRequest {
        model: "claude-opus-4-6".to_string(),
        instructions: "System.".to_string(),
        input: vec![
            ResponseItem::Message {
                id: None,
                role: "user".to_string(),
                content: vec![ContentItem::InputText {
                    text: "hi".to_string(),
                }],
                phase: None,
                internal_chat_message_metadata_passthrough: None,
            },
            oss_reasoning_item,
            empty_signed_thinking,
            redacted_item,
            ResponseItem::Message {
                id: None,
                role: "assistant".to_string(),
                content: vec![ContentItem::OutputText {
                    text: "done".to_string(),
                }],
                phase: None,
                internal_chat_message_metadata_passthrough: None,
            },
        ],
        tools: None,
        tool_choice: "auto".to_string(),
        parallel_tool_calls: true,
        reasoning: None,
        store: false,
        stream: true,
        stream_options: None,
        include: vec![],
        service_tier: None,
        prompt_cache_key: None,
        text: None,
        client_metadata: None,
        access_programs: None,
    };

    // SignedOnly (closed-source Claude): omits unsigned thinking, replays empty-text signed
    // thinking as `thinking` (not `redacted_thinking`), and replays `redacted_thinking` verbatim.
    let signed_only =
        build_anthropic_messages_request(&request, AnthropicThinkingReplay::SignedOnly);
    assert_eq!(signed_only.body.messages.len(), 2);
    assert_eq!(signed_only.body.messages[1].role, "assistant");
    assert_eq!(signed_only.body.messages[1].content.len(), 3);
    assert_eq!(signed_only.body.messages[1].content[0]["type"], "thinking");
    assert_eq!(signed_only.body.messages[1].content[0]["thinking"], "");
    assert_eq!(
        signed_only.body.messages[1].content[0]["signature"],
        "sig_empty_thinking"
    );
    assert_eq!(
        signed_only.body.messages[1].content[1]["type"],
        "redacted_thinking"
    );
    assert_eq!(
        signed_only.body.messages[1].content[1]["data"],
        "EmwKAhgB_encrypted_blob"
    );
    assert_eq!(signed_only.body.messages[1].content[2]["type"], "text");

    // AllowUnsigned (open-source Anthropic-compatible models): replays unsigned plaintext
    // thinking without requiring a signature.
    let allow_unsigned =
        build_anthropic_messages_request(&request, AnthropicThinkingReplay::AllowUnsigned);
    assert_eq!(allow_unsigned.body.messages[1].content.len(), 4);
    assert_eq!(
        allow_unsigned.body.messages[1].content[0],
        json!({
            "type": "thinking",
            "thinking": "open-source thinking",
        })
    );
    assert_eq!(
        allow_unsigned.body.messages[1].content[1]["type"],
        "thinking"
    );
    assert_eq!(
        allow_unsigned.body.messages[1].content[2]["type"],
        "redacted_thinking"
    );
    assert_eq!(allow_unsigned.body.messages[1].content[3]["type"], "text");
}

#[tokio::test]
async fn anthropic_sse_stream_emits_transfer_progress_thinking_and_usage() {
    use bytes::Bytes;
    use codex_client::StreamResponse;
    use futures::StreamExt;
    use http::HeaderMap;
    use http::StatusCode;
    use std::time::Duration;

    use crate::sse::anthropic::spawn_anthropic_response_stream;

    let payload = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"usage\":{\"input_tokens\":100,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"plan\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":42}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );
    let byte_stream = Box::pin(futures::stream::iter(vec![Ok(Bytes::from_static(
        payload.as_bytes(),
    ))]));
    let stream_response = StreamResponse {
        status: StatusCode::OK,
        headers: HeaderMap::new(),
        bytes: byte_stream,
    };

    let mut response_stream = spawn_anthropic_response_stream(
        stream_response,
        Some(512),
        Duration::from_secs(5),
        /*telemetry*/ None,
        HashSet::new(),
    );

    let mut saw_sent = None;
    let mut saw_received = None;
    let mut saw_reasoning_delta = false;
    let mut saw_text_delta = false;
    let mut completed_output_tokens = None;

    while let Some(item) = response_stream.next().await {
        match item.expect("valid anthropic sse event") {
            ResponseEvent::RequestBytesSent(bytes) => saw_sent = Some(bytes),
            ResponseEvent::ResponseBytesReceived(bytes) => saw_received = Some(bytes),
            ResponseEvent::ReasoningSummaryDelta { delta, .. } if delta == "plan" => {
                saw_reasoning_delta = true;
            }
            ResponseEvent::OutputTextDelta(delta) if delta == "hello" => {
                saw_text_delta = true;
            }
            ResponseEvent::Completed { token_usage, .. } => {
                completed_output_tokens = token_usage.map(|usage| usage.output_tokens);
            }
            _ => {}
        }
    }

    assert_eq!(saw_sent, Some(512));
    assert_eq!(saw_received, Some(payload.len() as u64));
    assert!(saw_reasoning_delta);
    assert!(saw_text_delta);
    assert_eq!(completed_output_tokens, Some(42));
}
