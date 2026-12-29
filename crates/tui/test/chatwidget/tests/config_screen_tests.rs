use super::*;
use crate::bottom_pane::ConfigSettingId;
use pretty_assertions::assert_eq;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

#[tokio::test]
async fn config_screen_preserves_filter_across_child_and_restores_chat() {
    let (mut chat, mut rx, _op_rx) = make_chatwidget_manual(Some("gpt-5.4")).await;
    chat.dispatch_command(SlashCommand::Config);
    chat.handle_paste("auto-compact".into());
    chat.handle_key_event(KeyCode::Down.into());
    chat.handle_key_event(KeyCode::Right.into());
    let id = loop {
        if let AppEvent::OpenConfigSubmenu(id) = rx.try_recv().expect("open child") {
            break id;
        }
    };
    assert_eq!(id, ConfigSettingId::AutoCompactContext);
    chat.handle_config_submenu_selected(id);
    assert_eq!(
        chat.bottom_pane_renderable().desired_height(/*width*/ 80),
        u16::MAX
    );
    chat.handle_key_event(KeyCode::Esc.into());
    chat.pre_draw_tick();
    let mut terminal =
        Terminal::new(TestBackend::new(/*width*/ 80, /*height*/ 15)).expect("terminal");
    terminal
        .draw(|frame| chat.render(frame.area(), frame.buffer_mut()))
        .expect("draw");
    let screen = terminal.backend().to_string();
    assert!(screen.contains("⌕ auto-compact"));
    assert!(screen.contains("❯ Auto-compact context"));
    chat.handle_key_event(KeyCode::Esc.into());
    assert!(chat.no_modal_or_popup_active());
    assert!(chat.desired_height(/*width*/ 80) < 15);
}

#[tokio::test]
async fn config_screen_stats_show_current_session_and_request() {
    let (mut chat, _rx, _op_rx) = make_chatwidget_manual(Some("gpt-5.4")).await;
    chat.token_info = Some(TokenUsageInfo {
        total_token_usage: TokenUsage {
            input_tokens: 2000,
            cached_input_tokens: 1000,
            output_tokens: 500,
            reasoning_output_tokens: 300,
            total_tokens: 2500,
        },
        last_token_usage: TokenUsage {
            input_tokens: 100,
            output_tokens: 50,
            total_tokens: 150,
            ..TokenUsage::default()
        },
        model_context_window: Some(100_000),
    });
    chat.dispatch_command(SlashCommand::Config);
    for code in [KeyCode::Up, KeyCode::Tab, KeyCode::Right] {
        chat.handle_key_event(code.into());
    }
    chat.pre_draw_tick();
    let mut terminal =
        Terminal::new(TestBackend::new(/*width*/ 64, /*height*/ 20)).expect("terminal");
    terminal
        .draw(|frame| {
            chat.bottom_pane_renderable()
                .render(frame.area(), frame.buffer_mut())
        })
        .expect("draw");
    assert_chatwidget_snapshot!("config_screen_stats", terminal.backend().to_string());
}
