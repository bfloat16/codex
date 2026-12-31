use super::*;
use crate::agent::worktree::RetainedWorktree;
use crate::context::BackgroundTaskNotification;
use codex_protocol::items::CommandExecutionItem;
use codex_protocol::items::CommandExecutionStatus;
use codex_protocol::protocol::AgentMessageEvent;
use codex_protocol::protocol::ExecCommandBeginEvent;
use codex_protocol::protocol::ExecCommandSource;
use codex_protocol::protocol::ItemStartedEvent;
use codex_protocol::protocol::TokenCountEvent;
use codex_protocol::protocol::TokenUsage;
use codex_protocol::protocol::TokenUsageInfo;
use codex_utils_path_uri::PathUri;
use pretty_assertions::assert_eq;

fn base_snapshot(agent_id: ThreadId) -> SubagentTaskSnapshot {
    SubagentTaskSnapshot {
        agent_id,
        tool_call_id: "call-1".to_string(),
        agent_type: "Explore".to_string(),
        name: Some("repo-scout".to_string()),
        description: "Inspect repository".to_string(),
        prompt: "Find all handlers".to_string(),
        model: Some("gpt-5.4-mini".to_string()),
        status: SubagentTaskStatus::Running,
        is_backgrounded: false,
        started_at_ms: 1_000,
        ended_at_ms: None,
        tool_use_count: 0,
        total_tokens: 0,
        last_activity: None,
        recent_activities: Vec::new(),
        result_preview: None,
        error: None,
        worktree_path: None,
        worktree_branch: None,
        output_file: None,
    }
}

#[test]
fn progress_tracker_deduplicates_item_and_legacy_begin_events_and_caps_recent_activities() {
    let mut tracker = SubagentProgressTracker::default();
    let thread_id = ThreadId::new();
    let cwd: PathUri = "file:///workspace".parse().expect("valid uri");

    // ItemStarted + ExecCommandBegin with the same call id must only count once.
    assert!(
        tracker.observe_event(&EventMsg::ItemStarted(ItemStartedEvent {
            thread_id,
            turn_id: "turn-1".to_string(),
            item: TurnItem::CommandExecution(CommandExecutionItem {
                id: "cmd-1".to_string(),
                plugin_id: None,
                script_path: None,
                process_id: None,
                command: vec!["rg".to_string(), "foo".to_string()],
                cwd: cwd.clone(),
                parsed_cmd: Vec::new(),
                source: ExecCommandSource::Agent,
                interaction_input: None,
                status: CommandExecutionStatus::InProgress,
                stdout: None,
                stderr: None,
                aggregated_output: None,
                exit_code: None,
                duration: None,
                formatted_output: None,
            }),
            started_at_ms: 10,
        }))
    );
    assert!(
        !tracker.observe_event(&EventMsg::ExecCommandBegin(ExecCommandBeginEvent {
            call_id: "cmd-1".to_string(),
            plugin_id: None,
            script_path: None,
            process_id: None,
            turn_id: "turn-1".to_string(),
            started_at_ms: 10,
            command: vec!["rg".to_string(), "foo".to_string()],
            cwd: cwd.clone(),
            parsed_cmd: Vec::new(),
            source: ExecCommandSource::Agent,
            interaction_input: None,
        }))
    );
    assert_eq!(tracker.tool_use_count, 1);

    // Push 6 more distinct commands and verify recent_activities stays capped at 5.
    for idx in 2..=7 {
        assert!(
            tracker.observe_event(&EventMsg::ExecCommandBegin(ExecCommandBeginEvent {
                call_id: format!("cmd-{idx}"),
                plugin_id: None,
                script_path: None,
                process_id: None,
                turn_id: "turn-1".to_string(),
                started_at_ms: idx * 10,
                command: vec!["echo".to_string(), idx.to_string()],
                cwd: cwd.clone(),
                parsed_cmd: Vec::new(),
                source: ExecCommandSource::Agent,
                interaction_input: None,
            }))
        );
    }
    assert_eq!(tracker.tool_use_count, 7);
    assert_eq!(
        tracker.recent_activities(),
        vec![
            "Shell: echo 3".to_string(),
            "Shell: echo 4".to_string(),
            "Shell: echo 5".to_string(),
            "Shell: echo 6".to_string(),
            "Shell: echo 7".to_string(),
        ]
    );
    assert_eq!(tracker.last_activity().as_deref(), Some("Shell: echo 7"));

    // Token usage & assistant message tracking: uses `last_token_usage` (latest API response)
    // so multi-step tool loops report current context + output instead of N× cumulative input.
    assert!(
        tracker.observe_event(&EventMsg::TokenCount(TokenCountEvent {
            info: Some(TokenUsageInfo {
                total_token_usage: TokenUsage {
                    input_tokens: 1_000,
                    cached_input_tokens: 200,
                    output_tokens: 300,
                    reasoning_output_tokens: 0,
                    total_tokens: 1_300,
                    ..Default::default()
                },
                last_token_usage: TokenUsage {
                    input_tokens: 1_000,
                    cached_input_tokens: 200,
                    output_tokens: 300,
                    reasoning_output_tokens: 0,
                    total_tokens: 1_300,
                    ..Default::default()
                },
                model_context_window: None,
            }),
            rate_limits: None,
        }))
    );
    assert_eq!(tracker.total_tokens(), 1_300);

    // Second API call in the same turn: cumulative total_token_usage.input_tokens is 2,500,
    // but latest single-call footprint is 1,500 + 400 = 1,900.
    assert!(
        tracker.observe_event(&EventMsg::TokenCount(TokenCountEvent {
            info: Some(TokenUsageInfo {
                total_token_usage: TokenUsage {
                    input_tokens: 2_500,
                    cached_input_tokens: 1_000,
                    output_tokens: 700,
                    reasoning_output_tokens: 0,
                    total_tokens: 3_200,
                    ..Default::default()
                },
                last_token_usage: TokenUsage {
                    input_tokens: 1_500,
                    cached_input_tokens: 800,
                    output_tokens: 400,
                    reasoning_output_tokens: 0,
                    total_tokens: 1_900,
                    ..Default::default()
                },
                model_context_window: None,
            }),
            rate_limits: None,
        }))
    );
    assert_eq!(tracker.total_tokens(), 1_900);

    assert!(
        !tracker.observe_event(&EventMsg::AgentMessage(AgentMessageEvent {
            message: "  Final summary line  ".to_string(),
            phase: None,
            delivery: None,
        }))
    );
    assert_eq!(
        tracker.last_assistant_text.as_deref(),
        Some("Final summary line")
    );
}

