use super::*;
use codex_protocol::workflow::WorkflowAgent;
use codex_protocol::workflow::WorkflowAgentStatus;
use codex_protocol::workflow::WorkflowDetail;
use pretty_assertions::assert_eq;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tokio::sync::mpsc::unbounded_channel;

fn workflow() -> WorkflowSnapshot {
    WorkflowSnapshot {
        id: "review-1".into(),
        name: "Review".into(),
        description: "Review the changes".into(),
        status: WorkflowStatus::Running,
        started_at: i64::MAX / 1000 - 5,
        ended_at: None,
        finished: 1,
        total: 2,
        message: "Checking tests".into(),
    }
}

fn detail() -> WorkflowDetail {
    let tests = WorkflowAgent {
        index: 7,
        phase: "Review changes".into(),
        label: "Tests".into(),
        prompt: "Check the tests for gaps".into(),
        status: WorkflowAgentStatus::Running,
        thread_id: Some("thread-7".into()),
        tokens: 1250,
        elapsed_ms: 5300,
        activity: vec!["Read parser_tests.rs".into(), "Running tests".into()],
        result: None,
    };
    let code = WorkflowAgent {
        index: 2,
        label: "Code".into(),
        status: WorkflowAgentStatus::Completed,
        result: Some("No issues".into()),
        ..tests.clone()
    };
    WorkflowDetail {
        task: workflow(),
        phases: vec![tests.phase.clone()],
        agents: vec![code, tests],
        logs: vec!["Started review".into()],
        script: "await agent('Review the changes')".into(),
        result: None,
    }
}

fn render_view(view: &TasksView, width: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, /*height*/ 20)).unwrap();
    terminal
        .draw(|frame| {
            view.render(
                super::super::full_screen::inset(frame.area()),
                frame.buffer_mut(),
            );
        })
        .unwrap();
    terminal.backend().to_string()
}

#[test]
fn workflows_filter_and_group_by_server_and_id() {
    let (tx, _rx) = unbounded_channel();
    let other = McpTask {
        task_id: "review-1".into(),
        server: "docs".into(),
        tool: "lookup".into(),
        arguments_preview: None,
        status: McpTaskStatus::Running,
        is_backgrounded: true,
        started_at_ms: i64::MAX - 5000,
        ended_at_ms: None,
        progress: None,
        total: None,
        progress_message: None,
        result_preview: None,
        error: None,
        output_file: None,
    };
    let archived = WorkflowSnapshot {
        id: "audit-1".into(),
        name: "Audit".into(),
        status: WorkflowStatus::Stopped,
        ended_at: Some(i64::MAX / 1000),
        ..workflow()
    };
    let mut view = TasksView::new(
        vec![],
        vec![],
        vec![other],
        vec![workflow(), archived],
        TasksViewTab::All,
        AppEventSender::new(tx),
    );
    let all = render_view(&view, /*width*/ 80);
    view.select_tab(TasksViewTab::Workflows);
    assert_eq!(
        view.visible_row_ids(),
        vec![
            TaskRowId::Workflow("review-1".into()),
            TaskRowId::Workflow("audit-1".into())
        ]
    );
    insta::assert_snapshot!(format!(
        "/tasks\n{all}\n/workflows\n{}",
        render_view(&view, /*width*/ 80)
    ));
}

fn open_workflow() -> (TasksView, tokio::sync::mpsc::UnboundedReceiver<AppEvent>) {
    let (tx, mut rx) = unbounded_channel();
    let mut view = TasksView::new(
        vec![],
        vec![],
        vec![],
        vec![workflow()],
        TasksViewTab::Workflows,
        AppEventSender::new(tx),
    );
    let AppEvent::ReadWorkflow { request, id } = rx.try_recv().unwrap() else {
        panic!("expected read")
    };
    assert_eq!(id, workflow().id);
    view.apply_workflow_read(request, Ok(detail()));
    (view, rx)
}

