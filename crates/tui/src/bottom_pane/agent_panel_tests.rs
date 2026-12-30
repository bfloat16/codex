use super::*;
use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::BottomPaneParams;
use crate::tui::FrameRequester;
use pretty_assertions::assert_eq;
use ratatui::style::Modifier;
use tokio::sync::mpsc::unbounded_channel;

fn draw(pane: &BottomPane, width: u16) -> (Buffer, String) {
    let area = Rect::new(
        /*x*/ 0,
        /*y*/ 0,
        width,
        pane.desired_height(width),
    );
    let mut buf = Buffer::empty(area);
    pane.render(area, &mut buf);
    let text = buf
        .content()
        .chunks(usize::from(width))
        .map(|row| {
            let line: String = row.iter().map(ratatui::buffer::Cell::symbol).collect();
            line.trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    (buf, text)
}

#[test]
fn switching_agents_preserves_footer_alignment_and_visible_selection() {
    let (tx, mut rx) = unbounded_channel();
    let mut pane = BottomPane::new(BottomPaneParams {
        app_event_tx: AppEventSender::new(tx),
        frame_requester: FrameRequester::test_dummy(),
        has_input_focus: true,
        enhanced_keys_supported: false,
        placeholder_text: "Ask".into(),
        disable_paste_burst: true,
        animations_enabled: false,
        skills: None,
    });
    let tasks = (1..=6)
        .map(|i| {
            let task = SubagentTask {
                agent_id: format!("agent-{i}"),
                tool_call_id: format!("call-{i}"),
                agent_type: "explore".into(),
                name: Some(format!("run-{i}")),
                description: "Inspect".into(),
                prompt: String::new(),
                model: None,
                status: SubagentTaskStatus::Running,
                is_backgrounded: true,
                started_at_ms: 0,
                ended_at_ms: None,
                tool_use_count: 0,
                total_tokens: 0,
                last_activity: None,
                recent_activities: vec![],
                result_preview: None,
                error: None,
                worktree_path: None,
                worktree_branch: None,
                output_file: None,
            };
            (task.agent_id.clone(), task)
        })
        .collect();
    pane.composer.agent_panel.sync(&tasks, /*now_ms*/ 3000);
    pane.set_status_line_enabled(/*enabled*/ true);
    pane.set_status_line(Some("model · 1M".into()));
    for _ in 0..7 {
        assert!(pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks));
    }
    let (_, focused) = draw(&pane, /*width*/ 52);
    assert!(pane.handle_agent_panel_key(KeyCode::Enter.into(), &tasks));
    let Ok(AppEvent::SelectAgentPanelTarget { agent_id }) = rx.try_recv() else {
        panic!("expected selection event");
    };
    assert_eq!(agent_id.as_deref(), Some("agent-6"));
    pane.set_viewed_agent_id(agent_id);
    pane.set_active_agent_label(Some("Input to main · Esc to return".into()));
    let (buf, viewed) = draw(&pane, /*width*/ 52);
    let y = buf.area.bottom() - 2;
    assert!(buf[(2, y)].modifier.contains(Modifier::BOLD));
    let position = Position::new(/*x*/ 2, y - 1);
    assert!(pane.update_agent_panel_hover(Some(position)));
    let (_, hovered) = draw(&pane, /*width*/ 52);
    assert_eq!(hovered, viewed);
    pane.handle_agent_panel_click(position, &tasks);
    assert!(
        matches!(rx.try_recv(), Ok(AppEvent::SelectAgentPanelTarget { agent_id: Some(id) }) if id == "agent-5")
    );
    pane.set_viewed_agent_id(Some("agent-5".into()));
    pane.set_status_line_enabled(/*enabled*/ false);
    assert!(pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks));
    let (_, narrow) = draw(&pane, /*width*/ 32);
    insta::assert_snapshot!(format!(
        "Keyboard focus\n{focused}\nAfter Enter\n{viewed}\nNarrow after click\n{narrow}"
    ));
}
