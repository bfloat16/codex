use super::ThreadMetadata;
use super::ThreadRow;
use chrono::DateTime;
use chrono::Utc;
use codex_protocol::SanitizedGitUrl;
use codex_protocol::ThreadId;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::ThreadHistoryMode;
use pretty_assertions::assert_eq;
use std::path::PathBuf;

fn thread_row(reasoning_effort: Option<&str>) -> ThreadRow {
    ThreadRow {
        originator: None,
        id: "00000000-0000-0000-0000-000000000123".to_string(),
        rollout_path: "/tmp/rollout-123.jsonl".to_string(),
        created_at: 1_700_000_000,
        updated_at: 1_700_000_100,
        recency_at: 1_700_000_100,
        source: "cli".to_string(),
        history_mode: "legacy".to_string(),
        thread_source: None,
        agent_nickname: None,
        agent_role: None,
        agent_path: None,
        model_provider: "openai".to_string(),
        model: Some("gpt-5".to_string()),
        reasoning_effort: reasoning_effort.map(str::to_string),
        cwd: "/tmp/workspace".to_string(),
        cli_version: "0.0.0".to_string(),
        title: String::new(),
        name: None,
        preview: String::new(),
        sandbox_policy: "read-only".to_string(),
        approval_mode: "on-request".to_string(),
        tokens_used: 1,
        first_user_message: String::new(),
        archived_at: None,
        section: None,
        section_name: None,
        section_appearance: None,
        section_position: None,
        section_entered_at_ms: None,
        project_id: None,
        daybreak_enabled: None,
        git_sha: None,
        git_branch: None,
        git_origin_url: None,
    }
}

fn expected_thread_metadata(reasoning_effort: Option<ReasoningEffort>) -> ThreadMetadata {
    ThreadMetadata {
        originator: None,
        id: ThreadId::from_string("00000000-0000-0000-0000-000000000123").expect("valid thread id"),
        rollout_path: PathBuf::from("/tmp/rollout-123.jsonl"),
        created_at: DateTime::<Utc>::from_timestamp(1_700_000_000, 0).expect("timestamp"),
        updated_at: DateTime::<Utc>::from_timestamp(1_700_000_100, 0).expect("timestamp"),
        recency_at: DateTime::<Utc>::from_timestamp(1_700_000_100, 0).expect("timestamp"),
        source: "cli".to_string(),
        history_mode: ThreadHistoryMode::Legacy,
        thread_source: None,
        agent_nickname: None,
        agent_role: None,
        agent_path: None,
        model_provider: "openai".to_string(),
        model: Some("gpt-5".to_string()),
        reasoning_effort,
        cwd: PathBuf::from("/tmp/workspace"),
        cli_version: "0.0.0".to_string(),
        title: String::new(),
        name: None,
        preview: None,
        sandbox_policy: "read-only".to_string(),
        approval_mode: "on-request".to_string(),
        tokens_used: 1,
        first_user_message: None,
        archived_at: None,
        section: None,
        section_position: None,
        section_entered_at: None,
        project_id: None,
        daybreak_enabled: None,
        git_sha: None,
        git_branch: None,
        git_origin_url: None,
    }
}

#[test]
fn thread_row_parses_reasoning_effort() {
    let metadata =
        ThreadMetadata::try_from(thread_row(Some("high"))).expect("thread metadata should parse");

    assert_eq!(
        metadata,
        expected_thread_metadata(Some(ReasoningEffort::High))
    );
}

#[test]
fn thread_row_preserves_model_defined_reasoning_effort_values() {
    let metadata =
        ThreadMetadata::try_from(thread_row(Some("future"))).expect("thread metadata should parse");

    assert_eq!(
        metadata,
        expected_thread_metadata(Some(ReasoningEffort::Custom("future".to_string())))
    );
}

#[test]
fn thread_row_rejects_unknown_history_mode() {
    let mut row = thread_row(/*reasoning_effort*/ None);
    row.history_mode = "future".to_string();

    assert!(ThreadMetadata::try_from(row).is_err());
}

#[test]
fn paginated_rollout_git_info_keeps_rollout_values_until_sqlite_mode_is_paginated() {
    let mut reconciled = expected_thread_metadata(/*reasoning_effort*/ None);
    reconciled.history_mode = ThreadHistoryMode::Paginated;
    reconciled.git_sha = Some("rollout-sha".to_string());
    reconciled.git_branch = Some("rollout-branch".to_string());
    reconciled.git_origin_url = Some(
        SanitizedGitUrl::try_from("https://example.com/rollout-origin")
            .expect("valid git remote URL"),
    );
    let existing = expected_thread_metadata(/*reasoning_effort*/ None);
    let expected = reconciled.clone();

    reconciled.prefer_existing_git_info(&existing);

    assert_eq!(reconciled, expected);
}
