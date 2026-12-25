//! Rendering logic for the Claude Code-aligned `/agents` bottom-pane view.

use super::AgentsView;
use super::AgentsViewScreen;
use super::AgentsViewTab;
use crate::bottom_pane::selection_popup_common::render_menu_surface;
use crate::history_cell::format_compact_duration_ms;
use crate::history_cell::format_compact_tokens;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::text_formatting::truncate_text;
use codex_app_server_protocol::SubagentTaskStatus;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Widget;

pub(super) const MAX_VISIBLE_ROWS: usize = 10;
const MAX_VIEW_HEIGHT: u16 = 20;
// Menu surface consumes 2 vertical rows of padding, leaving at most 18 content rows.
const MAX_CONTENT_ROWS: usize = (MAX_VIEW_HEIGHT as usize).saturating_sub(2);

pub(super) fn desired_height(view: &AgentsView, width: u16) -> u16 {
    let lines = build_lines(view, width.saturating_sub(4) as usize);
    // +2 for menu surface vertical padding
    (lines.len() as u16).saturating_add(2).min(MAX_VIEW_HEIGHT)
}

pub(super) fn render(view: &AgentsView, area: Rect, buf: &mut Buffer) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let content_area = render_menu_surface(area, buf);
    if content_area.height == 0 || content_area.width == 0 {
        return;
    }
    let lines = build_lines(view, content_area.width as usize);
    Paragraph::new(lines).render(content_area, buf);
}

fn build_lines(view: &AgentsView, max_width: usize) -> Vec<Line<'static>> {
    match &view.screen {
        AgentsViewScreen::List => build_list_lines(view, max_width),
        AgentsViewScreen::TaskDetail {
            agent_id,
            loading,
            transcript,
            error,
            scroll,
        } => build_task_detail_lines(
            view,
            agent_id,
            *loading,
            transcript,
            error.as_deref(),
            *scroll,
            max_width,
        ),
        AgentsViewScreen::RoleDetail { agent_type } => {
            build_role_detail_lines(view, agent_type, max_width)
        }
    }
}

