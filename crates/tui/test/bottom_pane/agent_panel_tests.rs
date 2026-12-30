use super::*;
use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::BackgroundTasksFooterState;
use crate::bottom_pane::BottomPaneParams;
use crate::tui::FrameRequester;
use pretty_assertions::assert_eq;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::mpsc::unbounded_channel;

const NOW: i64 = 200_000;

fn pane() -> (BottomPane, UnboundedReceiver<AppEvent>) {
    let (tx, rx) = unbounded_channel();
    let mut pane = BottomPane::new(BottomPaneParams {
        app_event_tx: AppEventSender::new(tx),
        frame_requester: FrameRequester::test_dummy(),
        has_input_focus: true,
        enhanced_keys_supported: false,
        placeholder_text: "Ask Codex".to_string(),
        disable_paste_burst: true,
        animations_enabled: false,
        skills: None,
    });
    pane.set_status_line_enabled(true);
    pane.set_status_line(Some(Line::from("gpt-5.4 · high · 83% left")));
    (pane, rx)
}

fn tasks(count: i64) -> HashMap<String, SubagentTask> {
    (1..=count)
        .map(|i| {
            let task = SubagentTask {
                agent_id: format!("agent-{i}"),
                tool_call_id: format!("call-{i}"),
                agent_type: "Explore".into(),
                name: (i == 1).then(|| "scout".into()),
                description: format!("Inspect module {i}"),
                prompt: String::new(),
                model: None,
                status: SubagentTaskStatus::Running,
                is_backgrounded: i == 1,
                started_at_ms: NOW - 75_000 + i * 5_000,
                ended_at_ms: None,
                tool_use_count: 0,
                total_tokens: i * 1250,
                last_activity: (i == 1).then(|| "Shell: rg -n 配置 crates/tui".into()),
                recent_activities: Vec::new(),
                result_preview: None,
                error: None,
                worktree_path: None,
                worktree_branch: None,
                output_file: None,
            };
            (task.agent_id.clone(), task)
        })
        .collect()
}

fn render(pane: &BottomPane, width: u16) -> String {
    let mut terminal =
        Terminal::new(TestBackend::new(width, pane.desired_height(width))).expect("terminal");
    terminal
        .draw(|frame| pane.render(frame.area(), frame.buffer_mut()))
        .expect("draw");
    terminal.backend().to_string()
}

#[test]
fn agent_panel_below_status_line_and_live_progress() {
    let (mut pane, _rx) = pane();
    let mut tasks = tasks(3);
    pane.set_background_tasks_footer_state(BackgroundTasksFooterState {
        background_agent_count: 1,
        ..Default::default()
    });
    pane.composer.agent_panel.sync(&tasks, NOW);
    let first = render(&pane, /*width*/ 82);
    let agent = tasks.get_mut("agent-2").expect("agent");
    agent.last_activity = Some("Read: crates/tui/src/lib.rs".into());
    agent.total_tokens = 4200;
    pane.composer.agent_panel.sync(&tasks, NOW + 1000);
    let next = render(&pane, /*width*/ 82);
    insta::assert_snapshot!(format!("{first}\n{next}"));
}

#[test]
fn agent_panel_follows_selected_agent_through_reorder_and_esc() {
    let (mut pane, mut rx) = pane();
    let mut tasks = tasks(7);
    pane.composer.agent_panel.sync(&tasks, NOW);
    for _ in 0..7 {
        assert!(pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks));
    }
    insta::assert_snapshot!(render(&pane, /*width*/ 53));
    tasks.remove("agent-1");
    pane.composer.agent_panel.sync(&tasks, NOW + 1000);
    assert!(pane.handle_agent_panel_key(KeyCode::Enter.into(), &tasks));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::SelectAgentPanelTarget {
            agent_id: Some(agent_id)
        }) if agent_id == "agent-6"
    ));
    assert!(!pane.has_active_view());
    // Re-focus agent-6 and verify viewed indicator & stop/clear behavior.
    pane.set_viewed_agent_id(Some("agent-6".into()));
    for _ in 0..6 {
        assert!(pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks));
    }
    assert!(pane.handle_agent_panel_key(KeyCode::Char('x').into(), &tasks));
    assert!(matches!(rx.try_recv(),Ok(AppEvent::StopSubagent{agent_id}) if agent_id=="agent-6"));
    // Navigate up to main and press Enter to switch back to main.
    for _ in 0..5 {
        assert!(pane.handle_agent_panel_key(KeyCode::Up.into(), &tasks));
    }
    assert!(pane.handle_agent_panel_key(KeyCode::Enter.into(), &tasks));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::SelectAgentPanelTarget { agent_id: None })
    ));
    assert!(pane.is_normal_backtrack_mode());
    pane.set_composer_text("draft".into(), Vec::new(), Vec::new());
    assert!(!pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks));
}