#[test]
fn task_entry_background_and_terminal_transitions() {
    let agent_id = ThreadId::new();
    let entry = SubagentTaskEntry::new(
        base_snapshot(agent_id),
        /*worktree*/ None,
        /*can_background*/ true,
    );

    let bg = entry
        .mark_backgrounded()
        .expect("first background transition succeeds");
    assert!(bg.is_backgrounded);
    assert!(
        entry.mark_backgrounded().is_none(),
        "second background transition is a no-op"
    );

    let tracker = SubagentProgressTracker {
        tool_use_count: 4,
        latest_input_tokens: 900,
        latest_output_tokens: 100,
        recent_activities: VecDeque::from(["Shell: cargo test".to_string()]),
        seen_call_ids: HashSet::new(),
        last_assistant_text: Some("All green".to_string()),
    };
    let retained = RetainedWorktree {
        path: "/tmp/wt".to_string(),
        branch: Some("codex/agent-abc".to_string()),
    };
    let done = entry.mark_terminal(
        SubagentTaskStatus::Completed,
        Some("All green\nsecond line"),
        /*error*/ None,
        Some(&retained),
        &tracker,
    );
    assert_eq!(done.status, SubagentTaskStatus::Completed);
    assert!(done.ended_at_ms.is_some());
    assert_eq!(done.tool_use_count, 4);
    assert_eq!(done.total_tokens, 1_000);
    assert_eq!(done.worktree_path.as_deref(), Some("/tmp/wt"));
    assert_eq!(done.worktree_branch.as_deref(), Some("codex/agent-abc"));
    assert!(
        entry.mark_backgrounded().is_none(),
        "terminal task cannot be backgrounded"
    );
}

#[test]
fn preview_text_picks_first_non_empty_trimmed_line() {
    assert_eq!(
        preview_text("\n   \n  Hello world  \nsecond"),
        "Hello world"
    );
    assert_eq!(preview_text("   \n  "), "");
}

#[test]
fn background_subagent_notification_formats_claude_xml_with_usage_and_worktree() {
    use crate::context::BackgroundTaskNotificationStatus;
    use crate::context::ContextualUserFragment;
    use crate::context::SubagentNotificationUsage;
    use crate::context::SubagentNotificationWorktree;

    let notif = BackgroundTaskNotification::subagent(
        "agent-123".to_string(),
        "call-1".to_string(),
        "Inspect repo",
        Some("/tmp/rollout.jsonl".to_string()),
        BackgroundTaskNotificationStatus::Completed,
        /*error*/ None,
        Some("Found 4 handlers."),
        Some(SubagentNotificationUsage {
            total_tokens: 1_250,
            tool_uses: 3,
            duration_ms: 4_200,
        }),
        Some(SubagentNotificationWorktree {
            path: "/tmp/worktree-1".to_string(),
            branch: Some("codex/agent-123".to_string()),
        }),
    );
    let xml = notif.render();
    assert!(xml.contains("<task-id>agent-123</task-id>"), "{xml}");
    assert!(xml.contains("<status>completed</status>"), "{xml}");
    assert!(
        xml.contains("<summary>Agent &quot;Inspect repo&quot; completed</summary>"),
        "{xml}"
    );
    assert!(xml.contains("<result>Found 4 handlers.</result>"), "{xml}");
    assert!(
        xml.contains("<output-file>/tmp/rollout.jsonl</output-file>"),
        "{xml}"
    );
    assert!(xml.contains("<total_tokens>1250</total_tokens>"), "{xml}");
    assert!(xml.contains("<tool_uses>3</tool_uses>"), "{xml}");
    assert!(xml.contains("<duration_ms>4200</duration_ms>"), "{xml}");
    assert!(
        xml.contains("<worktree_path>/tmp/worktree-1</worktree_path>"),
        "{xml}"
    );
    assert!(
        xml.contains("<worktree_branch>codex/agent-123</worktree_branch>"),
        "{xml}"
    );
}
