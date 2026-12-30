use super::*;
use crate::conversation_viewport::ConversationViewport;
use crate::history_cell::HistoryRenderMode;
use codex_app_server_protocol::CommandExecutionOutputDeltaNotification;
use codex_app_server_protocol::CommandExecutionSource;
use codex_app_server_protocol::CommandExecutionStatus;
use codex_app_server_protocol::ItemCompletedNotification;
use pretty_assertions::assert_eq;
use ratatui::backend::TestBackend;
use ratatui::layout::Position;

#[tokio::test]
async fn switching_to_subagent_keeps_live_shell_and_folds_each_command_once() {
    let (mut app, mut events, _ops) = make_test_app_with_channels().await;
    let child = ThreadId::new();
    let session = test_thread_session(child, test_path_buf("/tmp/child"));
    let command = |id: &str, status: CommandExecutionStatus| ThreadItem::CommandExecution {
        id: id.into(),
        plugin_id: None,
        script_path: None,
        command: format!("echo {id}"),
        cwd: session.cwd.clone().into(),
        process_id: None,
        source: CommandExecutionSource::UnifiedExecStartup,
        command_actions: Vec::new(),
        aggregated_output: (status == CommandExecutionStatus::Completed).then(|| format!("{id}\n")),
        exit_code: (status == CommandExecutionStatus::Completed).then_some(0),
        status,
        duration_ms: None,
    };
    let store = app.ensure_thread_channel(child).store.clone();
    let mut snapshot = {
        let mut store = store.lock().await;
        for id in ["saved", "live"] {
            store.push_notification(ServerNotification::ItemStarted(ItemStartedNotification {
                thread_id: child.to_string(),
                turn_id: "turn".into(),
                item: command(id, CommandExecutionStatus::InProgress),
                started_at_ms: 0,
            }));
            store.push_notification(ServerNotification::CommandExecutionOutputDelta(
                CommandExecutionOutputDeltaNotification {
                    thread_id: child.to_string(),
                    turn_id: "turn".into(),
                    item_id: id.into(),
                    delta: format!("{id}\n"),
                },
            ));
        }
        store.snapshot()
    };
    app.apply_refreshed_snapshot_thread(
        child,
        AppServerStartedThread {
            session: session.clone(),
            turns: vec![test_turn(
                "turn",
                TurnStatus::InProgress,
                vec![command("saved", CommandExecutionStatus::Completed)],
            )],
            blocks_direct_input: true,
            task_tools_available: false,
        },
        &mut snapshot,
    )
    .await;
    let cached = store.lock().await.snapshot();
    for replay in [&snapshot, &cached] {
        let ids = replay
            .events
            .iter()
            .map(|event| match event {
                ThreadBufferedEvent::Notification(n) => match n.as_ref() {
                    ServerNotification::ItemStarted(n) => n.item.id(),
                    ServerNotification::CommandExecutionOutputDelta(n) => n.item_id.as_str(),
                    _ => panic!("unexpected notification {n:?}"),
                },
                _ => panic!("unexpected event {event:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(ids, ["live", "live"]);
    }
    app.replay_thread_snapshot(snapshot, /*resume_restored_queue*/ false);
    let tool = app
        .chat_widget
        .active_cell_display(/*width*/ 80)
        .unwrap()
        .tool
        .unwrap();
    assert!(tool.previews.iter().any(|preview| preview.running));
    app.chat_widget.handle_server_notification(
        ServerNotification::ItemCompleted(ItemCompletedNotification {
            thread_id: child.to_string(),
            turn_id: "turn".into(),
            item: command("live", CommandExecutionStatus::Completed),
            completed_at_ms: 10,
        }),
        /*replay_kind*/ None,
    );
    let mut cells: Vec<Arc<dyn HistoryCell>> = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let AppEvent::InsertHistoryCell(cell) = event
            && cell.tool_activity().is_some()
        {
            cells.push(Arc::from(cell));
        }
    }
    let mut viewport = ConversationViewport::new(
        cells,
        HistoryRenderMode::Rich,
        crate::keymap::RuntimeKeymap::defaults().pager,
    );
    let mut terminal =
        ratatui::Terminal::new(TestBackend::new(/*width*/ 48, /*height*/ 8)).unwrap();
    terminal
        .draw(|frame| viewport.render(frame.area(), frame.buffer_mut()))
        .unwrap();
    let folded = terminal.backend().to_string();
    let y = folded
        .lines()
        .position(|line| line.contains("Ran 2 shell commands"))
        .unwrap();
    assert!(viewport.handle_left_click(
        terminal.size().unwrap().into(),
        Position::new(/*x*/ 4, y as u16)
    ));
    terminal
        .draw(|frame| viewport.render(frame.area(), frame.buffer_mut()))
        .unwrap();
    insta::assert_snapshot!(format!("{folded}\n{}", terminal.backend()));
}

#[tokio::test]
async fn panel_switch_keeps_both_turns_banners_and_streams_alive() -> Result<()> {
    use codex_app_server_client::AppServerEvent;
    use codex_app_server_protocol::SubagentTask;
    use codex_app_server_protocol::SubagentTaskStatus;
    use codex_app_server_protocol::SubagentTaskUpdatedNotification;
    use codex_app_server_protocol::TurnPlanStep;
    use codex_app_server_protocol::TurnPlanStepStatus;
    use codex_app_server_protocol::TurnPlanUpdatedNotification;
    let (mut app, mut events, _ops) = make_test_app_with_channels().await;
    let (mut server, requests, proxy) = session_lifecycle_requests::start_recording_app_server(
        &app.config,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
    )
    .await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    let main = ThreadId::new();
    let child = ThreadId::new();
    app.enqueue_primary_thread_session(
        test_thread_session(main, test_path_buf("/tmp/main")),
        Vec::new(),
    )
    .await?;
    app.chat_widget.apply_external_edit("unsent draft".into());
    app.local_settings.tui.animations = false;
    let task = SubagentTask {
        agent_id: child.to_string(),
        tool_call_id: "spawn".into(),
        agent_type: "Explore".into(),
        name: Some("scout".into()),
        description: "Inspect sources".into(),
        prompt: "Inspect sources".into(),
        model: None,
        status: SubagentTaskStatus::Running,
        is_backgrounded: true,
        started_at_ms: chrono::Utc::now().timestamp_millis(),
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
    };
    let plan = |thread: ThreadId, step: &str| {
        ServerNotification::TurnPlanUpdated(TurnPlanUpdatedNotification {
            thread_id: thread.to_string(),
            turn_id: "turn".into(),
            explanation: None,
            plan: vec![TurnPlanStep {
                step: step.into(),
                status: TurnPlanStepStatus::InProgress,
            }],
        })
    };
    let incoming = |n| AppServerEvent::ServerNotification(Box::new(n));
    for notification in [
        turn_started_notification(main, "turn"),
        plan(main, "Main working"),
        ServerNotification::SubagentTaskUpdated(SubagentTaskUpdatedNotification {
            thread_id: main.to_string(),
            task: task.clone(),
        }),
        turn_started_notification(child, "turn"),
        plan(child, "Scout working"),
    ] {
        app.handle_app_server_event(&server, incoming(notification))
            .await;
    }
    app.drain_active_thread_events(&mut tui).await?;
    let origin = app
        .chat_widget
        .active_tool_group_state()
        .started_at
        .unwrap();
    let select = |id: Option<ThreadId>| AppEvent::SelectAgentPanelTarget {
        agent_id: id.map(|id| id.to_string()),
    };
    app.handle_event(&mut tui, &mut server, select(Some(child)))
        .await?;
    let view = app.agent_views.selected_mut().unwrap();
    let child_origin = view.widget.active_tool_group_state().started_at.unwrap();
    let render_banner = |app: &mut App| {
        let activity = app
            .agent_views
            .selected_mut()
            .map(|view| &view.widget)
            .unwrap_or(&app.chat_widget);
        let mut terminal =
            ratatui::Terminal::new(TestBackend::new(/*width*/ 96, /*height*/ 15)).unwrap();
        terminal
            .draw(|frame| {
                app.chat_widget
                    .bottom_pane_with_activity(activity)
                    .render(frame.area(), frame.buffer_mut())
            })
            .unwrap();
        let output = terminal.backend().to_string();
        output.lines().find_map(|line| {
            let (prefix, _) = line.split_once("working…")?;
            let name = prefix.split_whitespace().last()?;
            Some(format!("{name} working…"))
        })
    };
    let first = render_banner(&mut app);
    app.handle_app_server_event(
        &server,
        incoming(agent_message_delta_notification(
            main,
            "turn",
            "main-response",
            "Parent stream",
        )),
    )
    .await;
    app.drain_active_thread_events(&mut tui).await?;
    app.handle_event(&mut tui, &mut server, select(/*id*/ None))
        .await?;
    let second = render_banner(&mut app);
    assert!(app.chat_widget.has_active_agent_stream());
    for notification in [
        token_usage_notification(child, "turn", Some(1000)),
        agent_message_delta_notification(child, "turn", "answer", "Child stream"),
    ] {
        app.handle_app_server_event(&server, incoming(notification))
            .await;
    }
    app.handle_event(&mut tui, &mut server, select(Some(child)))
        .await?;
    let third = render_banner(&mut app);
    insta::assert_snapshot!([first.unwrap(), second.unwrap(), third.unwrap()].join("\n"), @"
    Scout working…
    Main working…
    Scout working…
    ");
    let view = app.agent_views.selected_mut().unwrap();
    assert_eq!(
        view.widget.active_tool_group_state().started_at,
        Some(child_origin)
    );
    assert!(view.widget.has_active_agent_stream());
    assert_eq!(view.widget.token_usage().output_tokens, 5);
    // The parent's terminal update can arrive before the child's final stream flush.
    app.handle_app_server_event(
        &server,
        incoming(ServerNotification::SubagentTaskUpdated(
            SubagentTaskUpdatedNotification {
                thread_id: main.to_string(),
                task: SubagentTask {
                    status: SubagentTaskStatus::Completed,
                    ended_at_ms: Some(chrono::Utc::now().timestamp_millis()),
                    ..task
                },
            },
        )),
    )
    .await;
    assert_eq!(render_banner(&mut app), None);
    app.handle_key_event(&mut tui, &mut server, KeyCode::Esc.into())
        .await;
    assert!(!app.agent_views.viewing());
    app.handle_app_server_event(
        &server,
        incoming(turn_completed_notification(
            child,
            "turn",
            TurnStatus::Completed,
        )),
    )
    .await;
    app.handle_event(&mut tui, &mut server, select(Some(child)))
        .await?;
    let view = app.agent_views.selected_mut().unwrap();
    assert!(!view.widget.is_agent_turn_running());
    let transcript = view
        .screen
        .viewport
        .cells()
        .iter()
        .map(|cell| lines_to_single_string(&cell.transcript_lines(/*width*/ 80)))
        .collect::<String>();
    assert_eq!(transcript.matches("Child stream").count(), 1);
    assert_eq!(app.active_thread_id, Some(main));
    assert_eq!(app.chat_widget.thread_id(), Some(main));
    assert_eq!(
        app.chat_widget.active_tool_group_state().started_at,
        Some(origin)
    );
    assert_eq!(app.chat_widget.composer_text_with_pending(), "unsent draft");
    assert!(app.chat_widget.has_active_agent_stream());
    while let Ok(event) = events.try_recv() {
        if let AppEvent::InsertHistoryCell(cell) = event {
            assert!(
                !lines_to_single_string(&cell.transcript_lines(/*width*/ 80))
                    .contains("Child stream")
            );
        }
    }
    for method in ["thread/resume", "thread/unsubscribe", "turn/interrupt"] {
        assert!(session_lifecycle_requests::recorded_params(&requests, method).is_empty());
    }
    server.shutdown().await?;
    proxy.await??;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn embedded_agent_streams_shell_before_panel_is_opened() -> Result<()> {
    use codex_app_server_client::AppServerEvent;
    use codex_app_server_protocol::ClientRequest;
    use codex_app_server_protocol::TurnStartParams;
    use codex_app_server_protocol::TurnStartResponse;
    use core_test_support::responses::*;
    let mock = start_mock_server().await;
    let home = tempfile::tempdir()?;
    app_test_support::MockResponsesConfig::new(&mock.uri())
        .with_model("gpt-5.4")
        .with_sandbox_mode("danger-full-access")
        .with_provider_config("supports_websockets = false")
        .write(home.path())?;
    let replies = mount_sse_sequence(&mock, vec![
        sse(vec![ev_response_created("p"), ev_function_call("spawn", "agent", r#"{"description":"check shell","prompt":"run echo","run_in_background":false}"#), ev_completed("p")]),
        sse(vec![ev_response_created("c"), ev_exec_command_call("shell", "echo child-marker"), ev_completed("c")]),
        sse(vec![ev_response_created("done"), ev_assistant_message("answer", "Finished child"), ev_completed("done")]),
        sse(vec![ev_response_created("final"), ev_assistant_message("final-answer", "Parent done"), ev_completed("final")]),
    ]).await;
    let mut app = make_test_app().await;
    app.config = ConfigBuilder::default()
        .codex_home(home.path().to_path_buf())
        .loader_overrides(LoaderOverrides::without_managed_config_for_tests())
        .harness_overrides(ConfigOverrides {
            cwd: Some(home.path().to_path_buf()),
            ..Default::default()
        })
        .build()
        .await?;
    let mut server = Box::pin(crate::start_embedded_app_server_for_picker(&app.config)).await?;
    let started = server.start_thread(&app.config).await?;
    let main = started.session.thread_id;
    app.enqueue_primary_thread_session(started.session, started.turns)
        .await?;
    let _: TurnStartResponse = server
        .request_handle()
        .request_typed(ClientRequest::TurnStart {
            request_id: server.next_request_id(),
            params: TurnStartParams {
                thread_id: main.to_string(),
                input: vec![UserInput::Text {
                    text: "Delegate the shell test".into(),
                    text_elements: vec![],
                }],
                ..Default::default()
            },
        })
        .await?;
    let mut tui = crate::tui::test_support::make_test_tui()?;
    let mut child = None;
    let mut completed = HashSet::new();
    tokio::time::timeout(Duration::from_secs(/*secs*/ 15), async {
        while let Some(event) = server.next_event().await {
            if let AppServerEvent::ServerNotification(n) = &event {
                match n.as_ref() {
                    ServerNotification::SubagentTaskUpdated(t) => {
                        child = ThreadId::from_string(&t.task.agent_id).ok()
                    }
                    ServerNotification::TurnCompleted(n) => {
                        completed.insert(n.thread_id.clone());
                    }
                    _ => {}
                }
            }
            app.handle_app_server_event(&server, event).await;
            if completed.contains(&main.to_string())
                && child.is_some_and(|id| completed.contains(&id.to_string()))
            {
                break;
            }
        }
    })
    .await?;
    let child = child.expect("agent was launched");
    assert_eq!(replies.requests().len(), 4);
    app.show_agent_view(&mut tui, &mut server, child).await?;
    let view = app.agent_views.selected_mut().unwrap();
    let transcript = view
        .screen
        .viewport
        .cells()
        .iter()
        .map(|cell| lines_to_single_string(&cell.transcript_lines(/*width*/ 80)))
        .collect::<String>();
    assert!(transcript.contains("child-marker"), "{transcript}");
    assert!(transcript.contains("Finished child"), "{transcript}");
    assert!(!view.widget.is_agent_turn_running());
    let render = |viewport: &mut ConversationViewport, height| {
        let mut terminal = ratatui::Terminal::new(TestBackend::new(/*width*/ 80, height)).unwrap();
        terminal
            .draw(|frame| viewport.render(frame.area(), frame.buffer_mut()))
            .unwrap();
        terminal.backend().to_string()
    };
    let area = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 80, /*height*/ 14,
    );
    let viewport = &mut view.screen.viewport;
    let folded = render(viewport, area.height);
    let y = folded
        .lines()
        .position(|line| line.contains("Ran 1 shell command"))
        .expect("collapsed shell");
    assert!(viewport.handle_left_click(area, Position::new(/*x*/ 4, y as u16)));
    let expanded = render(viewport, area.height);
    assert!(expanded.contains("child-marker"), "{expanded}");
    let tail = render(viewport, /*height*/ 4);
    viewport.scroll_rows(crate::tui::MouseScrollDirection::Up, /*rows*/ 2);
    let scrolled = render(viewport, /*height*/ 4);
    assert_ne!(scrolled, tail);
    app.show_agent_view(&mut tui, &mut server, main).await?;
    app.show_agent_view(&mut tui, &mut server, child).await?;
    let viewport = &mut app.agent_views.selected_mut().unwrap().screen.viewport;
    assert_eq!(render(viewport, /*height*/ 4), scrolled);
    viewport.scroll_to_bottom();
    assert_eq!(render(viewport, area.height), expanded);
    server.shutdown().await?;
    Ok(())
}
