//! Task-specific metadata and the scrollable output, progress or transcript.

use ratatui::style::Stylize;
use ratatui::text::Line;

use super::Section;
use super::Status;
use super::Summary;
use super::TasksView;
use super::shortcuts;
use crate::bottom_pane::full_screen;
use crate::bottom_pane::subagent_render::transcript_lines;
use crate::bottom_pane::tasks_view::TaskDetailScreen;
use crate::line_truncation::fit_line_with_flexible_middle;
use crate::text_formatting::collapse_inline;

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

enum Body<'a> {
    Output(&'a str),
    Lines(Vec<Line<'static>>),
}

pub(super) fn build_detail_lines(
    view: &TasksView,
    detail: &TaskDetailScreen,
    width: usize,
    height: usize,
) -> Vec<Line<'static>> {
    let mut info = Vec::new();
    let (summary, kind, scroll, body) = match detail {
        TaskDetailScreen::Agent {
            agent_id,
            loading,
            transcript,
            error,
            scroll,
        } => {
            let Some(agent) = view.agents.iter().find(|task| task.agent_id == *agent_id) else {
                return full_screen::with_footer(
                    vec![Line::from("Agent unavailable".red())],
                    shortcuts(view, None, width, height),
                    height,
                );
            };
            let summary = Summary::agent(agent);
            let mut body = Vec::new();
            if let Some(error) = error {
                body.push(Line::from(error.clone().red()));
            }
            let kind = if view.transcript_mode {
                body.extend(transcript_lines(transcript, width.max(1)));
                if body.is_empty() {
                    body.push(Line::from(
                        if *loading {
                            "Loading transcript…"
                        } else {
                            "No transcript entries yet"
                        }
                        .dim(),
                    ));
                }
                "Transcript"
            } else {
                info.push(Line::from(
                    format!("{} · {agent_id}", agent.agent_type).dim(),
                ));
                if let Some(path) = &agent.worktree_path {
                    info.push(Line::from(vec!["Worktree  ".dim(), path.clone().into()]));
                }
                if summary.status == Status::Running {
                    let activity = if agent.recent_activities.is_empty() {
                        agent.last_activity.as_slice()
                    } else {
                        &agent.recent_activities
                    };
                    if let Some((latest, previous)) = activity.split_last() {
                        body.push(Line::from("Progress".bold()));
                        for item in previous {
                            body.push(Line::from(format!("  {}", collapse_inline(item)).dim()));
                        }
                        body.push(Line::from(vec![
                            "› ".cyan(),
                            collapse_inline(latest).into(),
                        ]));
                    }
                } else if let Some(error) = &agent.error {
                    body.push(Line::from(error.clone().red()));
                } else if let Some(result) = &agent.result_preview {
                    body.push(Line::from("Result".bold()));
                    body.extend(
                        textwrap::wrap(result, width.max(1))
                            .into_iter()
                            .map(|s| Line::from(s.into_owned())),
                    );
                }
                if !agent.prompt.trim().is_empty() {
                    if !body.is_empty() {
                        body.push(Line::default());
                    }
                    body.push(Line::from("Prompt".bold()));
                    body.extend(
                        textwrap::wrap(&agent.prompt, width.max(1))
                            .into_iter()
                            .map(|s| Line::from(s.into_owned())),
                    );
                }
                "Agent"
            };
            (summary, kind, *scroll, Body::Lines(body))
        }
        TaskDetailScreen::Shell {
            process_id,
            loading,
            output,
            total_bytes,
            truncated,
            error,
            scroll,
            ..
        } => {
            let summary =
                if let Some(shell) = view.shells.iter().find(|s| s.process_id == *process_id) {
                    if shell.monitor_description.is_some() {
                        info.push(Line::from(vec![
                            "Command    ".dim(),
                            collapse_inline(&shell.command).into(),
                        ]));
                    }
                    info.push(Line::from(vec![
                        "Directory  ".dim(),
                        shell.cwd.render_for_ui().into(),
                    ]));
                    if let Some(path) = &shell.output_file {
                        info.push(Line::from(vec!["Log        ".dim(), path.clone().dim()]));
                    }
                    Summary::shell(shell)
                } else {
                    Summary {
                        section: Section::Shells,
                        label: format!("pid {process_id}"),
                        status: Status::Exited,
                        elapsed: None,
                        metadata: Vec::new(),
                    }
                };
            let body = output_body(
                &mut info,
                output,
                *loading,
                *total_bytes,
                *truncated,
                error.as_deref(),
            );
            let kind = if summary.section == Section::Monitors {
                "Monitor"
            } else {
                "Shell"
            };
            (summary, kind, *scroll, body)
        }
        TaskDetailScreen::Mcp {
            task_id,
            loading,
            output,
            total_bytes,
            truncated,
            error,
            scroll,
        } => {
            let Some(task) = view.mcp_tasks.iter().find(|t| t.task_id == *task_id) else {
                return full_screen::with_footer(
                    vec![Line::from("MCP task unavailable".red())],
                    shortcuts(view, None, width, height),
                    height,
                );
            };
            info.push(Line::from(vec!["Task ID  ".dim(), task_id.clone().into()]));
            if let Some(args) = task
                .arguments_preview
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                info.push(Line::from(vec![
                    "Args     ".dim(),
                    collapse_inline(args).into(),
                ]));
            }
            if let Some(path) = &task.output_file {
                info.push(Line::from(vec!["Log      ".dim(), path.clone().dim()]));
            }
            let error = error
                .as_deref()
                .or_else(|| task.error.as_deref().filter(|_| output.is_empty()));
            let output = if output.is_empty() {
                task.result_preview.as_deref().unwrap_or_default()
            } else {
                output
            };
            let body = output_body(&mut info, output, *loading, *total_bytes, *truncated, error);
            let summary = Summary::mcp(task);
            let kind = if summary.section == Section::Monitors {
                "Monitor"
            } else {
                "MCP task"
            };
            (summary, kind, *scroll, body)
        }
    };
    let footer = shortcuts(view, Some(&summary), width, height);
    let mut status = summary.status_spans();
    let mut used = status.iter().map(ratatui::text::Span::width).sum::<usize>();
    for item in &summary.metadata {
        let part = format!(" · {item}").dim();
        if used + part.width() <= width {
            used += part.width();
            status.push(part);
        }
    }
    let mut lines = vec![
        fit_line_with_flexible_middle(
            Vec::new(),
            summary.label.bold(),
            vec![format!(" · {kind}").dim()],
            width,
        ),
        Line::from(status),
    ];
    lines.extend(info);
    let budget = full_screen::body_height(height, footer.len());
    lines.truncate(budget.saturating_sub(1));
    let count = match &body {
        Body::Lines(rows) => rows.len(),
        Body::Output(text) => text.lines().count(),
    };
    if matches!(detail, TaskDetailScreen::Agent { .. }) && lines.len() + count + 1 < budget {
        lines.push(Line::default());
    }
    let capacity = budget.saturating_sub(lines.len()).max(1);
    let max_scroll = count.saturating_sub(capacity);
    view.page_size.set(count.min(capacity).max(1));
    view.last_detail_max_scroll.set(max_scroll);
    let offset = scroll.min(max_scroll);
    match body {
        Body::Lines(rows) => lines.extend(rows.into_iter().skip(offset).take(capacity)),
        // Live updates repaint frequently. Only allocate spans for the visible output.
        Body::Output(text) => lines.extend(
            text.lines()
                .skip(offset)
                .take(capacity)
                .map(|s| Line::from(vec!["│ ".dim(), s.to_string().into()])),
        ),
    }
    full_screen::with_footer(lines, footer, height)
}

fn output_body<'a>(
    info: &mut Vec<Line<'static>>,
    output: &'a str,
    loading: bool,
    total_bytes: u64,
    truncated: bool,
    error: Option<&str>,
) -> Body<'a> {
    let mut heading = vec!["Output".bold()];
    if total_bytes > 0 {
        let size = format_bytes(total_bytes);
        heading.push(if truncated {
            format!(" · tail of {size}").dim()
        } else {
            format!(" · {size}").dim()
        });
    }
    info.push(Line::default());
    info.push(Line::from(heading));
    let message = if let Some(error) = error {
        error.to_string().red()
    } else if !output.trim().is_empty() {
        return Body::Output(output);
    } else if loading {
        "Loading output…".dim()
    } else {
        "No output yet".dim()
    };
    Body::Lines(vec![Line::from(message)])
}
