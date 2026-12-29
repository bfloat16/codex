//! Shared rendering helpers for subagent task rows and detail views used by
//! both `/agents` (`AgentsView`) and `/tasks` (`TasksView`).

use codex_app_server_protocol::SubagentTask;
use codex_app_server_protocol::SubagentTaskStatus;
use codex_app_server_protocol::SubagentTranscriptEntry;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;

use crate::history_cell::format_compact_duration_ms;
use crate::history_cell::format_compact_tokens;
use crate::line_truncation::fit_line_with_flexible_middle;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::text_formatting::collapse_inline;

pub(super) fn render_subagent_row(
    task: &SubagentTask,
    prefix: Span<'static>,
    is_selected: bool,
    max_width: usize,
) -> Line<'static> {
    let icon_span = match task.status {
        SubagentTaskStatus::Running => "▶".cyan(),
        SubagentTaskStatus::Completed => "✓".green(),
        SubagentTaskStatus::Failed => "✗".red(),
        SubagentTaskStatus::Killed => "■".dim(),
    };
    let (label, type_suffix) = match task.name.as_deref() {
        Some(name) if !name.trim().is_empty() && name != task.agent_type => {
            (name.to_string(), Some(format!(" ({})", task.agent_type)))
        }
        _ => (task.agent_type.clone(), None),
    };
    let mode_tag = if task.is_backgrounded {
        "background"
    } else {
        "foreground"
    };
    let mut stats = format!(
        "{mode_tag} · {} tools · {} tokens",
        task.tool_use_count,
        format_compact_tokens(task.total_tokens)
    );
    if let Some(ended_at) = task.ended_at_ms {
        let duration = format_compact_duration_ms(ended_at.saturating_sub(task.started_at_ms));
        stats.push_str(&format!(" · {duration}"));
    }

    let mut prefix_spans = vec![
        prefix,
        icon_span,
        " ".into(),
        if is_selected {
            label.bold()
        } else {
            label.into()
        },
    ];
    if let Some(type_suffix) = type_suffix {
        prefix_spans.push(type_suffix.dim());
    }

    let description = collapse_inline(&task.description);
    let suffix_spans = vec![" · ".dim(), stats.dim()];
    if description.is_empty() {
        prefix_spans.extend(suffix_spans);
        truncate_line_with_ellipsis_if_overflow(Line::from(prefix_spans), max_width)
    } else {
        prefix_spans.push(" ".into());
        fit_line_with_flexible_middle(prefix_spans, description.into(), suffix_spans, max_width)
    }
}

pub(super) fn build_subagent_detail_sections(
    task: &SubagentTask,
    loading: bool,
    transcript: &[SubagentTranscriptEntry],
    error: Option<&str>,
    max_width: usize,
) -> (Vec<Line<'static>>, Vec<Line<'static>>) {
    let is_running = task.status == SubagentTaskStatus::Running;
    let status_span = match task.status {
        SubagentTaskStatus::Running => "running".cyan().bold(),
        SubagentTaskStatus::Completed => "completed".green().bold(),
        SubagentTaskStatus::Failed => "failed".red().bold(),
        SubagentTaskStatus::Killed => "stopped".dim().bold(),
    };
    let title = match task.name.as_deref() {
        Some(name) if !name.is_empty() && name != task.agent_type => {
            format!("{name} ({})", task.agent_type)
        }
        _ => task.agent_type.clone(),
    };
    let mut header = vec![
        truncate_line_with_ellipsis_if_overflow(
            Line::from(vec![title.bold(), " · ".dim(), status_span]),
            max_width,
        ),
        truncate_line_with_ellipsis_if_overflow(
            Line::from(vec![
                "Task: ".dim(),
                collapse_inline(&task.description).into(),
            ]),
            max_width,
        ),
    ];

    let mut meta = vec![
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
    header.push(fit_line_with_flexible_middle(
        vec!["id ".dim()],
        task.agent_id.clone().dim(),
        vec![format!(" · {}", meta.join(" · ")).dim()],
        max_width,
    ));

    if let Some(wt) = task.worktree_path.as_deref() {
        header.push(truncate_line_with_ellipsis_if_overflow(
            Line::from(vec!["Worktree: ".dim(), wt.to_string().cyan()]),
            max_width,
        ));
    }
    header.push(Line::from(""));

    let mut body = Vec::new();
    if let Some(err) = error {
        body.push(truncate_line_with_ellipsis_if_overflow(
            Line::from(vec!["Error: ".red(), err.to_string().red()]),
            max_width,
        ));
    } else if loading && transcript.is_empty() && task.recent_activities.is_empty() {
        body.push(Line::from("Loading transcript…".dim()));
    } else {
        if !task.recent_activities.is_empty() && is_running {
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
            body.extend(transcript_lines(transcript, max_width));
        } else if let Some(result) = task.result_preview.as_deref()
            && task.error.is_none()
        {
            body.push(Line::from("Result".dim().bold()));
            body.extend(
                textwrap::wrap(result, max_width.max(1))
                    .into_iter()
                    .map(|line| Line::from(line.into_owned())),
            );
        } else if let Some(err) = task.error.as_deref() {
            body.push(truncate_line_with_ellipsis_if_overflow(
                Line::from(vec!["Error: ".red(), err.to_string().red()]),
                max_width,
            ));
        } else if !is_running {
            body.push(Line::from("No transcript entries yet.".dim()));
        }
    }

    (header, body)
}

/// Both browsers show every line returned by the bounded subagent transcript API.
pub(super) fn transcript_lines(
    transcript: &[SubagentTranscriptEntry],
    width: usize,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for entry in transcript {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        let role = match entry.role.as_str() {
            "assistant" => "Assistant".cyan().bold(),
            "user" => "User".bold(),
            role => role.to_string().dim().bold(),
        };
        lines.push(Line::from(role));
        lines.extend(
            textwrap::wrap(&entry.text, width.max(1))
                .into_iter()
                .map(|s| Line::from(s.into_owned())),
        );
    }
    lines
}
