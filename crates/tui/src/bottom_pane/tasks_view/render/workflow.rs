use super::super::workflow::Browser;
use super::super::workflow::Level;
use super::super::workflow::Preview;
use super::*;
use crate::line_truncation::line_width;
use codex_protocol::workflow::WorkflowAgent;
use codex_protocol::workflow::WorkflowAgentStatus as AgentStatus;

fn status_label(status: AgentStatus) -> Span<'static> {
    match status {
        AgentStatus::Queued => "queued".dim(),
        AgentStatus::Running => "running".cyan(),
        AgentStatus::Completed => "done".green(),
        AgentStatus::Failed => "failed".red(),
        AgentStatus::Skipped => "skipped".dim(),
    }
}

fn wrap(text: &str, width: usize) -> Vec<Line<'static>> {
    textwrap::wrap(text, width.max(1))
        .into_iter()
        .map(|s| Line::from(s.into_owned()))
        .collect()
}

fn transcript(agent: &WorkflowAgent, width: usize, browser: &Browser) -> Vec<Line<'static>> {
    let section = |text: &str| {
        let mut lines = wrap(text, width);
        if !browser.expanded && lines.len() > 4 {
            let hidden = lines.len() - 3;
            lines.truncate(3);
            lines.push(Line::from(format!("… {hidden} more lines").dim()));
        }
        lines
    };
    let tokens = format_compact_tokens(agent.tokens.try_into().unwrap_or(i64::MAX));
    let elapsed = format_compact_duration_ms(agent.elapsed_ms.try_into().unwrap_or(i64::MAX));
    let mut rows = vec![
        Line::from(collapse_inline(&agent.label).bold()),
        vec![
            status_label(agent.status),
            format!(" · {tokens} tokens · {elapsed}").dim(),
        ]
        .into(),
    ];
    if let Some(thread) = &agent.thread_id {
        rows.push(Line::from(thread.clone().dim()));
    }
    rows.push(Line::from("Prompt".bold()));
    rows.extend(section(&agent.prompt));
    rows.push(Line::from("Activity".bold()));
    for item in &agent.activity {
        rows.extend(section(item));
    }
    if agent.activity.is_empty() {
        rows.push(Line::from("No activity yet".dim()));
    }
    if let Some(result) = &agent.result {
        rows.push(Line::from("Result".bold()));
        rows.extend(section(result));
    }
    rows
}

// In the two-column layout, the agent list stays visible as focus moves right.
fn columns(width: usize, focus: Level) -> Vec<(Level, usize)> {
    if width >= 88 {
        let list = (width / 4).min(34);
        vec![
            (Level::Phases, list),
            (Level::Agents, list),
            (Level::Transcript, width - 2 * list - 6),
        ]
    } else if width >= 60 {
        let list = (width / 3).max(22);
        let rest = width - list - 3;
        if focus == Level::Phases {
            vec![(Level::Phases, list), (Level::Agents, rest)]
        } else {
            vec![(Level::Agents, list), (Level::Transcript, rest)]
        }
    } else {
        vec![(focus, width)]
    }
}

fn list_row(
    label: &str,
    suffix: Vec<Span<'static>>,
    index: usize,
    selected: usize,
    focused: bool,
    width: usize,
) -> Line<'static> {
    let label = collapse_inline(label);
    let (marker, label) = if index != selected {
        ("  ".into(), label.into())
    } else if focused {
        ("› ".cyan().bold(), label.cyan().bold())
    } else {
        ("• ".dim(), label.bold())
    };
    fit_line_with_flexible_middle(vec![marker], label, suffix, width)
}

