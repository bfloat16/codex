use codex_protocol::protocol::HookEventName;
use codex_protocol::protocol::HookOutputEntry;
use codex_protocol::protocol::HookOutputEntryKind;
use codex_protocol::protocol::HookRunStatus;
use codex_utils_absolute_path::test_support::PathBufExt;
use codex_utils_absolute_path::test_support::test_path_buf;
use pretty_assertions::assert_eq;

use super::UserPromptSubmitHandlerData;
use super::parse_completed;
use crate::engine::ConfiguredHandler;
use crate::engine::HandlerRunResult;
use crate::output_spill::AdditionalContext;

#[test]
fn continue_false_preserves_context_for_later_turns() {
    let parsed = parse_completed(
        &handler(),
        run_result(
            Some(0),
            r#"{"continue":false,"stopReason":"pause","hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"do not inject"}}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        UserPromptSubmitHandlerData {
            should_stop: true,
            stop_reason: Some("pause".to_string()),
            additional_contexts_for_model: vec![AdditionalContext {
                text: "do not inject".to_string(),
                limit: Default::default(),
            }],
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Stopped);
    assert_eq!(
        parsed.completed.run.entries,
        vec![
            HookOutputEntry {
                kind: HookOutputEntryKind::Context,
                text: "do not inject".to_string(),
            },
            HookOutputEntry {
                kind: HookOutputEntryKind::Stop,
                text: "pause".to_string(),
            },
        ]
    );
}

#[test]
fn claude_block_decision_blocks_processing() {
    let parsed = parse_completed(
        &handler(),
        run_result(
            Some(0),
            r#"{"decision":"block","reason":"slow down","hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"do not inject"}}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        UserPromptSubmitHandlerData {
            should_stop: true,
            stop_reason: Some("slow down".to_string()),
            additional_contexts_for_model: vec![AdditionalContext {
                text: "do not inject".to_string(),
                limit: Default::default(),
            }],
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Blocked);
    assert_eq!(
        parsed.completed.run.entries,
        vec![
            HookOutputEntry {
                kind: HookOutputEntryKind::Context,
                text: "do not inject".to_string(),
            },
            HookOutputEntry {
                kind: HookOutputEntryKind::Feedback,
                text: "slow down".to_string(),
            },
        ]
    );
}

#[test]
fn claude_block_decision_requires_reason() {
    let stdout = r#"{"decision":"block","hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"do not inject"}}"#;
    let parsed = parse_completed(
        &handler(),
        run_result(Some(0), stdout, ""),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        UserPromptSubmitHandlerData {
            should_stop: false,
            stop_reason: None,
            additional_contexts_for_model: Vec::new(),
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Failed);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Error,
            text: "UserPromptSubmit hook returned decision:block without a non-empty reason"
                .to_string(),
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
            text: "do not inject".to_string(),
        }],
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
        UserPromptSubmitHandlerData {
            should_stop: true,
            stop_reason: Some("blocked by policy".to_string()),
            additional_contexts_for_model: Vec::new(),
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

    let async_handler = handler_with_async(/*async*/ true);
    let parsed = parse_completed(
        &async_handler,
        run_result(Some(2), "", "blocked by policy\n"),
        Some("turn-1".to_string()),
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Failed);
    assert!(!parsed.data.should_stop);
}

fn handler() -> ConfiguredHandler {
    handler_with_async(/*async*/ false)
}

fn handler_with_async(r#async: bool) -> ConfiguredHandler {
    ConfiguredHandler {
        builtin: false,
        event_name: HookEventName::UserPromptSubmit,
        matcher: None,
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