#[test]
fn agent_panel_retains_viewed_and_completed_rows_until_eviction_or_clear() {
    let (mut pane, mut rx) = pane();
    let mut tasks = tasks(4);
    for (id, status) in [
        ("agent-1", SubagentTaskStatus::Completed),
        ("agent-2", SubagentTaskStatus::Failed),
        ("agent-3", SubagentTaskStatus::Killed),
        ("agent-4", SubagentTaskStatus::Completed),
    ] {
        let t = tasks.get_mut(id).expect("agent");
        t.status = status;
        t.ended_at_ms = Some(NOW);
    }
    pane.composer.agent_panel.sync(&tasks, NOW);
    // All 4 terminal rows (including background completed `agent-1`) stay visible for 30s.
    assert_eq!(pane.composer.agent_panel.rows.len(), 4);
    for _ in 0..2 {
        pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks);
    }
    // Dismiss `agent-1` (not currently viewed) -> no thread switch, 3 rows remain.
    pane.handle_agent_panel_key(KeyCode::Char('x').into(), &tasks);
    assert!(rx.try_recv().is_err());
    assert_eq!(pane.composer.agent_panel.rows.len(), 3);

    // Pin `agent-2` as currently viewed: it must NOT expire even well past 30s.
    pane.set_viewed_agent_id(Some("agent-2".into()));
    pane.composer
        .agent_panel
        .tick(NOW + KEEP_FINISHED_MS + 60_000);
    assert_eq!(pane.composer.agent_panel.rows.len(), 1);
    assert_eq!(pane.composer.agent_panel.rows[0].agent_id, "agent-2");

    // Pressing `x` on the currently viewed finished agent clears it and switches back to `main`.
    pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks);
    pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks);
    pane.handle_agent_panel_key(KeyCode::Char('x').into(), &tasks);
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::SelectAgentPanelTarget { agent_id: None })
    ));
    assert_eq!(pane.composer.agent_panel.desired_height(/*width*/ 75), 0);
}

#[tokio::test]
async fn agent_panel_routes_live_progress_and_keys_without_interrupting_the_main_turn() {
    use codex_app_server_protocol::ServerNotification;
    use codex_app_server_protocol::SubagentTaskUpdatedNotification;
    use codex_app_server_protocol::SubagentToolCallProgressNotification;
    let (mut chat, _sender, mut events, mut ops) =
        crate::chatwidget::tests::make_chatwidget_manual_with_sender().await;
    let task = tasks(1).remove("agent-1").expect("agent");
    let thread_id = chat
        .thread_id()
        .map(|id| id.to_string())
        .unwrap_or_default();
    chat.handle_server_notification(
        ServerNotification::SubagentTaskUpdated(SubagentTaskUpdatedNotification {
            thread_id: thread_id.clone(),
            task,
        }),
        /*replay_kind*/ None,
    );
    chat.handle_server_notification(
        ServerNotification::SubagentToolCallProgress(SubagentToolCallProgressNotification {
            thread_id,
            turn_id: "turn-1".into(),
            item_id: "call-1".into(),
            agent_id: "agent-1".into(),
            tool_use_count: 1,
            total_tokens: 3000,
            last_activity: Some("Read: parser.rs".into()),
            recent_activities: Vec::new(),
        }),
        /*replay_kind*/ None,
    );
    let mut terminal =
        Terminal::new(TestBackend::new(/*width*/ 92, /*height*/ 16)).expect("terminal");
    terminal
        .draw(|frame| {
            chat.bottom_pane_renderable()
                .render(frame.area(), frame.buffer_mut())
        })
        .expect("draw");
    let rendered = terminal.backend().to_string();
    assert!(rendered.contains("Read: parser.rs"), "{rendered}");
    assert!(rendered.contains("↓ 3.0k tokens"), "{rendered}");
    for code in [
        KeyCode::Down,
        KeyCode::Down,
        KeyCode::Char('x'),
        KeyCode::Esc,
    ] {
        chat.handle_key_event(code.into());
    }
    let mut stopped = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let AppEvent::StopSubagent { agent_id } = event {
            stopped.push(agent_id);
        }
    }
    assert_eq!(stopped, ["agent-1"]);
    assert!(ops.try_recv().is_err());
}

