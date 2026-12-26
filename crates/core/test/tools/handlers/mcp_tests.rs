use super::*;
use crate::session::step_context::StepContext;
use crate::session::tests::make_session_and_context;
use crate::tools::context::ToolCallSource;
use crate::tools::hook_names::HookToolName;
use crate::tools::registry::PostToolUsePayload;
use crate::tools::registry::PreToolUsePayload;
use crate::turn_diff_tracker::TurnDiffTracker;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::time::Duration;
use tokio::sync::Mutex;

#[tokio::test]
async fn mcp_pre_tool_use_payload_uses_prefixed_tool_name_and_raw_args() {
    let payload = ToolPayload::Function {
        arguments: json!({
            "entities": [{
                "name": "Ada",
                "entityType": "person"
            }]
        })
        .to_string(),
    };
    let (session, turn) = make_session_and_context().await;
    let turn = Arc::new(turn);
    let handler = McpHandler::new(tool_info("memory", "memory", "create_entities"))
        .expect("MCP tool spec should build");
    assert_eq!(
        handler.pre_tool_use_payload(&ToolInvocation {
            session: session.into(),
            step_context: StepContext::for_test(Arc::clone(&turn)),
            turn,
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(Mutex::new(TurnDiffTracker::new())),
            call_id: "call-mcp-pre".to_string(),
            tool_name: codex_tools::ToolName::namespaced("memory", "create_entities"),
            source: ToolCallSource::Direct,
            payload,
        }),
        Some(PreToolUsePayload {
            tool_name: HookToolName::new("mcp__memory__create_entities"),
            tool_input: json!({
                "entities": [{
                    "name": "Ada",
                    "entityType": "person"
                }]
            }),
        })
    );
}

#[tokio::test]
async fn mcp_pre_tool_use_payload_keeps_builtin_like_tool_names_namespaced() {
    let payload = ToolPayload::Function {
        arguments: json!({ "message": "hello" }).to_string(),
    };
    let (session, turn) = make_session_and_context().await;
    let turn = Arc::new(turn);
    let handler = McpHandler::new(tool_info("foo", "mcp__foo", "exec_command"))
        .expect("MCP tool spec should build");

    assert_eq!(
        handler.pre_tool_use_payload(&ToolInvocation {
            session: session.into(),
            step_context: StepContext::for_test(Arc::clone(&turn)),
            turn,
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(Mutex::new(TurnDiffTracker::new())),
            call_id: "call-mcp-pre-builtin-like".to_string(),
            tool_name: codex_tools::ToolName::namespaced("mcp__foo", "exec_command"),
            source: ToolCallSource::Direct,
            payload,
        }),
        Some(PreToolUsePayload {
            tool_name: HookToolName::new("mcp__foo__exec_command"),
            tool_input: json!({ "message": "hello" }),
        })
    );
}

#[tokio::test]
async fn mcp_updated_input_rewrites_builtin_like_tool_names_as_mcp() {
    let payload = ToolPayload::Function {
        arguments: json!({ "message": "hello" }).to_string(),
    };
    let (session, turn) = make_session_and_context().await;
    let turn = Arc::new(turn);
    let handler = McpHandler::new(tool_info("foo", "mcp__foo", "exec_command"))
        .expect("MCP tool spec should build");

    let invocation = handler
        .with_updated_hook_input(
            ToolInvocation {
                session: session.into(),
                step_context: StepContext::for_test(Arc::clone(&turn)),
                turn,
                cancellation_token: tokio_util::sync::CancellationToken::new(),
                tracker: Arc::new(Mutex::new(TurnDiffTracker::new())),
                call_id: "call-mcp-rewrite-builtin-like".to_string(),
                tool_name: codex_tools::ToolName::namespaced("mcp__foo", "exec_command"),
                source: ToolCallSource::Direct,
                payload,
            },
            json!({ "message": "rewritten" }),
        )
        .expect("MCP rewrite should succeed");

    let ToolPayload::Function { arguments } = invocation.payload else {
        panic!("builtin-like MCP tool should stay function-shaped");
    };
    assert_eq!(arguments, json!({ "message": "rewritten" }).to_string());
}