fn build_list_lines(view: &AgentsView, max_width: usize) -> Vec<Line<'static>> {
    let running_total = view.total_running_count();
    let running_tab_label = if running_total > 0 {
        format!("Running ({running_total})")
    } else {
        "Running".to_string()
    };
    let library_tab_label = format!("Library ({})", view.available_agents.len());

    let running_span = if view.active_tab == AgentsViewTab::Running {
        format!("[{running_tab_label}]").cyan().bold()
    } else {
        running_tab_label.dim()
    };
    let library_span = if view.active_tab == AgentsViewTab::Library {
        format!("[{library_tab_label}]").cyan().bold()
    } else {
        library_tab_label.dim()
    };

    let mut lines = vec![
        Line::from(vec![
            "Agents".bold(),
            "  ".into(),
            running_span,
            "  ".into(),
            library_span,
        ]),
        Line::from(""),
    ];

    match view.active_tab {
        AgentsViewTab::Running => {
            let rows = view.visible_running_rows();
            if rows.is_empty() {
                lines.push(Line::from(
                    "  No running or recent subagents in this session.".dim(),
                ));
                lines.push(Line::from(
                    "  Press Tab to browse available agent types in Library.".dim(),
                ));
            } else {
                let selected = view.running_scroll.selected_idx.unwrap_or(0);
                let visible_start = view.running_scroll.scroll_top.min(rows.len());
                let visible_end = (visible_start + MAX_VISIBLE_ROWS).min(rows.len());
                let mut printed_completed_header = false;
                for (idx, task) in rows
                    .iter()
                    .enumerate()
                    .skip(visible_start)
                    .take(visible_end - visible_start)
                {
                    if task.status != SubagentTaskStatus::Running && !printed_completed_header {
                        printed_completed_header = true;
                        if idx > visible_start {
                            lines.push(Line::from(""));
                        }
                        lines.push(Line::from("  Recently completed".dim().bold()));
                    }
                    let is_selected = idx == selected;
                    let prefix = if is_selected { "› " } else { "  " };
                    let (icon, icon_style) = match task.status {
                        SubagentTaskStatus::Running => ("▶", "running"),
                        SubagentTaskStatus::Completed => ("✓", "completed"),
                        SubagentTaskStatus::Failed => ("✗", "failed"),
                        SubagentTaskStatus::Killed => ("■", "killed"),
                    };
                    let icon_span = match icon_style {
                        "running" => icon.cyan(),
                        "completed" => icon.green(),
                        "failed" => icon.red(),
                        _ => icon.dim(),
                    };
                    let (label, type_suffix) = match task.name.as_deref() {
                        Some(name) if !name.trim().is_empty() && name != task.agent_type => {
                            (name.to_string(), format!(" ({}) ", task.agent_type))
                        }
                        _ => (task.agent_type.clone(), " ".to_string()),
                    };
                    let mode_tag = if task.is_backgrounded { "bg" } else { "fg" };
                    let stats = format!(
                        "{} · {} tools · {} tok",
                        mode_tag,
                        task.tool_use_count,
                        format_compact_tokens(task.total_tokens)
                    );
                    let spans = vec![
                        if is_selected {
                            prefix.cyan().bold()
                        } else {
                            prefix.into()
                        },
                        icon_span,
                        " ".into(),
                        if is_selected {
                            label.bold()
                        } else {
                            label.into()
                        },
                        type_suffix.dim(),
                        truncate_text(&task.description, 36).into(),
                        " · ".dim(),
                        stats.dim(),
                    ];
                    lines.push(truncate_line_with_ellipsis_if_overflow(
                        Line::from(spans),
                        max_width,
                    ));
                }
            }
            lines.push(Line::from(""));
            lines.push(truncate_line_with_ellipsis_if_overflow(
                Line::from(vec![
                    "Tab".bold(),
                    " switch tab · ".dim(),
                    "Enter".bold(),
                    " inspect · ".dim(),
                    "x".bold(),
                    " stop · ".dim(),
                    "r".bold(),
                    " refresh · ".dim(),
                    "Esc".bold(),
                    " close".dim(),
                ]),
                max_width,
            ));
        }
        AgentsViewTab::Library => {
            if view.available_agents.is_empty() {
                lines.push(Line::from("  No agent roles configured.".dim()));
            } else {
                let selected = view.library_scroll.selected_idx.unwrap_or(0);
                let visible_start = view
                    .library_scroll
                    .scroll_top
                    .min(view.available_agents.len());
                let visible_end =
                    (visible_start + MAX_VISIBLE_ROWS).min(view.available_agents.len());
                for (idx, role) in view
                    .available_agents
                    .iter()
                    .enumerate()
                    .skip(visible_start)
                    .take(visible_end - visible_start)
                {
                    let is_selected = idx == selected;
                    let prefix = if is_selected { "› " } else { "  " };
                    let running_n = view.running_count_for_role(&role.agent_type);
                    let source_tag = if role.is_built_in {
                        "built-in"
                    } else {
                        "custom"
                    };
                    let mut spans: Vec<Span<'static>> = vec![
                        if is_selected {
                            prefix.cyan().bold()
                        } else {
                            prefix.into()
                        },
                        if is_selected {
                            role.agent_type.clone().bold()
                        } else {
                            role.agent_type.clone().into()
                        },
                        format!(" ({source_tag})").dim(),
                    ];
                    if running_n > 0 {
                        spans.push(format!(" ● {running_n} running").cyan());
                    }
                    if let Some(model) = role.model.as_deref() {
                        spans.push(format!(" · {model}").dim());
                    }
                    spans.push(" · ".dim());
                    spans.push(truncate_text(&role.description, 44).dim());
                    lines.push(truncate_line_with_ellipsis_if_overflow(
                        Line::from(spans),
                        max_width,
                    ));
                }
            }
            lines.push(Line::from(""));
            lines.push(truncate_line_with_ellipsis_if_overflow(
                Line::from(vec![
                    "Tab".bold(),
                    " switch tab · ".dim(),
                    "Enter".bold(),
                    " details · ".dim(),
                    "Esc".bold(),
                    " close".dim(),
                ]),
                max_width,
            ));
        }
    }

    lines
}

