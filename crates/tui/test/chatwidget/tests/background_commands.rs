use super::*;
use pretty_assertions::assert_eq;

fn test_thread_id(chat: &ChatWidget) -> String {
    chat.thread_id()
        .map(|id| id.to_string())
        .unwrap_or_else(|| "thread-1".to_string())
}

#[tokio::test]
async fn terminal_wait_keeps_the_live_banner_and_only_returned_shells_appear_in_background() {
    let (mut chat, _rx, _op_rx) = make_chatwidget_manual(/*model_override*/ None).await;
    handle_turn_started(&mut chat, "turn-1");
    chat.bottom_pane.set_animations_enabled(/*enabled*/ false);
    chat.set_status_header("Checking dependencies".into());
    begin_unified_exec_startup(&mut chat, "call-1", "1001", "cargo check");
    let timed_out = begin_unified_exec_startup(&mut chat, "call-2", "1002", "sleep 300");
    let render = |chat: &ChatWidget| {
        render_bottom_popup(chat, /*width*/ 90)
            .lines()
            .filter(|line| {
                line.contains("Checking dependencies")
                    || line.contains("background")
                    || line.contains("to manage")
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut frames = vec![render(&chat)];
    terminal_interaction(&mut chat, "call-1", "1001", "");
    assert_eq!(render(&chat), frames[0]);
    // A second process terminated at its deadline must not become a background task.
    terminal_interaction(&mut chat, "call-2", "1002", "");
    end_exec(
        &mut chat,
        timed_out,
        "",
        "Command timed out",
        /*exit_code*/ 124,
    );
    // Pass the hint threshold without sleeping or changing the command deadline.
    chat.foreground_unified_exec_calls
        .insert("call-1".into(), Instant::now());
    chat.sync_background_tasks_footer_state();
    terminal_interaction(&mut chat, "call-1", "1001", "");
    frames.push(render(&chat));
    assert!(chat.cached_background_terminals().is_empty());
    chat.handle_server_notification(
        ServerNotification::ModelRequestProgress(
            codex_app_server_protocol::ModelRequestProgressNotification {
                thread_id: test_thread_id(&chat),
                turn_id: "turn-1".into(),
                phase: codex_app_server_protocol::ModelRequestProgressPhase::Sending,
                sent_bytes: 0,
                received_bytes: 0,
            },
        ),
        /*replay_kind*/ None,
    );
    terminal_interaction(&mut chat, "call-1", "1001", "");
    frames.push(render(&chat));
    let shells = chat.cached_background_terminals();
    assert_eq!(
        shells
            .iter()
            .map(|shell| shell.item_id.as_str())
            .collect::<Vec<_>>(),
        ["call-1"]
    );
    insta::assert_snapshot!(frames.join("\n---\n"));
}

#[tokio::test]
async fn ctrl_b_backgrounds_foreground_unified_exec_and_passes_through_when_idle() {
    let (mut chat, mut rx, mut op_rx) = make_chatwidget_manual(/*model_override*/ None).await;

    // Idle prompt with draft text: Ctrl+B must NOT dispatch BackgroundForegroundCommands
    // so readline backward-char remains intact.
    chat.bottom_pane
        .set_composer_text("ab".to_string(), Vec::new(), Vec::new());
    chat.handle_key_event(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
    assert_eq!(op_rx.try_recv(), Err(TryRecvError::Empty));
    assert!(!chat.has_running_terminals());

    // Start a turn and a foreground unified_exec command.
    handle_turn_started(&mut chat, "turn-1");
    begin_unified_exec_startup(&mut chat, "call-1", "1001", "sleep 60");
    assert!(chat.can_background_foreground_command());

    // Pressing Ctrl+B dispatches BackgroundForegroundCommands without eagerly
    // corrupting foreground state before the server confirms.
    chat.handle_key_event(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
    assert_eq!(op_rx.try_recv(), Ok(Op::BackgroundForegroundCommands));
    assert!(chat.can_background_foreground_command());

    // If server reports 0 backgrounded (e.g. non-backgroundable command), keep foreground state.
    chat.on_foreground_commands_backgrounded(/*backgrounded*/ 0);
    assert!(chat.can_background_foreground_command());

    // Once server confirms 1 command moved to background, foreground eligibility clears
    // while the process remains tracked as a live background terminal.
    chat.on_foreground_commands_backgrounded(/*backgrounded*/ 1);
    assert!(!chat.can_background_foreground_command());
    assert!(chat.has_running_terminals());
    while rx.try_recv().is_ok() {}
}

#[tokio::test]
async fn idle_background_command_completion_flushes_to_history_and_clears_count() {
    let (mut chat, mut rx, _op_rx) = make_chatwidget_manual(/*model_override*/ None).await;

    handle_turn_started(&mut chat, "turn-1");
    begin_unified_exec_startup(&mut chat, "call-bg", "1002", "ls -la");

    // Model starts next request -> prior foreground tool call has returned.
    chat.handle_server_notification(
        ServerNotification::ModelRequestProgress(
            codex_app_server_protocol::ModelRequestProgressNotification {
                thread_id: test_thread_id(&chat),
                turn_id: "turn-1".to_string(),
                phase: codex_app_server_protocol::ModelRequestProgressPhase::Sending,
                sent_bytes: 128,
                received_bytes: 0,
            },
        ),
        /*replay_kind*/ None,
    );
    assert!(!chat.can_background_foreground_command());
    assert!(chat.has_running_terminals());

    // Turn completes while the background terminal is still running.
    handle_turn_completed(&mut chat, "turn-1", /*duration_ms*/ None);
    assert!(!chat.bottom_pane.is_task_running());
    assert!(chat.has_running_terminals());
    // Drain prior events so we can observe the idle completion history insertion.
    while rx.try_recv().is_ok() {}

    // Even an "exploring" command (`ls`) completing while idle must flush straight
    // to history instead of getting stranded in `active_cell`.
    chat.transcript.running_tool_cells.remove("call-bg");
    let completed = AppServerThreadItem::CommandExecution {
        id: "call-bg".to_string(),
        command: "bash -lc 'ls -la'".to_string(),
        cwd: chat.config.cwd.clone().into(),
        process_id: Some("1002".to_string()),
        plugin_id: None,
        script_path: None,
        source: ExecCommandSource::UnifiedExecStartup,
        status: AppServerCommandExecutionStatus::Completed,
        command_actions: vec![AppServerCommandAction::ListFiles {
            command: "ls -la".to_string(),
            path: None,
        }],
        aggregated_output: Some("Cargo.toml\n".to_string()),
        exit_code: Some(0),
        duration_ms: Some(1500),
    };
    chat.handle_server_notification(
        ServerNotification::ItemCompleted(ItemCompletedNotification {
            thread_id: test_thread_id(&chat),
            turn_id: "turn-1".to_string(),
            completed_at_ms: 0,
            item: completed,
        }),
        /*replay_kind*/ None,
    );

    assert!(!chat.has_running_terminals());
    assert!(chat.transcript.active_cell.is_none());
    let mut saw_history_cell = false;
    while let Ok(event) = rx.try_recv() {
        if matches!(event, AppEvent::InsertHistoryCell(_)) {
            saw_history_cell = true;
        }
    }
    assert!(
        saw_history_cell,
        "idle background command completion should flush a history cell rather than stranding or dropping it"
    );
}

#[tokio::test]
async fn interrupted_turn_during_compaction_clears_waiting_and_hides_status_indicator() {
    let (mut chat, _rx, _op_rx) = make_chatwidget_manual(/*model_override*/ None).await;
    let thread_id = test_thread_id(&chat);

    handle_turn_started(&mut chat, "turn-1");
    chat.handle_server_notification(
        ServerNotification::ModelRequestProgress(
            codex_app_server_protocol::ModelRequestProgressNotification {
                thread_id: thread_id.clone(),
                turn_id: "turn-1".to_string(),
                phase: codex_app_server_protocol::ModelRequestProgressPhase::Sending,
                sent_bytes: 2_800_000,
                received_bytes: 108_000,
            },
        ),
        /*replay_kind*/ None,
    );

    // Simulate an approval entering "Waiting" and then being resolved locally.
    chat.begin_waiting_request("exec", "call-1");
    assert_eq!(chat.status_state.current_status.header, "Waiting");
    chat.finish_waiting_for_resolved_request(&ResolvedAppServerRequest::ExecApproval {
        thread_id: thread_id.clone(),
        id: "call-1".to_string(),
    });
    assert_ne!(chat.status_state.current_status.header, "Waiting");

    // Now also simulate an unresolved waiter when compaction starts, then interrupt mid-compaction.
    chat.begin_waiting_request("exec", "call-2");
    chat.handle_server_notification(
        ServerNotification::ItemStarted(ItemStartedNotification {
            thread_id: thread_id.clone(),
            turn_id: "turn-1".to_string(),
            started_at_ms: 0,
            item: AppServerThreadItem::ContextCompaction {
                id: "compact-1".to_string(),
            },
        }),
        /*replay_kind*/ None,
    );
    assert!(chat.status_state.active_compaction.is_some());

    chat.handle_server_notification(
        ServerNotification::TurnCompleted(TurnCompletedNotification {
            thread_id,
            turn: AppServerTurn {
                id: "turn-1".to_string(),
                items: Vec::new(),
                items_view: Default::default(),
                status: AppServerTurnStatus::Interrupted,
                error: None,
                started_at: None,
                completed_at: None,
                duration_ms: None,
            },
        }),
        /*replay_kind*/ None,
    );

    assert!(!chat.bottom_pane.is_task_running());
    assert!(chat.status_state.active_compaction.is_none());
    assert!(chat.status_state.waiting_status.is_none());
    assert_eq!(chat.status_state.current_status.header, "Working");
}

#[tokio::test]
async fn status_indicator_remains_visible_while_streaming_assistant_output() {
    let (mut chat, _rx, _op_rx) = make_chatwidget_manual(/*model_override*/ None).await;
    let thread_id = test_thread_id(&chat);

    handle_turn_started(&mut chat, "turn-1");
    assert!(chat.bottom_pane.status_widget().is_some());

    chat.handle_server_notification(
        ServerNotification::AgentMessageDelta(
            codex_app_server_protocol::AgentMessageDeltaNotification {
                thread_id: thread_id.clone(),
                turn_id: "turn-1".to_string(),
                item_id: "msg-1".to_string(),
                delta: "Hello".to_string(),
            },
        ),
        /*replay_kind*/ None,
    );
    assert!(chat.has_active_stream_tail());
    assert!(chat.bottom_pane.status_widget().is_some());

    chat.handle_server_notification(
        ServerNotification::AgentMessageDelta(
            codex_app_server_protocol::AgentMessageDeltaNotification {
                thread_id: thread_id.clone(),
                turn_id: "turn-1".to_string(),
                item_id: "msg-1".to_string(),
                delta: " world\n".to_string(),
            },
        ),
        /*replay_kind*/ None,
    );
    chat.on_commit_tick();
    assert!(chat.bottom_pane.status_widget().is_some());

    chat.handle_server_notification(
        ServerNotification::TurnCompleted(TurnCompletedNotification {
            thread_id,
            turn: AppServerTurn {
                id: "turn-1".to_string(),
                items: Vec::new(),
                items_view: Default::default(),
                status: AppServerTurnStatus::Completed,
                error: None,
                started_at: None,
                completed_at: None,
                duration_ms: None,
            },
        }),
        /*replay_kind*/ None,
    );
    assert!(!chat.bottom_pane.is_task_running());
    assert!(chat.bottom_pane.status_widget().is_none());
}

#[tokio::test]
async fn status_banner_renders_live_tokens_thinking_and_request_direction() {
    let (mut chat, _rx, _op_rx) = make_chatwidget_manual(/*model_override*/ None).await;
    let thread_id = test_thread_id(&chat);

    chat.set_reasoning_effort(Some(ReasoningEffortConfig::High));
    handle_turn_started(&mut chat, "turn-1");

    // Simulate Anthropic-style reasoning item with dual summary + raw deltas (40 bytes = 10 tokens).
    chat.handle_server_notification(
        ServerNotification::ItemStarted(ItemStartedNotification {
            thread_id: thread_id.clone(),
            turn_id: "turn-1".to_string(),
            started_at_ms: 0,
            item: AppServerThreadItem::Reasoning {
                id: "reason-1".to_string(),
                summary: Vec::new(),
                content: Vec::new(),
            },
        }),
        /*replay_kind*/ None,
    );
    let chunk = "a".repeat(40);
    chat.handle_server_notification(
        ServerNotification::ReasoningSummaryTextDelta(
            codex_app_server_protocol::ReasoningSummaryTextDeltaNotification {
                thread_id: thread_id.clone(),
                turn_id: "turn-1".to_string(),
                item_id: "reason-1".to_string(),
                delta: chunk.clone(),
                summary_index: 0,
            },
        ),
        /*replay_kind*/ None,
    );
    chat.handle_server_notification(
        ServerNotification::ReasoningTextDelta(
            codex_app_server_protocol::ReasoningTextDeltaNotification {
                thread_id: thread_id.clone(),
                turn_id: "turn-1".to_string(),
                item_id: "reason-1".to_string(),
                delta: chunk,
                content_index: 0,
            },
        ),
        /*replay_kind*/ None,
    );

    let thinking_frame = render_bottom_popup(&chat, /*width*/ 90);
    assert!(
        thinking_frame.contains("↓ ")
            && thinking_frame.contains("tokens · thinking with high effort"),
        "expected live receiving tokens and thinking label, got:\n{thinking_frame}"
    );

    // Complete reasoning and calibrate with authoritative output_tokens from ThreadTokenUsageUpdated.
    chat.handle_server_notification(
        ServerNotification::ItemCompleted(ItemCompletedNotification {
            thread_id: thread_id.clone(),
            turn_id: "turn-1".to_string(),
            completed_at_ms: 0,
            item: AppServerThreadItem::Reasoning {
                id: "reason-1".to_string(),
                summary: vec!["a".repeat(40)],
                content: vec!["a".repeat(40)],
            },
        }),
        /*replay_kind*/ None,
    );
    chat.handle_server_notification(
        ServerNotification::ThreadTokenUsageUpdated(
            codex_app_server_protocol::ThreadTokenUsageUpdatedNotification {
                thread_id: thread_id.clone(),
                turn_id: "turn-1".to_string(),
                token_usage: codex_app_server_protocol::ThreadTokenUsage {
                    total: codex_app_server_protocol::TokenUsageBreakdown {
                        total_tokens: 2_240,
                        input_tokens: 1_000,
                        cached_input_tokens: 0,
                        cache_write_input_tokens: 0,
                        output_tokens: 1_240,
                        reasoning_output_tokens: 400,
                    },
                    last: codex_app_server_protocol::TokenUsageBreakdown {
                        total_tokens: 2_240,
                        input_tokens: 1_000,
                        cached_input_tokens: 0,
                        cache_write_input_tokens: 0,
                        output_tokens: 1_240,
                        reasoning_output_tokens: 400,
                    },
                    model_context_window: Some(200_000),
                },
            },
        ),
        /*replay_kind*/ None,
    );

    let calibrated_frame = render_bottom_popup(&chat, /*width*/ 90);
    assert!(
        calibrated_frame.contains("↓ ") && calibrated_frame.contains("tokens"),
        "expected receiving token count in banner, got:\n{calibrated_frame}"
    );

    // Next API request in the same turn flips the arrow to ↑ while keeping accumulated tokens.
    chat.handle_server_notification(
        ServerNotification::ModelRequestProgress(
            codex_app_server_protocol::ModelRequestProgressNotification {
                thread_id,
                turn_id: "turn-1".to_string(),
                phase: codex_app_server_protocol::ModelRequestProgressPhase::Sending,
                sent_bytes: 0,
                received_bytes: 0,
            },
        ),
        /*replay_kind*/ None,
    );
    let sending_frame = render_bottom_popup(&chat, /*width*/ 90);
    assert!(
        sending_frame.contains("↑ ") && sending_frame.contains("tokens"),
        "expected upward arrow during next request, got:\n{sending_frame}"
    );
}

#[tokio::test]
async fn only_confirmed_background_agents_stop_and_late_reads_cannot_revive_them() {
    use codex_app_server_protocol::SubagentTask;
    use codex_app_server_protocol::SubagentTaskStatus;
    use codex_app_server_protocol::SubagentTaskUpdatedNotification;
    let (mut chat, mut rx, _op_rx) = make_chatwidget_manual(/*model_override*/ None).await;
    let foreground = SubagentTask {
        agent_id: "foreground".into(),
        tool_call_id: "call-1".into(),
        agent_type: "Explore".into(),
        name: None,
        description: "Inspect files".into(),
        prompt: "Inspect files".into(),
        model: None,
        status: SubagentTaskStatus::Running,
        is_backgrounded: false,
        started_at_ms: 1,
        ended_at_ms: None,
        tool_use_count: 1,
        total_tokens: 120,
        last_activity: None,
        recent_activities: Vec::new(),
        result_preview: None,
        error: None,
        worktree_path: None,
        worktree_branch: None,
        output_file: None,
    };
    let background = SubagentTask {
        agent_id: "background".into(),
        tool_call_id: "call-2".into(),
        is_backgrounded: true,
        ..foreground.clone()
    };
    chat.update_agents_view_list(vec![foreground, background.clone()], Vec::new());
    let chord = |chat: &mut ChatWidget| {
        for key in ['x', 'k'] {
            chat.handle_key_event(KeyEvent::new(KeyCode::Char(key), KeyModifiers::CONTROL));
        }
    };
    chord(&mut chat);
    insta::assert_snapshot!(
        render_bottom_popup(&chat, /*width*/ 80)
            .lines()
            .find(|line| line.contains("ctrl+x"))
            .expect("confirmation")
    );
    chord(&mut chat);
    let mut stops = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let AppEvent::StopSubagent { agent_id } = event {
            stops.push(agent_id);
        }
    }
    assert_eq!(stops, vec!["background"]);
    let finished = SubagentTask {
        status: SubagentTaskStatus::Killed,
        ended_at_ms: Some(100),
        ..background.clone()
    };
    chat.handle_server_notification(
        ServerNotification::SubagentTaskUpdated(SubagentTaskUpdatedNotification {
            thread_id: test_thread_id(&chat),
            task: finished.clone(),
        }),
        /*replay_kind*/ None,
    );
    insta::assert_snapshot!(
        "background_agent_stopped",
        render_bottom_popup(&chat, /*width*/ 80)
            .lines()
            .find(|line| line.contains("Agent stopped"))
            .expect("stopped notice")
    );
    chat.update_agents_view_detail(background, Vec::new());
    assert_eq!(chat.subagent_tasks.get("background"), Some(&finished));
}

#[tokio::test]
async fn background_acknowledgement_keeps_new_foreground_calls_eligible() {
    let (mut chat, _rx, mut ops) = make_chatwidget_manual(/*model_override*/ None).await;
    handle_turn_started(&mut chat, "turn-1");
    begin_unified_exec_startup(&mut chat, "shell-1", "1001", "cargo check");
    chat.foreground_subagent_calls.insert("agent-1".into());
    chat.handle_key_event(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
    assert_eq!(ops.try_recv(), Ok(Op::BackgroundForegroundCommands));
    begin_unified_exec_startup(&mut chat, "shell-2", "1002", "cargo build");
    chat.foreground_subagent_calls.insert("agent-2".into());
    chat.on_foreground_commands_backgrounded(/*backgrounded*/ 2);
    assert_eq!(
        chat.cached_background_terminals()
            .into_iter()
            .map(|shell| shell.item_id)
            .collect::<Vec<_>>(),
        ["shell-1"]
    );
    assert_eq!(
        chat.foreground_subagent_calls,
        std::collections::HashSet::from(["agent-2".to_string()])
    );
}

#[tokio::test]
async fn live_terminals_leave_reopenable_history_and_only_background_work_flashes() {
    let (mut chat, mut rx, _op_rx) = make_chatwidget_manual(/*model_override*/ None).await;
    handle_turn_started(&mut chat, "turn-1");
    let foreground = begin_unified_exec_startup(&mut chat, "fg", "1001", "pwd");
    let shell = begin_unified_exec_startup(&mut chat, "build", "1002", "cargo build");
    let monitor = begin_unified_exec_startup(&mut chat, "watch", "1003", "tail -f build.log");
    let mut terminals: Vec<_> = chat
        .unified_exec_processes
        .iter()
        .map(|p| p.terminal.clone())
        .collect();
    terminals[0].is_backgrounded = Some(false);
    terminals[1].is_backgrounded = Some(true);
    terminals[2].is_backgrounded = Some(true);
    terminals[2].monitor_description = Some("Watch build output".into());
    chat.update_tasks_view_shells(terminals.clone());
    assert_eq!(chat.cached_background_terminals(), terminals[1..].to_vec());
    end_exec(&mut chat, foreground, "", "", /*exit_code*/ 0);
    assert!(!render_bottom_popup(&chat, /*width*/ 90).contains("Shell completed"));
    handle_turn_completed(&mut chat, "turn-1", /*duration_ms*/ None);
    let mut notices = Vec::new();
    for (item, code, label) in [
        (shell, 0, "Shell completed"),
        (monitor, 2, "Monitor failed"),
    ] {
        end_exec(&mut chat, item, "", "", code);
        notices.push(
            render_bottom_popup(&chat, /*width*/ 90)
                .lines()
                .find(|line| line.contains(label))
                .expect("live completion notice")
                .to_string(),
        );
    }
    insta::assert_snapshot!("background_terminal_notices", notices.join("\n"));
    chat.update_tasks_view_shells(terminals);
    assert!(!chat.has_running_terminals());
    assert_eq!(chat.cached_background_terminals().len(), 2);
    for (draft, modifiers) in [("", KeyModifiers::NONE), ("draft", KeyModifiers::SHIFT)] {
        chat.bottom_pane
            .set_composer_text(draft.into(), Vec::new(), Vec::new());
        while rx.try_recv().is_ok() {}
        chat.handle_key_event(KeyEvent::new(KeyCode::Down, modifiers));
        let events = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, AppEvent::OpenTasksView { .. })),
            "draft={draft:?}, events={events:?}"
        );
    }
}

#[tokio::test]
async fn mcp_monitor_uses_its_description_in_the_live_notice() {
    use codex_app_server_protocol::McpTask;
    use codex_app_server_protocol::McpTaskStatus;
    use codex_app_server_protocol::McpTaskUpdatedNotification;
    let (mut chat, _rx, _op_rx) = make_chatwidget_manual(/*model_override*/ None).await;
    let mut task = McpTask {
        task_id: "watch".into(),
        server: "codex-monitor".into(),
        tool: "Watch indexing".into(),
        arguments_preview: None,
        status: McpTaskStatus::Running,
        is_backgrounded: true,
        started_at_ms: 1_000,
        ended_at_ms: None,
        progress: None,
        total: None,
        progress_message: None,
        result_preview: None,
        error: None,
        output_file: None,
    };
    chat.update_tasks_view_mcp_tasks(vec![task.clone()]);
    assert!(render_bottom_popup(&chat, /*width*/ 90).contains("1 monitor"));
    task.status = McpTaskStatus::Completed;
    task.ended_at_ms = Some(4_000);
    chat.handle_server_notification(
        ServerNotification::McpTaskUpdated(McpTaskUpdatedNotification {
            thread_id: test_thread_id(&chat),
            task,
        }),
        /*replay_kind*/ None,
    );
    insta::assert_snapshot!(
        "background_mcp_monitor_notice",
        render_bottom_popup(&chat, /*width*/ 90)
            .lines()
            .find(|line| line.contains("Monitor completed"))
            .expect("completion notice")
    );
}

#[tokio::test]
async fn monitor_finishing_during_startup_waits_for_confirmed_background_metadata() {
    let (mut chat, _rx, _op_rx) = make_chatwidget_manual(/*model_override*/ None).await;
    handle_turn_started(&mut chat, "turn-1");
    let item = begin_unified_exec_startup(&mut chat, "short-watch", "1001", "echo ready");
    let mut terminal = chat.unified_exec_processes[0].terminal.clone();
    end_exec(&mut chat, item, "ready", "", /*exit_code*/ 0);
    assert!(chat.cached_background_terminals().is_empty());
    terminal.is_backgrounded = Some(true);
    terminal.monitor_description = Some("Watch readiness".into());
    terminal.ended_at_ms = Some(chrono::Utc::now().timestamp_millis());
    terminal.exit_code = Some(0);
    chat.update_tasks_view_shells(vec![terminal]);
    let popup = render_bottom_popup(&chat, /*width*/ 90);
    let notice = popup
        .lines()
        .find(|line| line.contains("Monitor completed"))
        .expect("confirmed completion");
    insta::assert_snapshot!("short_monitor_notice", notice);
}

#[tokio::test]
async fn expired_monitor_history_returns_shift_down_to_reasoning_shortcuts() {
    let (mut chat, mut rx, _op_rx) = make_chatwidget_manual(/*model_override*/ None).await;
    handle_turn_started(&mut chat, "turn-1");
    let item = begin_unified_exec_startup(&mut chat, "watch", "1001", "echo ready");
    let mut terminal = chat.unified_exec_processes[0].terminal.clone();
    end_exec(&mut chat, item, "ready", "", /*exit_code*/ 0);
    terminal.is_backgrounded = Some(true);
    terminal.monitor_description = Some("Readiness".into());
    terminal.ended_at_ms = Some(chrono::Utc::now().timestamp_millis() - 31_000);
    terminal.exit_code = Some(0);
    chat.update_tasks_view_shells(vec![terminal]);
    assert_eq!(chat.cached_background_terminals().len(), 1);
    chat.bottom_pane
        .set_composer_text("draft".into(), Vec::new(), Vec::new());
    while rx.try_recv().is_ok() {}
    chat.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT));
    assert!(matches!(rx.try_recv(), Ok(AppEvent::InsertHistoryCell(_))));
    chat.update_tasks_view_shells(Vec::new());
    assert!(chat.cached_background_terminals().is_empty());
}

