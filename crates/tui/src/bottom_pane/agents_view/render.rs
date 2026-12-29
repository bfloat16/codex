//! Rendering logic for the Claude Code-aligned `/agents` bottom-pane view.

use super::AgentsView;
use super::AgentsViewScreen;
use super::AgentsViewTab;
use crate::bottom_pane::selection_popup_common::menu_surface_inset;
use crate::bottom_pane::subagent_render::build_subagent_detail_sections;
use crate::bottom_pane::subagent_render::render_subagent_row;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::style::accent_style;
use crate::text_formatting::collapse_inline;
use codex_app_server_protocol::SubagentTaskStatus;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Widget;

pub(super) const MAX_VISIBLE_ROWS: usize = 10;
const MAX_VIEW_HEIGHT: u16 = 22;
// Menu surface consumes 2 vertical rows of padding, leaving at most 20 content rows.
const MAX_CONTENT_ROWS: usize = (MAX_VIEW_HEIGHT as usize).saturating_sub(2);

pub(super) fn desired_height(view: &AgentsView, width: u16) -> u16 {
    let lines = build_lines(view, width.saturating_sub(4) as usize, MAX_CONTENT_ROWS);
    // +2 for menu surface vertical padding
    (lines.len() as u16).saturating_add(2).min(MAX_VIEW_HEIGHT)
}

pub(super) fn render(view: &AgentsView, area: Rect, buf: &mut Buffer) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let content_area = menu_surface_inset(area);
    if content_area.height == 0 || content_area.width == 0 {
        return;
    }
    let lines = build_lines(
        view,
        content_area.width as usize,
        content_area.height as usize,
    );
    Paragraph::new(lines).render(content_area, buf);
}

fn build_lines(view: &AgentsView, max_width: usize, max_rows: usize) -> Vec<Line<'static>> {
    match &view.screen {
        AgentsViewScreen::List => build_list_lines(view, max_width, max_rows),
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
            max_rows,
        ),
        AgentsViewScreen::RoleDetail { agent_type } => {
            build_role_detail_lines(view, agent_type, max_width)
        }
    }
}

