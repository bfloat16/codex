use super::*;

#[test]
fn suppresses_only_noncanonical_dispatch_boundaries() {
    assert!(suppresses_tool_dispatch_trace(&invocation(
        "exec",
        /*tool_namespace*/ None,
        ToolDispatchRequester::Model {
            model_visible_call_id: "call-exec".to_string(),
        },
        ToolDispatchPayload::Custom {
            input: "1 + 1".to_string(),
        },
    )));
    assert!(!suppresses_tool_dispatch_trace(&invocation(
        "custom_tool",
        /*tool_namespace*/ None,
        ToolDispatchRequester::Model {
            model_visible_call_id: "call-custom".to_string(),
        },
        ToolDispatchPayload::Custom {
            input: "payload".to_string(),
        },
    )));
    assert!(!suppresses_tool_dispatch_trace(&invocation(
        "exec",
        Some("mcp__server".to_string()),
        ToolDispatchRequester::Model {
            model_visible_call_id: "call-namespaced".to_string(),
        },
        ToolDispatchPayload::Custom {
            input: "payload".to_string(),
        },
    )));
}

#[test]
fn classifies_interrupt_agent_as_close_agent() {
    assert_eq!(
        dispatched_tool_kind(
            "interrupt_agent",
            &ToolDispatchPayload::Function {
                arguments: r#"{"target":"/root/child"}"#.to_string(),
            },
        ),
        ToolCallKind::CloseAgent
    );
}

#[test]
fn classifies_imagegen_as_image_generation() {
    assert_eq!(
        dispatched_tool_kind(
            "imagegen",
            &ToolDispatchPayload::Function {
                arguments: String::new(),
            },
        ),
        ToolCallKind::ImageGeneration
    );
}

fn invocation(
    tool_name: &str,
    tool_namespace: Option<String>,
    requester: ToolDispatchRequester,
    payload: ToolDispatchPayload,
) -> ToolDispatchInvocation {
    ToolDispatchInvocation {
        thread_id: "thread-1".to_string(),
        codex_turn_id: "turn-1".to_string(),
        tool_call_id: "tool-call-1".to_string(),
        tool_name: tool_name.to_string(),
        tool_namespace,
        requester,
        payload,
    }
}
