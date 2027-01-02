use super::*;
use crate::chatwidget::test_support::configured_widget;
use crate::chatwidget::test_support::draw_bottom_pane;
use codex_app_server_protocol::ModelRequestProgressPhase;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn status_line_follows_selected_agent_and_restores_live_main() -> std::io::Result<()> {
    let home = tempfile::tempdir()?;
    let (mut main, _rx) = configured_widget(home.path()).await?;
    let (mut agent, _rx_agent) = configured_widget(home.path()).await?;
    main.local_settings.tui.terminal_title = Some(Vec::new());
    agent.local_settings.tui.terminal_title = Some(Vec::new());
    agent.local_settings.tui.status_line = Some(Vec::new());
    main.set_model("main-model");
    main.thread_name = Some("Main".into());
    agent.set_model("child-model");
    agent.set_reasoning_effort(Some(ReasoningEffortConfig::High));
    agent.thread_name = Some("Explorer".into());
    let usage = |tokens| TokenUsageInfo {
        total_token_usage: TokenUsage {
            input_tokens: tokens,
            output_tokens: 42,
            total_tokens: tokens + 42,
            ..Default::default()
        },
        last_token_usage: TokenUsage {
            total_tokens: tokens,
            ..Default::default()
        },
        model_context_window: Some(100_000),
    };
    main.set_token_info(Some(usage(20_000)));
    agent.set_token_info(Some(usage(10_000)));
    main.setup_status_line(
        vec![
            StatusLineItem::ThreadName,
            StatusLineItem::ModelWithReasoning,
            StatusLineItem::Status,
            StatusLineItem::ContextUsed,
            StatusLineItem::ContextWindowSize,
            StatusLineItem::TotalInputTokens,
            StatusLineItem::TotalOutputTokens,
        ],
        /*use_theme_colors*/ false,
    );
    let draw = |widget: &ChatWidget| {
        draw_bottom_pane(&widget.bottom_pane, /*width*/ 140)
            .lines()
            .find(|line| line.contains("-model"))
            .unwrap()
            .trim()
            .to_string()
    };
    let initial = draw(&main);
    agent.on_task_started();
    main.set_active_agent_label(Some("Input to main · Esc to return".into()));
    main.sync_agent_status_line(&mut agent);
    let running = draw(&main);
    main.set_token_info(Some(usage(40_000)));
    main.refresh_status_line();
    assert_eq!(draw(&main), running);
    agent.set_token_info(Some(usage(30_000)));
    agent.status_state.on_model_request_progress(
        ModelRequestProgressPhase::YieldStarted,
        /*received_bytes*/ 0,
        Instant::now(),
    );
    main.sync_agent_status_line(&mut agent);
    let waiting = draw(&main);
    main.set_active_agent_label(/*active_agent_label*/ None);
    let restored = draw(&main);
    main.setup_status_line(
        vec![StatusLineItem::SessionId, StatusLineItem::TotalInputTokens],
        /*use_theme_colors*/ false,
    );
    let main_id = main.thread_id.unwrap().to_string();
    let agent_id = agent.thread_id.unwrap().to_string();
    agent.set_token_info(/*info*/ None);
    main.set_active_agent_label(Some("Input to main · Esc to return".into()));
    main.sync_agent_status_line(&mut agent);
    assert_eq!(main.status_line_text(), Some(agent_id));
    main.set_active_agent_label(/*active_agent_label*/ None);
    assert_eq!(main.status_line_text(), Some(format!("{main_id} · 40K in")));
    insta::assert_snapshot!(format!("{initial}\n{running}\n{waiting}\n{restored}"));
    Ok(())
}
