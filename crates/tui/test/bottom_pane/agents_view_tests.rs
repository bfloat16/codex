use super::*;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::render::renderable::Renderable;
use codex_app_server_protocol::SubagentDefinitionSummary;
use codex_app_server_protocol::SubagentTask;
use codex_app_server_protocol::SubagentTaskStatus;
use codex_app_server_protocol::SubagentTranscriptEntry;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use tokio::sync::mpsc::unbounded_channel;

fn sample_tasks() -> Vec<SubagentTask> {
    vec![
        SubagentTask {
            agent_id: "019a0000-0000-7000-8000-000000000001".to_string(),
            tool_call_id: "call-1".to_string(),
            agent_type: "Explore".to_string(),
            name: Some("scout".to_string()),
            description: "Inspect TUI layout".to_string(),
            prompt: "Find footer and popup rendering code".to_string(),
            model: Some("gpt-5.4-mini".to_string()),
            status: SubagentTaskStatus::Running,
            is_backgrounded: true,
            started_at_ms: 1_000,
            ended_at_ms: None,
            tool_use_count: 4,
            total_tokens: 8_200,
            last_activity: Some("Shell: rg -n \"footer\" crates/tui".to_string()),
            recent_activities: vec![
                "Shell: rg -n \"footer\" crates/tui".to_string(),
                "Shell: ls crates/tui/src/bottom_pane".to_string(),
            ],
            result_preview: None,
            error: None,
            worktree_path: None,
            worktree_branch: None,
            output_file: None,
        },
        SubagentTask {
            agent_id: "019a0000-0000-7000-8000-000000000002".to_string(),
            tool_call_id: "call-2".to_string(),
            agent_type: "Plan".to_string(),
            name: None,
            description: "Design refactor stages".to_string(),
            prompt: "Draft a staged rollout".to_string(),
            model: None,
            status: SubagentTaskStatus::Completed,
            is_backgrounded: false,
            started_at_ms: 500,
            ended_at_ms: Some(4_800),
            tool_use_count: 2,
            total_tokens: 5_100,
            last_activity: None,
            recent_activities: Vec::new(),
            result_preview: Some("Stage 1: protocol. Stage 2: core. Stage 3: TUI.".to_string()),
            error: None,
            worktree_path: Some("/tmp/wt-plan".to_string()),
            worktree_branch: Some("codex/agent-plan".to_string()),
            output_file: None,
        },
    ]
}

fn sample_roles() -> Vec<SubagentDefinitionSummary> {
    vec![
        SubagentDefinitionSummary {
            agent_type: "general-purpose".to_string(),
            description: "General-purpose coding and research agent".to_string(),
            is_built_in: true,
            model: None,
            tools_summary: "All tools".to_string(),
            background: false,
            isolation: None,
        },
        SubagentDefinitionSummary {
            agent_type: "Explore".to_string(),
            description: "Fast read-only codebase exploration agent".to_string(),
            is_built_in: true,
            model: Some("gpt-5.4-mini".to_string()),
            tools_summary: "All tools except agent, apply_patch, write_file, edit_file".to_string(),
            background: false,
            isolation: None,
        },
        SubagentDefinitionSummary {
            agent_type: "security-reviewer".to_string(),
            description: "Custom TOML security audit role".to_string(),
            is_built_in: false,
            model: Some("gpt-5.4".to_string()),
            tools_summary: "All tools except apply_patch".to_string(),
            background: true,
            isolation: Some("worktree".to_string()),
        },
    ]
}

fn render_view(view: &AgentsView, width: u16) -> String {
    let height = view.desired_height(width).max(1);
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| {
            let area = Rect::new(0, 0, width, height);
            view.render(area, frame.buffer_mut());
        })
        .expect("draw agents view");
    format!("{}", terminal.backend())
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

