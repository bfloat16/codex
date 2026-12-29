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
            .filter(|line| line.contains("Checking dependencies") || line.contains("background"))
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
