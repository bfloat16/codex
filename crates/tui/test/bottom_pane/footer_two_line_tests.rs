use super::*;
use crate::bottom_pane::footer::FooterKeyHints;
use crate::bottom_pane::footer::render_footer_line;
use crate::key_hint;
use crossterm::event::KeyCode;
use pretty_assertions::assert_eq;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Constraint;
use ratatui::layout::Layout;
use ratatui::layout::Rect;
use ratatui::text::Line;

fn base_props() -> FooterProps {
    FooterProps {
        mode: FooterMode::ComposerEmpty,
        esc_backtrack_hint: false,
        use_shift_enter_hint: false,
        is_task_running: false,
        queue_submissions: false,
        collaboration_modes_enabled: true,
        is_wsl: false,
        quit_shortcut_key: key_hint::ctrl(KeyCode::Char('c')),
        status_line_value: Some(Line::from("gpt-5.4 · high · codex · 100% left")),
        status_line_enabled: true,
        key_hints: FooterKeyHints {
            agents: Some(key_hint::plain(KeyCode::Left).into()),
            ..FooterKeyHints::default_bindings()
        },
        active_agent_label: None,
        permission_mode_badge: Some(PermissionModeBadge::FullAccess),
        background_tasks: BackgroundTasksFooterState::default(),
        background_tasks_disabled: false,
    }
}

fn render_two_line_snapshot(
    props: &FooterProps,
    collaboration_mode: Option<CollaborationModeIndicator>,
    width: u16,
) -> String {
    let height = if uses_two_line_footer(props) { 2 } else { 1 };
    let show_cycle_hint = !props.is_task_running && collaboration_mode.is_some();
    let show_queue_hint = props.mode == FooterMode::ComposerHasDraft && props.is_task_running;
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| {
            let area = Rect::new(0, 0, width, height);
            let available_width = width.saturating_sub(2) as usize;
            if uses_two_line_footer(props) {
                let [row1, row2] =
                    Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
                if let Some(status) = status_line_row(props) {
                    render_footer_line(
                        row1,
                        frame.buffer_mut(),
                        truncate_line_with_ellipsis_if_overflow(status, available_width),
                    );
                }
                let action = build_action_row_left(
                    props,
                    ActionRowLayoutParams {
                        collaboration_mode_indicator: collaboration_mode,
                        show_cycle_hint,
                        show_shortcuts_hint: true,
                        show_queue_hint,
                        two_line_active: true,
                    },
                    available_width,
                );
                render_footer_line(row2, frame.buffer_mut(), action);
            } else {
                let action = build_action_row_left(
                    props,
                    ActionRowLayoutParams {
                        collaboration_mode_indicator: collaboration_mode,
                        show_cycle_hint,
                        show_shortcuts_hint: true,
                        show_queue_hint,
                        two_line_active: false,
                    },
                    available_width,
                );
                render_footer_line(area, frame.buffer_mut(), action);
            }
        })
        .expect("draw footer");
    let backend = terminal.backend();
    format!("{backend}")
}

#[test]
fn two_line_footer_idle_full_access_with_agents() {
    let props = base_props();
    assert!(uses_two_line_footer(&props));
    let rendered =
        render_two_line_snapshot(&props, /*collaboration_mode*/ None, /*width*/ 90);
    insta::assert_snapshot!(rendered);
}

#[test]
fn two_line_footer_running_foreground_shows_ctrl_b_hint() {
    let mut props = base_props();
    props.is_task_running = true;
    props.background_tasks.background_hint_at = Some(Instant::now());
    let rendered =
        render_two_line_snapshot(&props, /*collaboration_mode*/ None, /*width*/ 90);
    insta::assert_snapshot!(rendered);
}

#[test]
fn two_line_footer_idle_with_background_terminal() {
    let mut props = base_props();
    props.background_tasks.background_terminal_count = 1;
    let rendered =
        render_two_line_snapshot(&props, /*collaboration_mode*/ None, /*width*/ 90);
    insta::assert_snapshot!(rendered);
}

#[test]
fn two_line_footer_idle_with_background_agent() {
    let mut props = base_props();
    props.background_tasks.background_agent_count = 1;
    let rendered =
        render_two_line_snapshot(&props, /*collaboration_mode*/ None, /*width*/ 90);
    insta::assert_snapshot!(rendered);
}