#[test]
fn agent_panel_hover_tints_the_row_without_redirecting_keyboard_actions() {
    let (mut pane, mut rx) = pane();
    let tasks = tasks(2);
    pane.composer.agent_panel.sync(&tasks, NOW);
    for _ in 0..2 {
        assert!(pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks));
    }
    let width = 77;
    let original = render(&pane, width);
    let row = original
        .lines()
        .position(|line| line.contains("Inspect module 2"))
        .unwrap() as u16;
    let main = original
        .lines()
        .position(|line| line.contains("● main"))
        .unwrap() as u16;
    assert!(pane.update_agent_panel_hover(Some(Position::new(/*x*/ 8, row))));
    assert!(!pane.update_agent_panel_hover(Some(Position::new(/*x*/ 24, row))));
    let mut terminal = Terminal::new(TestBackend::new(width, pane.desired_height(width))).unwrap();
    terminal
        .draw(|frame| pane.render(frame.area(), frame.buffer_mut()))
        .unwrap();
    let buf = terminal.backend().buffer();
    for x in 2..width - 2 {
        let cell = &buf[(x, row)];
        assert!(
            cell.bg != ratatui::style::Color::Reset
                || cell.modifier.contains(ratatui::style::Modifier::REVERSED)
        );
    }
    assert!(pane.update_agent_panel_hover(Some(Position::new(/*x*/ 8, main))));
    insta::assert_snapshot!(format!("{}\n{}", terminal.backend(), render(&pane, width)));
    assert!(pane.update_agent_panel_hover(Some(Position::default())));
    assert_eq!(render(&pane, width), original);
    assert!(pane.handle_agent_panel_key(KeyCode::Enter.into(), &tasks));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::SelectAgentPanelTarget { agent_id: Some(id) }) if id == "agent-1"
    ));
}

#[test]
fn agent_panel_click_opens_the_rendered_run_after_an_insertion() {
    let (mut pane, mut rx) = pane();
    let mut tasks = tasks(3);
    let first = tasks.remove("agent-1").expect("first agent");
    pane.composer.agent_panel.sync(&tasks, NOW);
    let screen = render(&pane, /*width*/ 72);
    let row = screen
        .lines()
        .position(|s| s.contains("Inspect module 2"))
        .expect("agent row");
    tasks.insert(first.agent_id.clone(), first);
    pane.composer.agent_panel.sync(&tasks, NOW);
    pane.handle_agent_panel_click(Position::new(/*x*/ 8, row as u16), &tasks);
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::SelectAgentPanelTarget {
            agent_id: Some(agent_id)
        }) if agent_id == "agent-2"
    ));
    // Clicking main while viewing a subagent switches back to main.
    pane.set_viewed_agent_id(Some("agent-2".into()));
    let viewed_screen = render(&pane, /*width*/ 72);
    assert!(viewed_screen.contains("○ main"), "{viewed_screen}");
    assert!(viewed_screen.contains("● Explore"), "{viewed_screen}");
    let main_row = viewed_screen
        .lines()
        .position(|s| s.contains("○ main"))
        .expect("main row");
    pane.handle_agent_panel_click(Position::new(/*x*/ 8, main_row as u16), &tasks);
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::SelectAgentPanelTarget { agent_id: None })
    ));
}

#[test]
fn mixed_tasks_keep_the_unified_picker_accessible_before_main() {
    let (mut pane, mut rx) = pane();
    let tasks = tasks(1);
    pane.composer.agent_panel.sync(&tasks, NOW);
    pane.set_background_tasks_footer_state(BackgroundTasksFooterState {
        background_agent_count: 1,
        background_terminal_count: 1,
        ..Default::default()
    });
    pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks);
    pane.handle_agent_panel_key(KeyCode::Enter.into(), &tasks);
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::OpenTasksView {
            initial_tab: crate::bottom_pane::TasksViewTab::All
        })
    ));
}
