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

fn panel_fixture(
    count: usize,
) -> (
    BottomPane,
    tokio::sync::mpsc::UnboundedReceiver<AppEvent>,
    HashMap<String, SubagentTask>,
) {
    let (tx, rx) = unbounded_channel();
    let pane = BottomPane::new(BottomPaneParams {
        app_event_tx: AppEventSender::new(tx),
        frame_requester: FrameRequester::test_dummy(),
        has_input_focus: true,
        enhanced_keys_supported: false,
        placeholder_text: "Ask".into(),
        disable_paste_burst: true,
        animations_enabled: false,
        skills: None,
    });
    let tasks = (1..=count)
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
    (pane, rx, tasks)
}

#[test]
fn switching_agents_preserves_footer_alignment_and_visible_selection() {
    let (mut pane, mut rx, tasks) = panel_fixture(/*count*/ 6);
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

fn workflow(id: &str) -> WorkflowSnapshot {
    WorkflowSnapshot {
        id: id.into(),
        name: "fake-review".into(),
        description: "Review the changes".into(),
        status: codex_protocol::workflow::WorkflowStatus::Running,
        started_at: 1,
        ended_at: None,
        finished: 1,
        total: 2,
        message: "Checking tests".into(),
    }
}

#[test]
fn idle_shell_footer_offers_task_management() {
    let (mut pane, mut rx, tasks) = panel_fixture(/*count*/ 0);
    pane.set_permission_mode_badge(Some(super::super::PermissionModeBadge::FullAccess));
    pane.set_background_tasks_footer_state(super::super::BackgroundTasksFooterState {
        background_terminal_count: 1,
        ..Default::default()
    });
    let (buf, idle) = draw(&pane, /*width*/ 70);
    let y = buf.area.bottom() - 1;
    let pos = Position::new(/*x*/ 22, y);
    pane.handle_agent_panel_click(Position::new(/*x*/ 4, y), &tasks);
    assert!(rx.try_recv().is_err());
    assert!(pane.update_agent_panel_hover(Some(pos)));
    let (hover, _) = draw(&pane, /*width*/ 70);
    assert!(hover[pos].modifier.contains(Modifier::REVERSED));
    assert_eq!(hover[pos].bg, buf[pos].bg);
    pane.handle_agent_panel_click(pos, &tasks);
    assert!(matches!(rx.try_recv(), Ok(AppEvent::OpenTasksView { .. })));
    assert!(pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks));
    assert!(rx.try_recv().is_err());
    pane.pre_draw_tick();
    let (selected, focused) = draw(&pane, /*width*/ 70);
    assert!(selected[pos].modifier.contains(Modifier::REVERSED));
    assert!(!selected[(4, y)].modifier.contains(Modifier::REVERSED));
    assert!(pane.handle_agent_panel_key(KeyCode::Up.into(), &tasks));
    assert_eq!(draw(&pane, /*width*/ 70).1, idle);
    assert!(pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks));
    assert!(pane.handle_agent_panel_key(KeyCode::Enter.into(), &tasks));
    assert!(matches!(rx.try_recv(), Ok(AppEvent::OpenTasksView { .. })));
    insta::assert_snapshot!(format!("Idle\n{idle}\nSelected\n{focused}"));
}

#[test]
fn narrow_shell_count_releases_focus_when_tasks_disappear() {
    let (mut pane, mut rx, tasks) = panel_fixture(/*count*/ 0);
    pane.set_permission_mode_badge(Some(super::super::PermissionModeBadge::Workspace));
    let width = 36;
    let height = pane.desired_height(width);
    pane.set_background_tasks_footer_state(super::super::BackgroundTasksFooterState {
        background_terminal_count: 2,
        ..Default::default()
    });
    assert_eq!(pane.desired_height(width), height);
    let (_, idle) = draw(&pane, width);
    assert!(pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks));
    let (focused, selected) = draw(&pane, width);
    assert_eq!(selected, idle);
    assert!(
        focused[(18, height - 1)]
            .modifier
            .contains(Modifier::REVERSED)
    );
    pane.set_background_tasks_footer_state(Default::default());
    assert!(!pane.composer.agent_panel.focused());
    assert!(!pane.handle_agent_panel_key(KeyCode::Enter.into(), &tasks));
    assert!(rx.try_recv().is_err());
    insta::assert_snapshot!(format!("Idle\n{idle}\nSelected\n{selected}"));
}