#[test]
fn two_line_footer_idle_with_mixed_background_tasks() {
    let mut props = base_props();
    props.background_tasks.background_terminal_count = 1;
    props.background_tasks.background_agent_count = 2;
    let rendered =
        render_two_line_snapshot(&props, /*collaboration_mode*/ None, /*width*/ 90);
    insta::assert_snapshot!(rendered);
}

#[test]
fn two_line_footer_idle_with_background_mcp_task() {
    let mut props = base_props();
    props.background_tasks.background_mcp_count = 1;
    let rendered =
        render_two_line_snapshot(&props, /*collaboration_mode*/ None, /*width*/ 90);
    assert!(rendered.contains("1 MCP task"));
    assert!(rendered.contains("to manage"));
}

#[test]
fn two_line_footer_idle_with_all_three_background_task_kinds() {
    let mut props = base_props();
    props.background_tasks.background_terminal_count = 1;
    props.background_tasks.background_agent_count = 1;
    props.background_tasks.background_mcp_count = 2;
    let rendered =
        render_two_line_snapshot(&props, /*collaboration_mode*/ None, /*width*/ 110);
    assert!(rendered.contains("↳ 4 background"));
    assert!(rendered.contains("to manage"));
}

#[test]
fn two_line_footer_running_with_multiple_background_terminals_omits_esc_stop() {
    let mut props = base_props();
    props.is_task_running = true;
    props.background_tasks.background_terminal_count = 2;
    let rendered = render_two_line_snapshot(
        &props,
        Some(CollaborationModeIndicator::Plan),
        /*width*/ 90,
    );
    insta::assert_snapshot!(rendered);
}

#[test]
fn two_line_footer_compacts_gracefully_on_narrow_width() {
    let mut props = base_props();
    props.background_tasks.background_terminal_count = 1;
    let rendered =
        render_two_line_snapshot(&props, /*collaboration_mode*/ None, /*width*/ 48);
    insta::assert_snapshot!(rendered);
}

#[test]
fn narrow_action_row_drops_right_indicator_before_truncating_background_status() {
    let mut props = base_props();
    props.is_task_running = true;
    props.background_tasks.background_hint_at = Some(Instant::now());
    let layout = layout_action_row_with_right(
        &props,
        ActionRowLayoutParams {
            collaboration_mode_indicator: None,
            show_cycle_hint: false,
            show_shortcuts_hint: false,
            show_queue_hint: false,
            two_line_active: true,
        },
        /*available_width*/ 50,
        /*max_left_for_right*/ Some(20),
    );
    assert!(!layout.show_right);
    let text: String = layout
        .left
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(text.contains("Full Access"));
    assert!(text.contains("to background"));
}

#[test]
fn single_line_fallback_when_status_line_disabled() {
    let mut props = base_props();
    props.status_line_enabled = false;
    props.background_tasks.background_terminal_count = 1;
    assert!(!uses_two_line_footer(&props));
    let rendered =
        render_two_line_snapshot(&props, /*collaboration_mode*/ None, /*width*/ 80);
    assert!(rendered.contains("1 shell"));
    assert!(rendered.contains("esc to stop"));
}

#[test]
fn permission_badge_parses_all_known_labels() {
    assert_eq!(
        PermissionModeBadge::from_label("Plan Mode"),
        PermissionModeBadge::Plan
    );
    assert_eq!(
        PermissionModeBadge::from_label("Full Access     "),
        PermissionModeBadge::FullAccess
    );
    assert_eq!(
        PermissionModeBadge::from_label("Ask For Approval"),
        PermissionModeBadge::AskForApproval
    );
    assert_eq!(
        PermissionModeBadge::from_label("Approval For Me "),
        PermissionModeBadge::ApprovalForMe
    );
    assert_eq!(
        PermissionModeBadge::from_label("Read Only       "),
        PermissionModeBadge::ReadOnly
    );
    assert_eq!(
        PermissionModeBadge::from_label("Custom permissions"),
        PermissionModeBadge::Custom("Custom permissions".to_string())
    );
}

#[test]
fn two_line_footer_monitor_count_and_draft_shortcut() {
    let mut props = base_props();
    props.background_tasks.background_monitor_count = 1;
    let idle =
        render_two_line_snapshot(&props, /*collaboration_mode*/ None, /*width*/ 90);
    props.mode = FooterMode::ComposerHasDraft;
    let draft =
        render_two_line_snapshot(&props, /*collaboration_mode*/ None, /*width*/ 90);
    insta::assert_snapshot!(format!("{idle}\n{draft}"));
}
