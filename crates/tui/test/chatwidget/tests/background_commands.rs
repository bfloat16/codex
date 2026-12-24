use super::*;
use pretty_assertions::assert_eq;

fn test_thread_id(chat: &ChatWidget) -> String {
    chat.thread_id()
        .map(|id| id.to_string())
        .unwrap_or_else(|| "thread-1".to_string())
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