#[tokio::test]
async fn background_exit_confirmation_lists_running_work_and_handles_actions() {
    use codex_app_server_protocol::McpTask;
    use codex_app_server_protocol::McpTaskStatus;
    use codex_app_server_protocol::SubagentTask;
    use codex_app_server_protocol::SubagentTaskStatus;
    use codex_app_server_protocol::ThreadBackgroundTerminal;

    let (mut chat, mut rx, _op_rx) = make_chatwidget_manual(/*model_override*/ None).await;
    assert!(!chat.has_running_background_work());
    assert!(!chat.has_background_exit_confirmation_open());

    let running_agent = SubagentTask {
        agent_id: "agent-1".into(),
        tool_call_id: "call-agent".into(),
        agent_type: "Explore".into(),
        name: None,
        description: "Audit auth".into(),
        prompt: "Audit auth".into(),
        model: None,
        status: SubagentTaskStatus::Running,
        is_backgrounded: true,
        started_at_ms: 10,
        ended_at_ms: None,
        tool_use_count: 2,
        total_tokens: 500,
        last_activity: None,
        recent_activities: Vec::new(),
        result_preview: None,
        error: None,
        worktree_path: None,
        worktree_branch: None,
        output_file: None,
    };
    let completed_agent = SubagentTask {
        agent_id: "agent-done".into(),
        tool_call_id: "call-done".into(),
        status: SubagentTaskStatus::Completed,
        ended_at_ms: Some(20),
        ..running_agent.clone()
    };
    chat.update_agents_view_list(vec![running_agent, completed_agent], Vec::new());

    chat.update_tasks_view_shells(vec![ThreadBackgroundTerminal {
        item_id: "call-shell".into(),
        process_id: "2001".into(),
        command: "sleep 60".into(),
        cwd: chat.config.cwd.clone().into(),
        is_backgrounded: Some(true),
        monitor_description: None,
        started_at_ms: Some(15),
        ended_at_ms: None,
        exit_code: None,
        os_pid: None,
        cpu_percent: None,
        rss_kb: None,
        output_file: None,
    }]);

    chat.update_tasks_view_mcp_tasks(vec![McpTask {
        task_id: "mcp-1".into(),
        server: crate::bottom_pane::MONITOR_SERVER.into(),
        tool: "watch_ci".into(),
        arguments_preview: None,
        status: McpTaskStatus::Running,
        is_backgrounded: true,
        started_at_ms: 20,
        ended_at_ms: None,
        progress: None,
        total: None,
        progress_message: None,
        result_preview: None,
        error: None,
        output_file: None,
    }]);

    assert!(chat.has_running_background_work());
    assert_eq!(
        chat.running_background_subagent_ids(),
        vec!["agent-1".to_string()]
    );

    // Without detach support: only "Exit and stop tasks" and "Stay".
    chat.show_background_exit_confirmation(/*allow_detach*/ false);
    assert!(chat.has_background_exit_confirmation_open());
    let rendered = render_bottom_popup(&chat, /*width*/ 90);
    assert!(
        rendered.contains("Background work is running"),
        "{rendered}"
    );
    assert!(rendered.contains("Agent: Audit auth"), "{rendered}");
    assert!(rendered.contains("Shell: sleep 60"), "{rendered}");
    assert!(rendered.contains("Monitor: watch_ci"), "{rendered}");
    assert!(rendered.contains("Exit and stop tasks"), "{rendered}");
    assert!(rendered.contains("Stay"), "{rendered}");
    assert!(
        !rendered.contains("Move to background and exit"),
        "{rendered}"
    );

    while rx.try_recv().is_ok() {}
    chat.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!chat.has_background_exit_confirmation_open());
    let mut confirmed = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let AppEvent::ConfirmBackgroundExit { detach } = event {
            confirmed.push(detach);
        }
    }
    assert_eq!(confirmed, vec![false]);

    // With detach support (LocalDaemon): second option detaches.
    chat.show_background_exit_confirmation(/*allow_detach*/ true);
    let rendered_detach = render_bottom_popup(&chat, /*width*/ 90);
    assert!(
        rendered_detach.contains("Move to background and exit"),
        "{rendered_detach}"
    );
    while rx.try_recv().is_ok() {}
    chat.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    chat.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let mut confirmed_detach = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let AppEvent::ConfirmBackgroundExit { detach } = event {
            confirmed_detach.push(detach);
        }
    }
    assert_eq!(confirmed_detach, vec![true]);

    // Selecting "Stay" dismisses without emitting ConfirmBackgroundExit.
    chat.show_background_exit_confirmation(/*allow_detach*/ false);
    while rx.try_recv().is_ok() {}
    chat.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    chat.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!chat.has_background_exit_confirmation_open());
    while let Ok(event) = rx.try_recv() {
        assert!(!matches!(event, AppEvent::ConfirmBackgroundExit { .. }));
    }

    // Ctrl+C and Ctrl+D while the dialog is open exit immediately (matching exitOnCtrlCD).
    chat.show_background_exit_confirmation(/*allow_detach*/ false);
    while rx.try_recv().is_ok() {}
    chat.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    let mut ctrl_c = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let AppEvent::ConfirmBackgroundExit { detach } = event {
            ctrl_c.push(detach);
        }
    }
    assert_eq!(ctrl_c, vec![false]);

    chat.handle_key_event(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    let mut ctrl_d = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let AppEvent::ConfirmBackgroundExit { detach } = event {
            ctrl_d.push(detach);
        }
    }
    assert_eq!(ctrl_d, vec![false]);
}