#[test]
fn direct_workflow_selection_opens_the_requested_phase_view() {
    let (tx, mut rx) = unbounded_channel();
    let other = WorkflowSnapshot {
        id: "another".into(),
        ..workflow()
    };
    let mut view = TasksView::new(
        vec![],
        vec![],
        vec![],
        vec![other, workflow()],
        TasksViewTab::Workflows,
        AppEventSender::new(tx),
    );
    view.open_workflow(workflow().id);
    let Ok(AppEvent::ReadWorkflow { id, request }) = rx.try_recv() else {
        panic!("expected workflow read")
    };
    assert_eq!(id, workflow().id);
    view.apply_workflow_read(request, Ok(detail()));
    view.apply_workflows(vec![
        workflow(),
        WorkflowSnapshot {
            id: "another".into(),
            status: WorkflowStatus::Completed,
            ended_at: Some(10),
            ..workflow()
        },
    ]);
    assert!(render_view(&view, /*width*/ 80).contains("Review changes  1/2"));
}

#[test]
fn workflow_detail_keeps_tree_when_final_result_arrives() {
    let (mut view, mut rx) = open_workflow();
    let running = render_view(&view, /*width*/ 80);
    let mut completed = detail();
    completed.task.status = WorkflowStatus::Completed;
    completed.task.ended_at = Some(i64::MAX / 1000);
    completed.task.message = "Review complete".into();
    completed.task.finished = 2;
    completed.agents[1].status = WorkflowAgentStatus::Completed;
    completed.result = Some("All checks passed.".into());
    view.apply_workflows(vec![completed.task.clone()]);
    view.pre_draw_tick(Instant::now());
    let AppEvent::ReadWorkflow { request, .. } = rx.try_recv().unwrap() else {
        panic!("expected final read")
    };
    view.apply_workflow_read(request, Ok(completed));
    insta::assert_snapshot!(format!(
        "Running\n{running}\nCompleted\n{}",
        render_view(&view, /*width*/ 80)
    ));
}

#[test]
fn workflow_columns_preview_the_selection_before_enter() {
    let (mut view, mut rx) = open_workflow();
    view.navigate(KeyCode::Char('r').into());
    let AppEvent::ReadWorkflow { request, .. } = rx.try_recv().unwrap() else {
        panic!("expected refresh")
    };
    let mut updated = detail();
    updated.phases.push("Summarize".into());
    updated.agents.push(WorkflowAgent {
        index: 8,
        phase: "Summarize".into(),
        label: "Report".into(),
        prompt: "Write a summary".into(),
        ..updated.agents[1].clone()
    });
    updated.task.total = 3;
    view.apply_workflows(vec![updated.task.clone()]);
    view.apply_workflow_read(request, Ok(updated));

    let initial = render_view(&view, /*width*/ 112);
    view.navigate(KeyCode::Down.into());
    assert!(render_view(&view, /*width*/ 112).contains("Write a summary"));
    view.navigate(KeyCode::Up.into());
    view.navigate(KeyCode::Right.into());
    view.navigate(KeyCode::Down.into());
    let selected = render_view(&view, /*width*/ 112);
    let narrow = render_view(&view, /*width*/ 42);
    view.navigate(KeyCode::Char('f').into());
    view.navigate(KeyCode::Left.into());
    view.navigate(KeyCode::Right.into());
    assert_eq!(render_view(&view, /*width*/ 112), selected);
    insta::assert_snapshot!(format!("{initial}\n{selected}\n{narrow}"));
}

#[test]
fn workflow_preview_scrolls_without_changing_agents() {
    let (mut view, mut rx) = open_workflow();
    view.navigate(KeyCode::Char('r').into());
    let AppEvent::ReadWorkflow { request, .. } = rx.try_recv().unwrap() else {
        panic!("expected refresh")
    };
    let mut updated = detail();
    updated.agents[0].activity = (1..=30).map(|i| format!("Review item {i}")).collect();
    updated.result = Some("Workflow result".into());
    view.apply_workflow_read(request, Ok(updated));
    view.navigate(KeyCode::Right.into());
    view.navigate(KeyCode::Right.into());
    let top = render_view(&view, /*width*/ 112);
    view.navigate(KeyCode::Down.into());
    assert!(render_view(&view, /*width*/ 112).contains("Preview · 2–"));
    view.navigate(KeyCode::Char('k').into());
    assert_eq!(render_view(&view, /*width*/ 112), top);
    view.navigate(KeyCode::End.into());
    let bottom = render_view(&view, /*width*/ 112);
    assert!(bottom.contains("No issues"));
    view.navigate(KeyCode::Char('l').into());
    let logs = render_view(&view, /*width*/ 80);
    assert!(logs.contains("Workflow result"));
    view.navigate(KeyCode::Esc.into());
    assert_eq!(render_view(&view, /*width*/ 112), top);
    insta::assert_snapshot!(format!("{bottom}\n{logs}"));
}