pub(super) fn lines(
    view: &TasksView,
    b: &Browser,
    width: usize,
    height: usize,
) -> Vec<Line<'static>> {
    let Some(task) = view.workflows.iter().find(|t| t.id == b.id) else {
        return vec![Line::from("Workflow unavailable".red())];
    };
    let summary = Summary::workflow(task);
    let mut header = vec![format!("{}  ", summary.label).bold()];
    header.extend(summary.status_spans());
    header.push(format!(" · {}/{} finished", task.finished, task.total).dim());
    let mut rows = vec![Line::from(header)];
    if let Some(save) = &b.save {
        let action = if save.overwrite { "overwrite" } else { "save" };
        let keys = vec![
            ("Tab", "scope"),
            ("Ctrl+U", "clear"),
            ("Enter", action),
            ("Esc", "cancel"),
        ];
        let footer = full_screen::shortcuts(keys, "Esc", width, height);
        let scope = if save.project { "Project" } else { "User" };
        let start = save.name.len().saturating_sub(width.saturating_sub(10));
        let name = &save.name[start..];
        rows.push(Line::from("Save workflow".bold()));
        rows.push(vec!["Scope  ".dim(), scope.cyan()].into());
        rows.push(vec!["Name   ".dim(), name.to_owned().into(), "▏".cyan()].into());
        if save.overwrite {
            rows.extend(
                wrap(
                    "Workflow already exists. Press Enter again to overwrite or change the name.",
                    width,
                )
                .into_iter()
                .map(Stylize::bold),
            );
        } else if let Some(Err(err)) = &b.notice {
            rows.extend(wrap(err, width).into_iter().map(Stylize::red));
        } else if b.pending.is_some() {
            rows.push(Line::from("Saving…".dim()));
        }
        return full_screen::with_footer(rows, footer, height);
    }

    let agents = b.agents();
    let selected = agents.get(b.agent);
    let mut keys = Vec::new();
    if b.preview.is_some() {
        keys.push(("↑/↓", "scroll"));
    } else {
        match b.level {
            Level::Phases => keys.extend([("↑/↓", "select"), ("→/Enter", "agents")]),
            Level::Agents => keys.extend([("↑/↓", "select"), ("←/→", "columns"), ("f", "filter")]),
            Level::Transcript => {
                keys.extend([("↑/↓", "scroll"), ("←", "agents")]);
                keys.push(("Enter", if b.expanded { "collapse" } else { "expand" }));
            }
        }
    }
    if task.status == WorkflowStatus::Running {
        if b.preview.is_none() {
            if b.level == Level::Phases {
                keys.push(("x", "stop workflow"));
            } else if selected.is_some_and(|a| a.status == AgentStatus::Running) {
                keys.extend([("x", "skip"), ("r", "restart")]);
            }
        }
        keys.push(("p", "pause"));
    } else if task.status == WorkflowStatus::Paused {
        keys.push(("p", "resume"));
    }
    if b.detail.as_ref().is_some_and(|d| !d.script.is_empty()) {
        keys.extend([("s", "save"), ("v", "script")]);
    }
    let has_result = b.detail.as_ref().is_some_and(|d| d.result.is_some());
    keys.push(("l", if has_result { "logs/result" } else { "logs" }));
    if b.level == Level::Phases && b.preview.is_none() {
        keys.push(("r", "refresh"));
    }
    let close = b.level == Level::Phases
        && b.preview.is_none()
        && view.skipped_list_on_mount
        && view.visible_row_ids().len() == 1;
    keys.push(("Esc", if close { "close" } else { "back" }));
    let footer = full_screen::shortcuts(keys, "Esc", width, height);
    let room = full_screen::body_height(height, footer.len());
    if let Some(message) = &b.notice {
        rows.push(Line::from(match message {
            Ok(text) => collapse_inline(text).green(),
            Err(text) => collapse_inline(text).red(),
        }));
    } else if b.pending.is_some() {
        rows.push(Line::from("Updating workflow…".dim()));
    } else if !task.message.is_empty() && room > 4 {
        rows.push(Line::from(collapse_inline(&task.message).dim()));
    }
    let Some(detail) = &b.detail else {
        if b.notice.is_none() {
            rows.push(Line::from("Loading workflow…".dim()));
        }
        return full_screen::with_footer(rows, footer, height);
    };
    // Always leave space for the selection, even on very short terminals.
    rows.truncate(room.saturating_sub(1));
    if room > rows.len() + 2 {
        rows.push(Line::default());
    }
    let show_heading = room > rows.len() + 1;
    let page = room - rows.len() - usize::from(show_heading);
    b.page.set(page);
    let logs = |width| {
        let mut lines = Vec::new();
        for log in &detail.logs {
            lines.extend(wrap(log, width));
        }
        if lines.is_empty() {
            lines.push(Line::from("No logs yet".dim()));
        }
        if let Some(result) = &detail.result {
            lines.push(Line::from("Result".bold()));
            lines.extend(wrap(result, width));
        }
        lines
    };
    let visible = |body: Vec<Line<'static>>| {
        let bottom = body.len().saturating_sub(page);
        b.bottom.set(bottom);
        body.into_iter()
            .skip(b.scroll.min(bottom))
            .take(page)
            .collect::<Vec<_>>()
    };
    if let Some(preview) = b.preview {
        if show_heading {
            let heading = match preview {
                Preview::Logs => "Logs",
                Preview::Script => "Script",
            };
            rows.push(Line::from(heading.bold()));
        }
        rows.extend(visible(match preview {
            Preview::Logs => logs(width),
            Preview::Script => wrap(&detail.script, width),
        }));
        return full_screen::with_footer(rows, footer, height);
    }

    let layout = columns(width, b.level);
    let start = rows.len();
    let mut used = 0;
    let mut offset = 0usize;
    rows.resize(room, Line::default());
    for (level, column_width) in layout {
        let focused = level == b.level;
        let mut body = Vec::new();
        let heading = match level {
            Level::Phases => {
                let first = (b.phase + 1).saturating_sub(page);
                for (index, phase) in detail.phases.iter().enumerate().skip(first).take(page) {
                    let mut total = 0;
                    let mut finished = 0;
                    for agent in detail.agents.iter().filter(|a| a.phase == *phase) {
                        total += 1;
                        if !matches!(agent.status, AgentStatus::Queued | AgentStatus::Running) {
                            finished += 1;
                        }
                    }
                    body.push(list_row(
                        phase,
                        vec![format!("  {finished}/{total}").dim()],
                        index,
                        b.phase,
                        focused,
                        column_width,
                    ));
                }
                if body.is_empty() {
                    body.push(Line::from("No phases yet".dim()));
                }
                "Phases".to_string()
            }
            Level::Agents => {
                let first = (b.agent + 1).saturating_sub(page);
                for (index, agent) in agents.iter().enumerate().skip(first).take(page) {
                    body.push(list_row(
                        &agent.label,
                        vec!["  ".into(), status_label(agent.status)],
                        index,
                        b.agent,
                        focused,
                        column_width,
                    ));
                }
                if body.is_empty() {
                    body.push(Line::from("No matching agents".dim()));
                }
                let mut title = format!("Agents · {}", agents.len());
                if let Some(filter) = b.filter {
                    title.push_str(&format!(" · {}", status_label(filter).content));
                }
                if offset == 0
                    && let Some(phase) = b.phase_name()
                {
                    title.push_str(&format!(" · {}", collapse_inline(phase)));
                }
                title
            }
            Level::Transcript => {
                let mut title = "Preview".to_string();
                if let Some(agent) = selected {
                    let lines = transcript(agent, column_width, b);
                    if lines.len() > page {
                        let top = b.scroll.min(lines.len() - page) + 1;
                        title = format!("Preview · {top}–{}/{}", top + page - 1, lines.len());
                    }
                    body = visible(lines);
                } else {
                    body.push(Line::from("No agent selected".dim()));
                }
                title
            }
        };
        if show_heading {
            let title = if focused {
                heading.cyan().bold()
            } else {
                heading.bold()
            };
            body.insert(0, Line::from(title));
        }
        used = used.max(body.len());
        let mut cells = body.into_iter();
        for row in &mut rows[start..] {
            if offset > 0 {
                let padding = " ".repeat(offset.saturating_sub(line_width(row)));
                row.push_span(format!("{padding} │ ").dim());
            }
            if let Some(cell) = cells.next() {
                let cell = truncate_line_with_ellipsis_if_overflow(cell, column_width);
                row.spans.extend(cell.spans);
            }
        }
        if offset > 0 {
            offset += 3;
        }
        offset += column_width;
    }
    if b.level == Level::Phases && room > start + used + 2 {
        rows.truncate(start + used);
        rows.push(Line::default());
        rows.push(Line::from("Logs".bold()));
        let tail = logs(width);
        let first = tail.len().saturating_sub(room - rows.len());
        rows.extend(tail.into_iter().skip(first));
    }
    full_screen::with_footer(rows, footer, height)
}
