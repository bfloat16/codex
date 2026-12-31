use super::*;
use codex_protocol::protocol::SessionSource;
use pretty_assertions::assert_eq;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tokio::sync::mpsc::unbounded_channel;

#[tokio::test]
async fn esc_before_output_restores_draft_and_preserves_earlier_background_work()
-> std::io::Result<()> {
    let home = tempfile::tempdir()?;
    let config = Config::load_default_with_cli_overrides_for_codex_home(
        home.path().to_path_buf(),
        Vec::new(),
    )
    .await?;
    let (tx, mut rx) = unbounded_channel();
    let thread_id = ThreadId::new();
    let mut widget = ChatWidget::new_with_app_event(ChatWidgetInit {
        local_settings: crate::local_settings::LocalSettings::from(&config),
        config,
        frame_requester: FrameRequester::test_dummy(),
        app_event_tx: AppEventSender::new(tx),
        workspace_command_runner: None,
        initial_user_message: None,
        enhanced_keys_supported: false,
        has_chatgpt_account: false,
        requires_openai_auth: false,
        has_codex_backend_auth: false,
        model_catalog: Arc::new(ModelCatalog::new(Vec::new())),
        is_first_run: false,
        status_account_display: None,
        initial_plan_type: None,
        model: Some("test".into()),
        startup_tooltip_override: None,
        status_line_invalid_items_warned: Default::default(),
        terminal_title_invalid_items_warned: Default::default(),
        session_telemetry: SessionTelemetry::new(
            thread_id,
            "test",
            "test",
            /*account_id*/ None,
            /*account_email*/ None,
            /*auth_mode*/ None,
            "test".into(),
            /*log_user_prompts*/ false,
            "test".into(),
            SessionSource::Cli,
        ),
    });
    widget.thread_id = Some(thread_id);
    widget.track_unified_exec_process_begin("earlier", Some("42"), "build");
    let before = widget.cached_background_terminals();
    assert_eq!(before.len(), 1);
    for (turn_id, expected) in [
        ("busy", vec!["interrupt"]),
        ("idle", vec!["interrupt", "rewind"]),
    ] {
        widget.turn_lifecycle.last_turn_id = Some(turn_id.into());
        widget.on_task_started();
        widget.last_submitted_prompt =
            create_initial_user_message(Some("second request".into()), vec![], vec![], vec![]);
        widget.handle_key_event(KeyCode::Esc.into());
        widget.on_interrupted_turn(TurnAbortReason::Interrupted);
        let mut actions = Vec::new();
        while let Ok(event) = rx.try_recv() {
            match event {
                AppEvent::CodexOp(AppCommand::Interrupt) => actions.push("interrupt"),
                AppEvent::CodexOp(AppCommand::CleanBackgroundTerminals) => actions.push("clean"),
                AppEvent::RollbackOutputFreeTurnForPromptRestore {
                    turn_id: target, ..
                } => {
                    assert_eq!(target, turn_id);
                    actions.push("rewind");
                }
                _ => {}
            }
        }
        assert_eq!(actions, expected);
        assert_eq!(widget.bottom_pane.composer_text(), "second request");
        if turn_id == "busy" {
            assert_eq!(widget.cached_background_terminals(), before);
            let pane = &mut widget.bottom_pane;
            pane.set_permission_mode_badge(Some(crate::bottom_pane::PermissionModeBadge::ReadOnly));
            pane.set_status_line_enabled(/*enabled*/ false);
            let width = 90;
            let area = Rect::new(
                /*x*/ 0,
                /*y*/ 0,
                width,
                pane.desired_height(width),
            );
            let mut buffer = Buffer::empty(area);
            pane.render(area, &mut buffer);
            let rows = buffer
                .content()
                .chunks(usize::from(width))
                .map(|row| {
                    let line: String = row.iter().map(ratatui::buffer::Cell::symbol).collect();
                    line.trim_end().to_string()
                })
                .collect::<Vec<_>>()
                .join("\n");
            insta::assert_snapshot!(rows);
            pane.clear_composer_for_ctrl_c();
            widget.track_unified_exec_process_end("earlier", Some("42"));
        }
    }
    Ok(())
}
