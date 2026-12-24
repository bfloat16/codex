use codex_protocol::ThreadId;
use codex_protocol::protocol::HookEventName;
use codex_protocol::protocol::HookOutputEntry;
use codex_protocol::protocol::HookOutputEntryKind;
use codex_protocol::protocol::HookRunStatus;
use codex_utils_absolute_path::test_support::PathBufExt;
use codex_utils_absolute_path::test_support::test_path_buf;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::PostToolUseHandlerData;
use super::command_input_json;
use super::parse_completed;
use super::preview;
use crate::engine::ConfiguredHandler;
use crate::engine::HandlerRunResult;
use crate::events::common;
use crate::output_spill::AdditionalContext;
use crate::output_spill::AdditionalContextLimit;

#[test]
fn command_input_uses_request_tool_name() {
    let mut request = request_for_tool_use("call-apply-patch");
    request.tool_name = "apply_patch".to_string();

    let input_json = command_input_json(&request).expect("serialize command input");
    let input: serde_json::Value = serde_json::from_str(&input_json).expect("parse command input");

    assert_eq!(input["tool_name"], "apply_patch");
}

#[test]
fn block_decision_stops_normal_processing() {
    let parsed = parse_completed(
        &handler(),
        run_result(
            Some(0),
            r#"{"decision":"block","reason":"bash output looked sketchy"}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PostToolUseHandlerData {
            should_block: true,
            additional_contexts_for_model: Vec::new(),
            feedback_messages_for_model: vec!["bash output looked sketchy".to_string()],
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Blocked);
}

#[test]
fn additional_context_is_recorded() {
    let mut handler = handler();
    handler.additional_context_limit = AdditionalContextLimit::from_config(Some(17));
    let parsed = parse_completed(
        &handler,
        run_result(
            Some(0),
            r#"{"hookSpecificOutput":{"hookEventName":"PostToolUse","additionalContext":"Remember the bash cleanup note."}}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PostToolUseHandlerData {
            should_block: false,
            additional_contexts_for_model: vec![AdditionalContext {
                text: "Remember the bash cleanup note.".to_string(),
                limit: AdditionalContextLimit::from_config(Some(17)),
            }],
            feedback_messages_for_model: Vec::new(),
        }
    );
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Context,
            text: "Remember the bash cleanup note.".to_string(),
        }]
    );
}

#[test]
fn unsupported_updated_mcp_tool_output_fails_open() {
    let stdout = r#"{"hookSpecificOutput":{"hookEventName":"PostToolUse","updatedMCPToolOutput":{"ok":true},"additionalContext":"preserved"}}"#;
    let parsed = parse_completed(
        &handler(),
        run_result(Some(0), stdout, ""),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PostToolUseHandlerData {
            should_block: false,
            additional_contexts_for_model: Vec::new(),
            feedback_messages_for_model: Vec::new(),
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Failed);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Error,
            text: "PostToolUse hook returned unsupported updatedMCPToolOutput".to_string(),
        }]
    );

    let async_handler = handler_with_async(/*async*/ true);
    let parsed = parse_completed(
        &async_handler,
        run_result(Some(0), stdout, ""),
        Some("turn-1".to_string()),
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Completed);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Context,
            text: "preserved".to_string(),
        }],
    );
}

#[test]
fn exit_two_blocks_with_feedback() {
    let parsed = parse_completed(
        &handler(),
        run_result(Some(2), "", "post hook says pause"),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PostToolUseHandlerData {
            should_block: true,
            additional_contexts_for_model: Vec::new(),
            feedback_messages_for_model: vec!["post hook says pause".to_string()],
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Blocked);
}

#[test]
fn continue_false_stops_with_reason() {
    let parsed = parse_completed(
        &handler(),
        run_result(
            Some(0),
            r#"{"continue":false,"stopReason":"halt after bash output","reason":"post-tool hook says stop"}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PostToolUseHandlerData {
            should_block: false,
            additional_contexts_for_model: Vec::new(),
            feedback_messages_for_model: vec!["post-tool hook says stop".to_string()],
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Stopped);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Stop,
            text: "halt after bash output".to_string(),
        }]
    );
}