#[test]
fn down_highlights_background_tasks_even_with_only_subagents() {
    let (mut pane, mut rx, tasks) = panel_fixture(/*count*/ 1);
    pane.composer.agent_panel.sync(&tasks, /*now_ms*/ 3000);
    pane.set_background_tasks_footer_state(super::super::BackgroundTasksFooterState {
        background_agent_count: 1,
        ..Default::default()
    });
    let (idle, _) = draw(&pane, /*width*/ 70);
    assert!(pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks));
    let (focused, text) = draw(&pane, /*width*/ 70);
    let y = focused.area.bottom() - 4;
    let pos = (6, y);
    let mut expected = idle[pos].clone();
    expected.modifier.insert(Modifier::REVERSED);
    assert_eq!(focused[pos], expected);
    assert!(pane.handle_agent_panel_key(KeyCode::Enter.into(), &tasks));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::OpenTasksView {
            initial_tab: super::super::TasksViewTab::All
        })
    ));
    insta::assert_snapshot!(text);
}

#[test]
fn workflow_click_and_enter_target_the_run_and_hide_its_agents() {
    let (mut pane, mut rx, mut tasks) = panel_fixture(/*count*/ 1);
    let run = workflow("wf-832f66d3-621f-4fd8-974f-b70cf5f445ab");
    let child = tasks.get_mut("agent-1").unwrap();
    child.tool_call_id = format!("{}-0", run.id);
    child.is_backgrounded = false;
    pane.sync_panel_workflows(&HashMap::from([(run.id.clone(), run.clone())]));
    pane.sync_agent_panel(&tasks);
    pane.set_background_tasks_footer_state(super::super::BackgroundTasksFooterState {
        background_workflow_count: 1,
        ..Default::default()
    });
    let (buf, idle) = draw(&pane, /*width*/ 72);
    pane.handle_agent_panel_click(Position::new(/*x*/ 6, buf.area.bottom() - 1), &tasks);
    assert!(matches!(rx.try_recv(),Ok(AppEvent::OpenWorkflow {id}) if id==run.id));
    assert!(pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks));
    assert!(pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks));
    let (_, focused) = draw(&pane, /*width*/ 72);
    assert!(pane.handle_agent_panel_key(KeyCode::Enter.into(), &tasks));
    assert!(matches!(rx.try_recv(),Ok(AppEvent::OpenWorkflow {id}) if id==run.id));
    insta::assert_snapshot!(format!("Running\n{idle}\nSelected\n{focused}"));
}

#[test]
fn mixed_panel_follows_selected_workflow_across_updates() {
    let (mut pane, mut rx, tasks) = panel_fixture(/*count*/ 1);
    let mut runs = HashMap::from([("a".into(), workflow("a")), ("b".into(), workflow("b"))]);
    runs.get_mut("b").unwrap().name = "second-review".into();
    pane.sync_panel_workflows(&runs);
    pane.composer.agent_panel.sync(&tasks, /*now_ms*/ 3000);
    pane.set_background_tasks_footer_state(super::super::BackgroundTasksFooterState {
        background_agent_count: 1,
        background_terminal_count: 1,
        background_workflow_count: 2,
        ..Default::default()
    });
    pane.set_permission_mode_badge(Some(super::super::PermissionModeBadge::Workspace));
    pane.set_status_line_enabled(/*enabled*/ true);
    pane.set_status_line(Some("model · 1M".into()));
    let (buf, idle) = draw(&pane, /*width*/ 62);
    pane.handle_agent_panel_click(Position::new(/*x*/ 20, buf.area.bottom() - 5), &tasks);
    assert!(matches!(rx.try_recv(), Ok(AppEvent::OpenTasksView { .. })));
    for _ in 0..3 {
        assert!(pane.handle_agent_panel_key(KeyCode::Down.into(), &tasks));
    }
    let (_, text) = draw(&pane, /*width*/ 62);
    runs.remove("a");
    pane.sync_panel_workflows(&runs);
    assert!(pane.handle_agent_panel_key(KeyCode::Enter.into(), &tasks));
    assert!(matches!(rx.try_recv(),Ok(AppEvent::OpenWorkflow {id}) if id=="b"));
    insta::assert_snapshot!(format!("Idle\n{idle}\nSelected\n{text}"));
}