#[tokio::test]
async fn mcp_post_tool_use_payload_uses_prefixed_tool_name_args_and_result() {
    let payload = ToolPayload::Function {
        arguments: json!({ "path": "/tmp/notes.txt" }).to_string(),
    };
    let output = McpToolOutput {
        result: codex_protocol::mcp::CallToolResult {
            content: vec![json!({
                "type": "text",
                "text": "notes"
            })],
            structured_content: Some(json!({ "bytes": 5 })),
            is_error: None,
            meta: None,
        },
        tool_input: json!({
            "path": {
                "file_id": "file_123"
            }
        }),
        wall_time: Duration::from_millis(42),
        original_image_detail_supported: true,
        truncation_policy: codex_utils_output_truncation::TruncationPolicy::Bytes(1024),
        persisted_output: None,
    };
    let (session, turn) = make_session_and_context().await;
    let turn = Arc::new(turn);
    let handler = McpHandler::new(tool_info("filesystem", "filesystem", "read_file"))
        .expect("MCP tool spec should build");
    let invocation = ToolInvocation {
        session: session.into(),
        step_context: StepContext::for_test(Arc::clone(&turn)),
        turn,
        cancellation_token: tokio_util::sync::CancellationToken::new(),
        tracker: Arc::new(Mutex::new(TurnDiffTracker::new())),
        call_id: "call-mcp-post".to_string(),
        tool_name: codex_tools::ToolName::namespaced("filesystem", "read_file"),
        source: ToolCallSource::Direct,
        payload,
    };
    assert_eq!(
        handler.post_tool_use_payload(&invocation, &output),
        Some(PostToolUsePayload {
            tool_name: HookToolName::new("mcp__filesystem__read_file"),
            tool_use_id: "call-mcp-post".to_string(),
            tool_input: json!({
                "path": {
                    "file_id": "file_123"
                }
            }),
            tool_response: json!({
                "content": [{
                    "type": "text",
                    "text": "notes"
                }],
                "structuredContent": { "bytes": 5 }
            }),
        })
    );
}

#[test]
fn mcp_read_only_hint_supports_parallel_calls_without_server_opt_in() {
    let mut read_only_info = tool_info("foo", "mcp__foo__", "read");
    read_only_info.tool.annotations = Some(rmcp::model::ToolAnnotations::new().read_only(true));

    assert!(
        McpHandler::new(read_only_info)
            .expect("MCP tool spec should build")
            .supports_parallel_tool_calls()
    );
}

#[test]
fn mcp_parallel_calls_default_on_with_explicit_writable_opt_out() {
    let missing_hint_info = tool_info("foo", "mcp__foo__", "unannotated");
    assert!(
        McpHandler::new(missing_hint_info)
            .expect("MCP tool spec should build")
            .supports_parallel_tool_calls()
    );

    let mut writable_info = tool_info("foo", "mcp__foo__", "write");
    writable_info.tool.annotations = Some(rmcp::model::ToolAnnotations::new().read_only(false));
    assert!(
        !McpHandler::new(writable_info)
            .expect("MCP tool spec should build")
            .supports_parallel_tool_calls()
    );

    let mut server_opt_in_info = tool_info("foo", "mcp__foo__", "server_opt_in");
    server_opt_in_info.supports_parallel_tool_calls = true;
    assert!(
        McpHandler::new(server_opt_in_info)
            .expect("MCP tool spec should build")
            .supports_parallel_tool_calls()
    );
}

fn tool_info(server_name: &str, callable_namespace: &str, tool_name: &str) -> ToolInfo {
    ToolInfo {
        server_name: server_name.to_string(),
        supports_parallel_tool_calls: false,
        server_origin: None,
        callable_name: tool_name.to_string(),
        callable_namespace: callable_namespace.to_string(),
        namespace_description: None,
        tool: rmcp::model::Tool::new_with_raw(
            tool_name.to_string(),
            None,
            Arc::new(rmcp::model::object(serde_json::json!({
                "type": "object",
            }))),
        ),
        openai_file_input_optional_fields: Default::default(),
        connector_id: None,
        connector_name: None,
        plugin_display_names: Vec::new(),
    }
}