#[tokio::test]
async fn background_task_completions_persist_lines_in_main_transcript() {
    use codex_app_server_protocol::McpTask;
    use codex_app_server_protocol::McpTaskStatus;
    use codex_app_server_protocol::McpTaskUpdatedNotification;
    use codex_app_server_protocol::SubagentTask;
    use codex_app_server_protocol::SubagentTaskStatus;
    use codex_app_server_protocol::SubagentTaskUpdatedNotification;

    let (mut chat, mut rx, _op_rx) = make_chatwidget_manual(/*model_override*/ None).await;
    let drain_history_lines = |rx: &mut tokio::sync::mpsc::UnboundedReceiver<AppEvent>| {
        let mut lines = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let AppEvent::InsertHistoryCell(cell) = event {
                lines.extend(
                    cell.display_lines(/*width*/ 120)
                        .into_iter()
                        .map(|line| line.to_string()),
                );
            }
        }
        lines
    };

    // 1. Background subagent completion persists even when a popup is open.
    let running_agent = SubagentTask {
        agent_id: "agent-bg".into(),
        tool_call_id: "call-agent".into(),
        agent_type: "Explore".into(),
        name: None,
        description: "Audit auth".into(),
        prompt: "Audit auth".into(),
        model: None,
        status: SubagentTaskStatus::Running,
        is_backgrounded: true,
        started_at_ms: 1_000,
        ended_at_ms: None,
        tool_use_count: 3,
        total_tokens: 1_500,
        last_activity: None,
        recent_activities: Vec::new(),
        result_preview: None,
        error: None,
        worktree_path: None,
        worktree_branch: None,
        output_file: None,
    };
    chat.update_agents_view_list(vec![running_agent.clone()], Vec::new());
    chat.show_background_exit_confirmation(/*allow_detach*/ false);
    let _ = drain_history_lines(&mut rx);

    let completed_agent = SubagentTask {
        status: SubagentTaskStatus::Completed,
        ended_at_ms: Some(13_000),
        ..running_agent
    };
    chat.handle_server_notification(
        ServerNotification::SubagentTaskUpdated(SubagentTaskUpdatedNotification {
            thread_id: test_thread_id(&chat),
            task: completed_agent,
        }),
        /*replay_kind*/ None,
    );
    let agent_lines = drain_history_lines(&mut rx);
    assert!(
        agent_lines
            .iter()
            .any(|line| line == "✓ Agent completed · Audit auth · 3 tool uses · 1.5K tokens · 12s"),
        "expected persistent subagent completion line, got {agent_lines:?}"
    );

    // 2. Background shell completion stays footer-only and does not print into the main transcript.
    handle_turn_started(&mut chat, "turn-1");
    let shell_item = begin_unified_exec_startup(&mut chat, "call-sh", "3001", "cargo test");
    let mut terminal = chat.unified_exec_processes[0].terminal.clone();
    terminal.is_backgrounded = Some(true);
    terminal.started_at_ms = Some(10_000);
    chat.update_tasks_view_shells(vec![terminal]);
    let _ = drain_history_lines(&mut rx);
    chat.handle_server_notification(
        ServerNotification::ItemCompleted(ItemCompletedNotification {
            thread_id: test_thread_id(&chat),
            turn_id: "turn-1".into(),
            completed_at_ms: 25_000,
            item: match shell_item {
                AppServerThreadItem::CommandExecution {
                    id,
                    command,
                    cwd,
                    process_id,
                    source,
                    command_actions,
                    ..
                } => AppServerThreadItem::CommandExecution {
                    id,
                    command,
                    cwd,
                    process_id,
                    plugin_id: None,
                    script_path: None,
                    source,
                    status: AppServerCommandExecutionStatus::Completed,
                    command_actions,
                    aggregated_output: None,
                    exit_code: Some(0),
                    duration_ms: Some(15_000),
                },
                other => other,
            },
        }),
        /*replay_kind*/ None,
    );
    let shell_lines = drain_history_lines(&mut rx);
    assert!(
        !shell_lines
            .iter()
            .any(|line| line.contains("Shell completed")),
        "shell completion should not persist in transcript, got {shell_lines:?}"
    );

    // 3. Background MCP task completion stays footer-only and does not print into the main transcript.
    let mut mcp_task = McpTask {
        task_id: "mcp-1".into(),
        server: "github".into(),
        tool: "list_prs".into(),
        arguments_preview: None,
        status: McpTaskStatus::Running,
        is_backgrounded: true,
        started_at_ms: 2_000,
        ended_at_ms: None,
        progress: None,
        total: None,
        progress_message: None,
        result_preview: None,
        error: None,
        output_file: None,
    };
    chat.update_tasks_view_mcp_tasks(vec![mcp_task.clone()]);
    let _ = drain_history_lines(&mut rx);
    mcp_task.status = McpTaskStatus::Failed;
    mcp_task.ended_at_ms = Some(67_000);
    chat.handle_server_notification(
        ServerNotification::McpTaskUpdated(McpTaskUpdatedNotification {
            thread_id: test_thread_id(&chat),
            task: mcp_task,
        }),
        /*replay_kind*/ None,
    );
    let mcp_lines = drain_history_lines(&mut rx);
    assert!(
        !mcp_lines.iter().any(|line| line.contains("MCP task")),
        "MCP task completion should not persist in transcript, got {mcp_lines:?}"
    );
}