#[test]
fn workflow_agent_filter_and_transcript() {
    let (mut view, mut rx) = open_workflow();
    view.navigate(KeyCode::Enter.into());
    view.navigate(KeyCode::Char('f').into());
    let filtered = render_view(&view, /*width*/ 80);
    view.navigate(KeyCode::Enter.into());
    let split = render_view(&view, /*width*/ 80);
    let narrow = render_view(&view, /*width*/ 42);
    view.navigate(KeyCode::Char('x').into());
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::ControlWorkflow {
            action: WorkflowAction::Skip { index: 7 },
            ..
        })
    ));
    insta::assert_snapshot!(format!("{filtered}\n{split}\n{narrow}"));
}

#[test]
fn workflow_controls_follow_server_state_and_agent_index() {
    let (mut view, mut rx) = open_workflow();
    view.navigate(KeyCode::Char('p').into());
    let AppEvent::ControlWorkflow { id, action } = rx.try_recv().unwrap() else {
        panic!("expected pause");
    };
    assert_eq!(action, WorkflowAction::Pause);
    view.apply_workflow_control(&id, action, Ok("Pausing".into()));
    let AppEvent::ReadWorkflow { request, .. } = rx.try_recv().unwrap() else {
        panic!("expected refresh");
    };
    let mut paused = detail();
    paused.task.status = WorkflowStatus::Paused;
    view.apply_workflows(vec![paused.task.clone()]);
    view.apply_workflow_read(request, Ok(paused));
    view.navigate(KeyCode::Char('p').into());
    let AppEvent::ControlWorkflow { id, action } = rx.try_recv().unwrap() else {
        panic!("expected resume");
    };
    assert_eq!(action, WorkflowAction::Resume);
    view.apply_workflow_control(&id, action, Ok("Resumed".into()));
    let AppEvent::ReadWorkflow { request, .. } = rx.try_recv().unwrap() else {
        panic!("expected refresh");
    };
    view.navigate(KeyCode::Enter.into());
    view.navigate(KeyCode::Char('j').into());
    let mut resumed = detail();
    resumed.agents.reverse();
    view.apply_workflows(vec![resumed.task.clone()]);
    view.apply_workflow_read(request, Ok(resumed));
    view.navigate(KeyCode::Char('r').into());
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::ControlWorkflow {
            action: WorkflowAction::Restart { index: 7 },
            ..
        })
    ));
}

#[test]
fn workflow_save_conflict_and_script() {
    let (mut view, mut rx) = open_workflow();
    view.navigate(KeyCode::Char('v').into());
    let script = render_view(&view, /*width*/ 80);
    for code in [
        KeyCode::Char('s'),
        KeyCode::Tab,
        KeyCode::Char('j'),
        KeyCode::Enter,
    ] {
        view.navigate(code.into());
    }
    let AppEvent::ControlWorkflow { id, action } = rx.try_recv().unwrap() else {
        panic!("expected save")
    };
    let save = |overwrite| WorkflowAction::Save {
        name: "Reviewj".into(),
        project: true,
        overwrite,
    };
    assert_eq!(action, save(/*overwrite*/ false));
    view.apply_workflow_control(&id, action, Err("Workflow already exists".into()));
    let conflict = render_view(&view, /*width*/ 50);
    view.navigate(KeyCode::Enter.into());
    let AppEvent::ControlWorkflow { action, .. } = rx.try_recv().unwrap() else {
        panic!("expected overwrite")
    };
    assert_eq!(action, save(/*overwrite*/ true));
    insta::assert_snapshot!(format!("{script}\n{conflict}"));
}