fn build_task_detail_lines(
    view: &AgentsView,
    agent_id: &str,
    loading: bool,
    transcript: &[codex_app_server_protocol::SubagentTranscriptEntry],
    error: Option<&str>,
    scroll: usize,
    max_width: usize,
) -> Vec<Line<'static>> {
    let Some(task) = view.tasks.iter().find(|t| t.agent_id == agent_id) else {
        return vec![
            Line::from("Subagent not found.".red()),
            Line::from("Press Esc to go back.".dim()),
        ];
    };

    let title = task.name.as_deref().unwrap_or(task.agent_type.as_str());
    let status_span = match task.status {
        SubagentTaskStatus::Running => "running".cyan().bold(),
        SubagentTaskStatus::Completed => "completed".green().bold(),
        SubagentTaskStatus::Failed => "failed".red().bold(),
        SubagentTaskStatus::Killed => "stopped".dim().bold(),
    };
    let mut lines = vec![
        truncate_line_with_ellipsis_if_overflow(
            Line::from(vec![
                "Agent: ".dim(),
                title.to_string().bold(),
                format!(" ({}) · ", task.agent_type).dim(),
                status_span,
            ]),
            max_width,
        ),
        truncate_line_with_ellipsis_if_overflow(
            Line::from(vec!["Task: ".dim(), task.description.clone().into()]),
            max_width,
        ),
    ];

    let mut meta = vec![
        format!("id {}", truncate_text(&task.agent_id, 12)),
        format!("{} tool uses", task.tool_use_count),
        format!("{} tokens", format_compact_tokens(task.total_tokens)),
    ];
    if let Some(ended_at) = task.ended_at_ms {
        meta.push(format_compact_duration_ms(
            ended_at.saturating_sub(task.started_at_ms),
        ));
    }
    if let Some(model) = task.model.as_deref() {
        meta.push(model.to_string());
    }
    lines.push(truncate_line_with_ellipsis_if_overflow(
        Line::from(meta.join(" · ").dim()),
        max_width,
    ));

    if let Some(wt) = task.worktree_path.as_deref() {
        lines.push(truncate_line_with_ellipsis_if_overflow(
            Line::from(vec!["Worktree: ".dim(), wt.to_string().cyan()]),
            max_width,
        ));
    }

    lines.push(Line::from(""));

    let mut body: Vec<Line<'static>> = Vec::new();
    if let Some(err) = error {
        body.push(truncate_line_with_ellipsis_if_overflow(
            Line::from(vec!["Error: ".red(), err.to_string().red()]),
            max_width,
        ));
    } else if loading {
        body.push(Line::from("Loading transcript…".dim()));
    } else {
        if !task.recent_activities.is_empty() && task.status == SubagentTaskStatus::Running {
            body.push(Line::from("Recent activity".dim().bold()));
            for act in &task.recent_activities {
                body.push(truncate_line_with_ellipsis_if_overflow(
                    Line::from(vec!["  • ".dim(), act.clone().into()]),
                    max_width,
                ));
            }
            body.push(Line::from(""));
        }
        if !transcript.is_empty() {
            body.push(Line::from("Transcript".dim().bold()));
            for entry in transcript {
                let role_label = if entry.role == "assistant" {
                    "assistant: ".cyan()
                } else {
                    "user: ".dim()
                };
                for (i, line_str) in entry.text.lines().take(4).enumerate() {
                    let prefix = if i == 0 {
                        role_label.clone()
                    } else {
                        "  ".into()
                    };
                    body.push(truncate_line_with_ellipsis_if_overflow(
                        Line::from(vec![prefix, line_str.to_string().into()]),
                        max_width,
                    ));
                }
            }
        } else if let Some(result) = task.result_preview.as_deref() {
            body.push(Line::from("Result".dim().bold()));
            for line_str in result.lines().take(8) {
                body.push(truncate_line_with_ellipsis_if_overflow(
                    Line::from(line_str.to_string()),
                    max_width,
                ));
            }
        } else if let Some(err) = task.error.as_deref() {
            body.push(truncate_line_with_ellipsis_if_overflow(
                Line::from(vec!["Error: ".red(), err.to_string().red()]),
                max_width,
            ));
        } else {
            body.push(Line::from("No transcript entries yet.".dim()));
        }
    }

    // Reserve 2 rows for the blank separator + keyboard hint footer so the footer is never clipped.
    let footer_rows = 2usize;
    let body_budget = MAX_CONTENT_ROWS
        .saturating_sub(lines.len().saturating_add(footer_rows))
        .max(1);
    let max_scroll = body.len().saturating_sub(body_budget);
    view.last_detail_max_scroll.set(max_scroll);
    let offset = scroll.min(max_scroll);
    lines.extend(body.into_iter().skip(offset).take(body_budget));

    lines.push(Line::from(""));
    let mut hints = vec![
        "←/Esc".bold(),
        " back · ".dim(),
        "↑/↓".bold(),
        " scroll".dim(),
    ];
    if task.status == SubagentTaskStatus::Running {
        hints.push(" · ".dim());
        hints.push("x".bold());
        hints.push(" stop".dim());
    }
    lines.push(truncate_line_with_ellipsis_if_overflow(
        Line::from(hints),
        max_width,
    ));
    lines
}