#[test]
fn continue_false_without_reason_synthesizes_feedback() {
    let parsed = parse_completed(
        &handler(),
        run_result(Some(0), r#"{"continue":false}"#, ""),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PostToolUseHandlerData {
            should_block: false,
            additional_contexts_for_model: Vec::new(),
            feedback_messages_for_model: vec!["PostToolUse hook stopped execution".to_string()],
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Stopped);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Stop,
            text: "PostToolUse hook stopped execution".to_string(),
        }]
    );
}

#[test]
fn plain_stdout_is_ignored_for_post_tool_use() {
    let parsed = parse_completed(
        &handler(),
        run_result(Some(0), "plain text only", ""),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PostToolUseHandlerData {
            should_block: false,
            additional_contexts_for_model: Vec::new(),
            feedback_messages_for_model: Vec::new(),
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Completed);
    assert_eq!(parsed.completed.run.entries, Vec::<HookOutputEntry>::new());
}

#[test]
fn preview_and_completed_run_ids_include_tool_use_id() {
    let request = request_for_tool_use("tool-call-456");
    let runs = preview(&[handler()], &request);

    assert_eq!(runs.len(), 1);
    assert_eq!(
        runs[0].id,
        format!(
            "post-tool-use:0:{}:tool-call-456",
            test_path_buf("/tmp/hooks.json").display()
        )
    );

    let parsed = parse_completed(
        &handler(),
        run_result(Some(0), "", ""),
        Some("turn-1".to_string()),
    );
    let completed = common::hook_completed_for_tool_use(parsed.completed, &request.tool_use_id);

    assert_eq!(completed.run.id, runs[0].id);
}

#[test]
fn serialization_failure_run_ids_include_tool_use_id() {
    let request = request_for_tool_use("tool-call-456");
    let runs = preview(&[handler()], &request);

    let completed = common::serialization_failure_hook_events_for_tool_use(
        vec![handler()],
        Some(request.turn_id.clone()),
        "serialize failed".into(),
        &request.tool_use_id,
    );

    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].run.id, runs[0].id);
}

fn handler() -> ConfiguredHandler {
    handler_with_async(/*async*/ false)
}

fn handler_with_async(r#async: bool) -> ConfiguredHandler {
    ConfiguredHandler {
        builtin: false,
        event_name: HookEventName::PostToolUse,
        matcher: Some("^Bash$".to_string()),
        timeout_sec: 5,
        status_message: Some("running post tool use hook".to_string()),
        additional_context_limit: Default::default(),
        source_path: test_path_buf("/tmp/hooks.json").abs().into(),
        source: codex_protocol::protocol::HookSource::User,
        display_order: 0,
        kind: crate::engine::ConfiguredHandlerKind::Command {
            command: "python3 post_tool_use_hook.py".to_string(),
            r#async,
            env: std::collections::HashMap::new(),
        },
    }
}

fn run_result(exit_code: Option<i32>, stdout: &str, stderr: &str) -> HandlerRunResult {
    HandlerRunResult {
        started_at: 1_700_000_000,
        completed_at: 1_700_000_001,
        duration_ms: 12,
        exit_code,
        stdout: stdout.to_string(),
        stderr: stderr.to_string(),
        error: None,
    }
}

fn request_for_tool_use(tool_use_id: &str) -> super::PostToolUseRequest {
    super::PostToolUseRequest {
        session_id: ThreadId::new(),
        turn_id: "turn-1".to_string(),
        subagent: None,
        cwd: test_path_buf("/tmp").abs(),
        transcript_path: None,
        model: "gpt-test".to_string(),
        permission_mode: "default".to_string(),
        tool_name: "Bash".to_string(),
        matcher_aliases: Vec::new(),
        tool_use_id: tool_use_id.to_string(),
        tool_input: json!({ "command": "echo hello" }),
        tool_response: json!({"ok": true}),
    }
}
