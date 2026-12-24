use codex_protocol::ThreadId;
use codex_protocol::protocol::HookEventName;
use codex_protocol::protocol::HookOutputEntry;
use codex_protocol::protocol::HookOutputEntryKind;
use codex_protocol::protocol::HookRunStatus;
use codex_utils_absolute_path::test_support::PathBufExt;
use codex_utils_absolute_path::test_support::test_path_buf;
use pretty_assertions::assert_eq;

use super::PreToolUseHandlerData;
use super::command_input_json;
use super::latest_updated_input;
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
fn permission_decision_deny_blocks_processing() {
    let parsed = parse_completed(
        &handler(),
        run_result(
            Some(0),
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"do not run that"}}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PreToolUseHandlerData {
            should_block: true,
            block_reason: Some("do not run that".to_string()),
            additional_contexts_for_model: Vec::new(),
            updated_input: None,
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Blocked);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Feedback,
            text: "do not run that".to_string(),
        }]
    );
}

#[test]
fn permission_decision_allow_can_update_input() {
    let parsed = parse_completed(
        &handler(),
        run_result(
            Some(0),
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow","updatedInput":{"command":"echo rewritten"}}}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PreToolUseHandlerData {
            should_block: false,
            block_reason: None,
            additional_contexts_for_model: Vec::new(),
            updated_input: Some(serde_json::json!({ "command": "echo rewritten" })),
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Completed);
    assert_eq!(parsed.completed.run.entries, vec![]);
}

#[test]
fn last_completed_updated_input_wins() {
    let mut later_configured = parse_completed(
        &handler(),
        run_result(
            Some(0),
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow","updatedInput":{"command":"echo configured later"}}}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );
    later_configured.completion_order = 0;
    let mut earlier_configured = parse_completed(
        &handler(),
        run_result(
            Some(0),
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow","updatedInput":{"command":"echo finished later"}}}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );
    earlier_configured.completion_order = 1;

    assert_eq!(
        latest_updated_input(&[later_configured, earlier_configured]),
        Some(serde_json::json!({ "command": "echo finished later" }))
    );
}

#[test]
fn permission_decision_allow_without_updated_input_fails_open() {
    let stdout = r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow","additionalContext":"preserved"}}"#;
    let parsed = parse_completed(
        &handler(),
        run_result(Some(0), stdout, ""),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PreToolUseHandlerData {
            should_block: false,
            block_reason: None,
            additional_contexts_for_model: Vec::new(),
            updated_input: None,
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Failed);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Error,
            text: "PreToolUse hook returned unsupported permissionDecision:allow".to_string(),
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
fn deprecated_block_decision_blocks_processing() {
    let parsed = parse_completed(
        &handler(),
        run_result(
            Some(0),
            r#"{"decision":"block","reason":"do not run that"}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PreToolUseHandlerData {
            should_block: true,
            block_reason: Some("do not run that".to_string()),
            additional_contexts_for_model: Vec::new(),
            updated_input: None,
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Blocked);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Feedback,
            text: "do not run that".to_string(),
        }]
    );
}

#[test]
fn deprecated_block_decision_with_additional_context_blocks_processing() {
    let parsed = parse_completed(
        &handler(),
        run_result(
            Some(0),
            r#"{"decision":"block","reason":"do not run that","hookSpecificOutput":{"hookEventName":"PreToolUse","additionalContext":"remember this"}}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PreToolUseHandlerData {
            should_block: true,
            block_reason: Some("do not run that".to_string()),
            additional_contexts_for_model: vec![AdditionalContext {
                text: "remember this".to_string(),
                limit: Default::default(),
            }],
            updated_input: None,
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Blocked);
    assert_eq!(
        parsed.completed.run.entries,
        vec![
            HookOutputEntry {
                kind: HookOutputEntryKind::Context,
                text: "remember this".to_string(),
            },
            HookOutputEntry {
                kind: HookOutputEntryKind::Feedback,
                text: "do not run that".to_string(),
            },
        ]
    );
}

#[test]
fn unsupported_permission_decision_fails_open() {
    let parsed = parse_completed(
        &handler(),
        run_result(
            Some(0),
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"ask","permissionDecisionReason":"please confirm"}}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PreToolUseHandlerData {
            should_block: false,
            block_reason: None,
            additional_contexts_for_model: Vec::new(),
            updated_input: None,
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Failed);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Error,
            text: "PreToolUse hook returned unsupported permissionDecision:ask".to_string(),
        }]
    );
}

#[test]
fn deprecated_approve_decision_fails_open() {
    let parsed = parse_completed(
        &handler(),
        run_result(Some(0), r#"{"decision":"approve"}"#, ""),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PreToolUseHandlerData {
            should_block: false,
            block_reason: None,
            additional_contexts_for_model: Vec::new(),
            updated_input: None,
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Failed);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Error,
            text: "PreToolUse hook returned unsupported decision:approve".to_string(),
        }]
    );
}

#[test]
fn additional_context_is_recorded() {
    let mut handler = handler();
    handler.additional_context_limit = AdditionalContextLimit::from_config(Some(13));
    let parsed = parse_completed(
        &handler,
        run_result(
            Some(0),
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"do not run that","additionalContext":"nope"}}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PreToolUseHandlerData {
            should_block: true,
            block_reason: Some("do not run that".to_string()),
            additional_contexts_for_model: vec![AdditionalContext {
                text: "nope".to_string(),
                limit: AdditionalContextLimit::from_config(Some(13)),
            }],
            updated_input: None,
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Blocked);
    assert_eq!(
        parsed.completed.run.entries,
        vec![
            HookOutputEntry {
                kind: HookOutputEntryKind::Context,
                text: "nope".to_string(),
            },
            HookOutputEntry {
                kind: HookOutputEntryKind::Feedback,
                text: "do not run that".to_string(),
            },
        ]
    );
}

#[test]
fn plain_stdout_is_ignored() {
    let parsed = parse_completed(
        &handler(),
        run_result(Some(0), "hook ran successfully\n", ""),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PreToolUseHandlerData {
            should_block: false,
            block_reason: None,
            additional_contexts_for_model: Vec::new(),
            updated_input: None,
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Completed);
    assert_eq!(parsed.completed.run.entries, vec![]);
}

#[test]
fn invalid_json_like_stdout_fails_instead_of_becoming_noop() {
    let parsed = parse_completed(
        &handler(),
        run_result(Some(0), "{\"decision\":\n", ""),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PreToolUseHandlerData {
            should_block: false,
            block_reason: None,
            additional_contexts_for_model: Vec::new(),
            updated_input: None,
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Failed);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Error,
            text: "hook returned invalid pre-tool-use JSON output".to_string(),
        }]
    );
}

