use super::*;
use codex_protocol::protocol::SessionSource;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::mpsc::unbounded_channel;

pub(super) async fn configured_widget(
    home: &Path,
) -> std::io::Result<(ChatWidget, UnboundedReceiver<AppEvent>)> {
    let config =
        Config::load_default_with_cli_overrides_for_codex_home(home.to_path_buf(), Vec::new())
            .await?;
    let (tx, rx) = unbounded_channel();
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
    Ok((widget, rx))
}

pub(super) fn draw_bottom_pane(pane: &BottomPane, width: u16) -> String {
    let area = Rect::new(
        /*x*/ 0,
        /*y*/ 0,
        width,
        pane.desired_height(width),
    );
    let mut buffer = Buffer::empty(area);
    pane.render(area, &mut buffer);
    buffer
        .content()
        .chunks(usize::from(width))
        .map(|row| {
            let line: String = row.iter().map(ratatui::buffer::Cell::symbol).collect();
            line.trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}