fn build_role_detail_lines(
    view: &AgentsView,
    agent_type: &str,
    max_width: usize,
) -> Vec<Line<'static>> {
    let Some(role) = view
        .available_agents
        .iter()
        .find(|r| r.agent_type == agent_type)
    else {
        return vec![
            Line::from("Agent role not found.".red()),
            Line::from("Press Esc to go back.".dim()),
        ];
    };

    let source = if role.is_built_in {
        "Built-in"
    } else {
        "User TOML role"
    };
    let model = role.model.as_deref().unwrap_or("Inherit from parent");
    let mode = if role.background {
        "Background by default"
    } else {
        "Foreground by default (supports run_in_background)"
    };
    let isolation = role.isolation.as_deref().unwrap_or("Shared workspace");

    vec![
        Line::from(vec![
            "Role: ".dim(),
            role.agent_type.clone().bold(),
            format!(" ({source})").dim(),
        ]),
        Line::from(""),
        truncate_line_with_ellipsis_if_overflow(
            Line::from(vec!["Description: ".dim(), role.description.clone().into()]),
            max_width,
        ),
        truncate_line_with_ellipsis_if_overflow(
            Line::from(vec!["Model: ".dim(), model.to_string().into()]),
            max_width,
        ),
        truncate_line_with_ellipsis_if_overflow(
            Line::from(vec!["Tools: ".dim(), role.tools_summary.clone().cyan()]),
            max_width,
        ),
        truncate_line_with_ellipsis_if_overflow(
            Line::from(vec!["Execution: ".dim(), mode.into()]),
            max_width,
        ),
        truncate_line_with_ellipsis_if_overflow(
            Line::from(vec!["Isolation: ".dim(), isolation.to_string().into()]),
            max_width,
        ),
        Line::from(""),
        Line::from(vec![
            "←/Esc".bold(),
            " back · ".dim(),
            "q".bold(),
            " close".dim(),
        ]),
    ]
}
