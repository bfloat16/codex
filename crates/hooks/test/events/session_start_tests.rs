use codex_protocol::protocol::HookEventName;
use codex_protocol::protocol::HookOutputEntry;
use codex_protocol::protocol::HookOutputEntryKind;
use codex_protocol::protocol::HookRunStatus;
use codex_utils_absolute_path::test_support::PathBufExt;
use codex_utils_absolute_path::test_support::test_path_buf;
use pretty_assertions::assert_eq;

use super::SessionStartHandlerData;
use super::parse_completed;
use crate::engine::ConfiguredHandler;
use crate::engine::HandlerRunResult;
use crate::output_spill::AdditionalContext;
use crate::output_spill::AdditionalContextLimit;

#[test]
fn plain_stdout_becomes_model_context() {
    let mut handler = handler();
    handler.additional_context_limit = AdditionalContextLimit::from_config(Some(7));
    let parsed = parse_completed(
        &handler,
        run_result(Some(0), "hello from hook\n", ""),
        /*turn_id*/ None,
    );

    assert_eq!(
        parsed.data,
        SessionStartHandlerData {
            should_stop: false,
            stop_reason: None,
            additional_contexts_for_model: vec![AdditionalContext {
                text: "hello from hook".to_string(),
                limit: AdditionalContextLimit::from_config(Some(7)),
            }],
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Completed);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Context,
            text: "hello from hook".to_string(),
        }]
    );
}

#[test]
fn continue_false_preserves_context_for_later_turns() {
    let parsed = parse_completed(
        &handler(),
        run_result(
            Some(0),
            r#"{"continue":false,"stopReason":"pause","hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"do not inject"}}"#,
            "",
        ),
        /*turn_id*/ None,
    );

    assert_eq!(
        parsed.data,
        SessionStartHandlerData {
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
fn invalid_json_like_stdout_fails_instead_of_becoming_model_context() {
    let parsed = parse_completed(
        &handler(),
        run_result(
            Some(0),
            r#"{"hookSpecificOutput":{"hookEventName":"SessionStart""#,
            "",
        ),
        /*turn_id*/ None,
    );

    assert_eq!(
        parsed.data,
        SessionStartHandlerData {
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
            text: "hook returned invalid session start JSON output".to_string(),
        }]
    );
}

#[test]
fn subagent_start_plain_stdout_becomes_model_context() {
    let mut handler = handler_for(HookEventName::SubagentStart);
    handler.additional_context_limit = AdditionalContextLimit::from_config(Some(4_096));
    let parsed = parse_completed(
        &handler,
        run_result(Some(0), "hello from subagent hook\n", ""),
        /*turn_id*/ Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        SessionStartHandlerData {
            should_stop: false,
            stop_reason: None,
            additional_contexts_for_model: vec![AdditionalContext {
                text: "hello from subagent hook".to_string(),
                limit: AdditionalContextLimit::from_config(Some(4_096)),
            }],
        }
    );
    assert_eq!(parsed.completed.turn_id.as_deref(), Some("turn-1"));
    assert_eq!(parsed.completed.run.status, HookRunStatus::Completed);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Context,
            text: "hello from subagent hook".to_string(),
        }]
    );
}

#[test]
fn subagent_start_continue_false_is_ignored() {
    let parsed = parse_completed(
        &handler_for(HookEventName::SubagentStart),
        run_result(
            Some(0),
            r#"{"continue":false,"stopReason":"skip child","hookSpecificOutput":{"hookEventName":"SubagentStart","additionalContext":"child context"}}"#,
            "",
        ),
        /*turn_id*/ Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        SessionStartHandlerData {
            should_stop: false,
            stop_reason: None,
            additional_contexts_for_model: vec![AdditionalContext {
                text: "child context".to_string(),
                limit: Default::default(),
            }],
        }
    );
    assert_eq!(parsed.completed.turn_id.as_deref(), Some("turn-1"));
    assert_eq!(parsed.completed.run.status, HookRunStatus::Completed);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Context,
            text: "child context".to_string(),
        }]
    );
}

fn handler() -> ConfiguredHandler {
    handler_for(HookEventName::SessionStart)
}

fn handler_for(event_name: HookEventName) -> ConfiguredHandler {
    ConfiguredHandler {
        builtin: false,
        event_name,
        matcher: None,
        timeout_sec: 600,
        status_message: None,
        additional_context_limit: Default::default(),
        source_path: test_path_buf("/tmp/hooks.json").abs().into(),
        source: codex_protocol::protocol::HookSource::User,
        display_order: 0,
        kind: crate::engine::ConfiguredHandlerKind::Command {
            command: "echo hook".to_string(),
            r#async: false,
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