#[test]
fn agents_view_running_library_and_detail_snapshots_and_navigation() {
    let (tx, mut rx) = unbounded_channel();
    let mut view = AgentsView::new(sample_tasks(), sample_roles(), AppEventSender::new(tx));

    // 1. Running tab snapshot
    insta::assert_snapshot!("agents_view_running_tab", render_view(&view, /*width*/ 92));

    // 2. Press Enter on the running task -> opens TaskDetail & emits ReadSubagentDetail
    view.handle_key_event(key(KeyCode::Enter));
    let event = rx.try_recv().expect("ReadSubagentDetail event");
    assert!(matches!(
        event,
        AppEvent::ReadSubagentDetail { ref agent_id }
            if agent_id == "019a0000-0000-7000-8000-000000000001"
    ));
    let detail_task = sample_tasks().remove(0);
    view.apply_task_detail(
        detail_task,
        vec![
            SubagentTranscriptEntry {
                role: "user".to_string(),
                text: "Find footer and popup rendering code".to_string(),
            },
            SubagentTranscriptEntry {
                role: "assistant".to_string(),
                text: "Found footer_two_line.rs and agents_view.rs.".to_string(),
            },
        ],
    );
    insta::assert_snapshot!("agents_view_task_detail", render_view(&view, /*width*/ 92));

    // 3. Press 'x' to stop running task -> emits StopSubagent
    view.handle_key_event(key(KeyCode::Char('x')));
    let stop_event = rx.try_recv().expect("StopSubagent event");
    assert!(matches!(
        stop_event,
        AppEvent::StopSubagent { ref agent_id }
            if agent_id == "019a0000-0000-7000-8000-000000000001"
    ));

    // 4. Press Esc back to list, Tab to Library tab
    view.handle_key_event(key(KeyCode::Esc));
    view.handle_key_event(key(KeyCode::Tab));
    assert_eq!(view.active_tab, AgentsViewTab::Library);
    insta::assert_snapshot!("agents_view_library_tab", render_view(&view, /*width*/ 92));

    // 5. Move down twice to custom role and press Enter -> RoleDetail
    view.handle_key_event(key(KeyCode::Down));
    view.handle_key_event(key(KeyCode::Down));
    view.handle_key_event(key(KeyCode::Enter));
    insta::assert_snapshot!("agents_view_role_detail", render_view(&view, /*width*/ 92));

    // 6. Press 'q' -> closes view
    view.handle_key_event(key(KeyCode::Char('q')));
    assert!(view.is_complete());
}

#[test]
fn agents_view_descriptions_only_elide_when_screen_overflows() {
    let (tx, _rx) = unbounded_channel();
    let long_task_desc =
        "Review all bottom-pane views so subagent descriptions never truncate prematurely";
    let long_role_desc =
        "Comprehensive codebase research and architecture analysis agent with full read-only tools";

    let mut tasks = sample_tasks();
    tasks[0].description = long_task_desc.to_string();
    let mut roles = sample_roles();
    roles[0].description = long_role_desc.to_string();

    let mut view = AgentsView::new(tasks, roles, AppEventSender::new(tx));

    // Wide terminal on Running tab: full description and stats fit with no ellipsis.
    let running_wide = render_view(&view, /*width*/ 160);
    assert!(running_wide.contains(long_task_desc), "{running_wide}");
    assert!(!running_wide.contains('…'), "{running_wide}");
    assert!(!running_wide.contains("..."), "{running_wide}");

    // Narrow terminal on Running tab: elides description with '…' while keeping stats intact.
    let running_narrow = render_view(&view, /*width*/ 76);
    assert!(running_narrow.contains('…'), "{running_narrow}");
    assert!(running_narrow.contains("4 tools"), "{running_narrow}");

    // Wide terminal on Library tab: full role description fits with no ellipsis.
    view.handle_key_event(key(KeyCode::Tab));
    let library_wide = render_view(&view, /*width*/ 160);
    assert!(library_wide.contains(long_role_desc), "{library_wide}");
    assert!(!library_wide.contains('…'), "{library_wide}");
    assert!(!library_wide.contains("..."), "{library_wide}");
}