#[tokio::test]
async fn quota_auto_resume_arms_polls_every_minute_and_continues_on_recovery() {
    use crate::chatwidget::rate_limits::RateLimitErrorKind;
    use codex_app_server_protocol::RateLimitSnapshot;
    use codex_app_server_protocol::RateLimitWindow;

    let snapshot_with_usage = |used_percent: i32| RateLimitSnapshot {
        limit_id: Some("codex".to_string()),
        limit_name: Some("codex".to_string()),
        primary: Some(RateLimitWindow {
            used_percent,
            window_duration_mins: Some(300),
            resets_at: Some(chrono::Utc::now().timestamp() + 60),
        }),
        secondary: None,
        credits: None,
        plan_type: None,
        rate_limit_reached_type: None,
        spend_control_reached: None,
        individual_limit: None,
        normal_model_slug: None,
    };

    // Disabled by default.
    let (mut chat, _rx, mut op_rx) = make_chatwidget_manual(/*model_override*/ None).await;
    assert!(!chat.local_settings.tui.auto_resume_on_usage_limit);
    chat.on_rate_limit_error(RateLimitErrorKind::UsageLimit, "Usage limit reached".into());
    assert!(!chat.quota_auto_resume.is_armed());

    // Enable auto-resume and trigger UsageLimit.
    chat.thread_id = Some(ThreadId::new());
    chat.local_settings.tui.auto_resume_on_usage_limit = true;
    chat.config.tui_auto_resume_on_usage_limit = true;
    chat.has_chatgpt_account = true;
    chat.on_rate_limit_error(RateLimitErrorKind::UsageLimit, "Usage limit reached".into());
    assert!(chat.quota_auto_resume.is_armed());
    assert_eq!(
        chat.rate_limit_refresh_interval(),
        Some(std::time::Duration::from_secs(/*secs*/ 60))
    );

    // Exhausted snapshot keeps it armed and does not submit.
    chat.on_rate_limit_snapshot(Some(snapshot_with_usage(/*used_percent*/ 100)));
    assert!(chat.quota_auto_resume.is_armed());
    assert!(op_rx.try_recv().is_err());

    // Recovered snapshot disarms and submits a continuation turn.
    chat.on_rate_limit_snapshot(Some(snapshot_with_usage(/*used_percent*/ 0)));
    assert!(!chat.quota_auto_resume.is_armed());
    let mut submitted_continue = false;
    while let Ok(op) = op_rx.try_recv() {
        if matches!(op, AppCommand::UserTurn { .. }) {
            submitted_continue = true;
        }
    }
    assert!(submitted_continue, "expected automatic continuation turn");

    // Cancel and consecutive-retry cap (3) work cleanly.
    chat.bottom_pane.set_task_running(/*running*/ false);
    chat.on_rate_limit_error(RateLimitErrorKind::UsageLimit, "Usage limit reached".into());
    assert!(chat.quota_auto_resume.is_armed());
    chat.cancel_quota_auto_resume(/*notify*/ true);
    assert!(!chat.quota_auto_resume.is_armed());

    for _ in 0..2 {
        chat.on_rate_limit_error(RateLimitErrorKind::UsageLimit, "Usage limit reached".into());
        assert!(chat.quota_auto_resume.is_armed());
        chat.on_rate_limit_snapshot(Some(snapshot_with_usage(/*used_percent*/ 0)));
        chat.bottom_pane.set_task_running(/*running*/ false);
        while op_rx.try_recv().is_ok() {}
    }
    // 4th hit (after 3 consecutive auto-resumes) does not arm until human prompt resets counter.
    chat.on_rate_limit_error(RateLimitErrorKind::UsageLimit, "Usage limit reached".into());
    assert!(!chat.quota_auto_resume.is_armed());

    chat.on_human_prompt_for_quota_auto_resume();
    chat.on_rate_limit_error(RateLimitErrorKind::UsageLimit, "Usage limit reached".into());
    assert!(chat.quota_auto_resume.is_armed());
}
