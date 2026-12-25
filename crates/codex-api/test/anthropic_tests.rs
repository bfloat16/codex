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

    let built = build_anthropic_messages_request(&request);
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