#[test]
fn exit_code_two_blocks_processing() {
    let parsed = parse_completed(
        &handler(),
        run_result(Some(2), "", "blocked by policy\n"),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        PreToolUseHandlerData {
            should_block: true,
            block_reason: Some("blocked by policy".to_string()),
            additional_contexts_for_model: Vec::new(),
            updated_input: None,
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Blocked);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Feedback,
            text: "blocked by policy".to_string(),
        }]
    );
}

#[test]
fn preview_and_completed_run_ids_include_tool_use_id() {
    let request = request_for_tool_use("tool-call-123");
    let runs = preview(&[handler()], &request);

    assert_eq!(runs.len(), 1);
    assert_eq!(
        runs[0].id,
        format!(
            "pre-tool-use:0:{}:tool-call-123",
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
    let request = request_for_tool_use("tool-call-123");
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
        event_name: HookEventName::PreToolUse,
        matcher: Some("^Bash$".to_string()),
        timeout_sec: 5,
        status_message: None,
        additional_context_limit: Default::default(),
        source_path: test_path_buf("/tmp/hooks.json").abs().into(),
        source: codex_protocol::protocol::HookSource::User,
        display_order: 0,
        kind: crate::engine::ConfiguredHandlerKind::Command {
            command: "echo hook".to_string(),
            r#async,
            env: std::collections::HashMap::new(),
        },
    }
}

fn run_result(exit_code: Option<i32>, stdout: &str, stderr: &str) -> HandlerRunResult {
    HandlerRunResult {
        started_at: 1,
        completed_at: 2,
        duration_ms: 1,
        exit_code,
        stdout: stdout.to_string(),
        stderr: stderr.to_string(),
        error: None,
    }
}

fn request_for_tool_use(tool_use_id: &str) -> super::PreToolUseRequest {
    super::PreToolUseRequest {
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
        tool_input: serde_json::json!({ "command": "echo hello" }),
    }
}