fn build_list_lines(view: &AgentsView, max_width: usize, max_rows: usize) -> Vec<Line<'static>> {
    let running_total = view.total_running_count();
    let page = max_rows.saturating_sub(4).max(1);
    view.page_size.set(page);
    let running_tab_label = if running_total > 0 {
        format!("Running ({running_total})")
    } else {
        "Running".to_string()
    };
    let library_tab_label = format!("Library ({})", view.available_agents.len());

    let running_span = if view.active_tab == AgentsViewTab::Running {
        format!(" {running_tab_label} ")
            .reversed()
            .bold()
            .patch_style(accent_style())
    } else {
        format!(" {running_tab_label} ").into()
    };
    let library_span = if view.active_tab == AgentsViewTab::Library {
        format!(" {library_tab_label} ")
            .reversed()
            .bold()
            .patch_style(accent_style())
    } else {
        format!(" {library_tab_label} ").into()
    };

    let mut lines = vec![
        truncate_line_with_ellipsis_if_overflow(
            Line::from(vec![
                "Agents".bold(),
                "  ".into(),
                running_span,
                "  ".into(),
                library_span,
            ]),
            max_width,
        ),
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
                let mixed = running_total > 0 && running_total < rows.len();
                let page = if mixed && page > 3 { page - 2 } else { page };
                view.page_size.set(page);
                let mut scroll = view.running_scroll;
                scroll.ensure_visible(rows.len(), page);
                let visible_start = scroll.scroll_top.min(rows.len().saturating_sub(page));
                let visible_end = (visible_start + page).min(rows.len());
                let mut printed_completed_header = false;
                for (idx, task) in rows
                    .iter()
                    .enumerate()
                    .skip(visible_start)
                    .take(visible_end - visible_start)
                {
                    if task.status != SubagentTaskStatus::Running
                        && !printed_completed_header
                        && max_rows >= page + 6
                    {
                        printed_completed_header = true;
                        if idx > visible_start {
                            lines.push(Line::from(""));
                        }
                        lines.push(Line::from("  Completed".dim().bold()));
                    }
                    let is_selected = idx == selected;
                    let prefix = if is_selected {
                        "❯ ".bold().patch_style(accent_style())
                    } else {
                        "  ".into()
                    };
                    lines.push(render_subagent_row(task, prefix, is_selected, max_width));
                }
            }
            lines.push(Line::from(""));
            let selected = view.running_scroll.selected_idx.and_then(|i| rows.get(i));
            let mut hints = vec!["←→/Tab switch"];
            if let Some(agent) = selected {
                hints.push("Enter view");
                hints.push("f transcript");
                if agent.status == SubagentTaskStatus::Running {
                    hints.push("x stop");
                }
            }
            hints.extend(["r refresh", "Esc close"]);
            lines.push(Line::from(hints.join(" · ").dim()));
        }
        AgentsViewTab::Library => {
            if view.available_agents.is_empty() {
                lines.push(Line::from("  No agent roles configured.".dim()));
            } else {
                let selected = view.library_scroll.selected_idx.unwrap_or(0);
                let mut scroll = view.library_scroll;
                let len = view.available_agents.len();
                scroll.ensure_visible(len, page);
                let visible_start = scroll.scroll_top.min(len.saturating_sub(page));
                let visible_end = (visible_start + page).min(len);
                for (idx, role) in view
                    .available_agents
                    .iter()
                    .enumerate()
                    .skip(visible_start)
                    .take(visible_end - visible_start)
                {
                    let is_selected = idx == selected;
                    let prefix = if is_selected { "❯ " } else { "  " };
                    let running_n = view.running_count_for_role(&role.agent_type);
                    let source_tag = if role.is_built_in {
                        "built-in"
                    } else {
                        "custom"
                    };
                    let mut spans: Vec<Span<'static>> = vec![
                        if is_selected {
                            prefix.bold().patch_style(accent_style())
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
                    let description = collapse_inline(&role.description);
                    if !description.is_empty() {
                        spans.push(" · ".dim());
                        spans.push(description.dim());
                    }
                    lines.push(truncate_line_with_ellipsis_if_overflow(
                        Line::from(spans),
                        max_width,
                    ));
                }
            }
            lines.push(Line::from(""));
            lines.push(truncate_line_with_ellipsis_if_overflow(
                Line::from(vec![
                    "←→/Tab".bold(),
                    " switch · ".dim(),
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

#[allow(clippy::too_many_arguments)]
fn build_task_detail_lines(
    view: &AgentsView,
    agent_id: &str,
    loading: bool,
    transcript: &[codex_app_server_protocol::SubagentTranscriptEntry],
    error: Option<&str>,
    scroll: usize,
    max_width: usize,
    max_rows: usize,
) -> Vec<Line<'static>> {
    let Some(task) = view.tasks.iter().find(|t| t.agent_id == agent_id) else {
        view.last_detail_max_scroll.set(0);
        return vec![
            Line::from("Subagent not found.".red()),
            Line::from("Press Esc to go back.".dim()),
        ];
    };

    let (mut lines, body) =
        build_subagent_detail_sections(task, loading, transcript, error, max_width);

    // Reserve 2 rows for the blank separator + keyboard hint footer so the footer is never clipped.
    let footer_rows = 2usize;
    lines.truncate(max_rows.saturating_sub(footer_rows + 1));
    let body_budget = max_rows
        .saturating_sub(lines.len().saturating_add(footer_rows))
        .max(1);
    view.page_size.set(body_budget);
    let max_scroll = body.len().saturating_sub(body_budget);
    view.last_detail_max_scroll.set(max_scroll);
    let offset = scroll.min(max_scroll);
    lines.extend(body.into_iter().skip(offset).take(body_budget));

    lines.push(Line::from(""));
    let mut hints = vec!["↑/↓".bold(), " scroll · ".dim()];
    if task.status == SubagentTaskStatus::Running {
        hints.extend(["x".bold(), " stop · ".dim()]);
    }
    hints.extend([
        "r".bold(),
        " refresh · ".dim(),
        "←/Esc".bold(),
        " back · ".dim(),
        "q".bold(),
        " close".dim(),
    ]);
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
            Line::from(vec![
                "Description: ".dim(),
                collapse_inline(&role.description).into(),
            ]),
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
