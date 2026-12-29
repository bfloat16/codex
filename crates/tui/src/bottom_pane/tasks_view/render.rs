//! The background task picker, detail panels and focused agent transcript.

use codex_app_server_protocol::McpTask;
use codex_app_server_protocol::McpTaskStatus;
use codex_app_server_protocol::SubagentTask;
use codex_app_server_protocol::SubagentTaskStatus;
use codex_app_server_protocol::ThreadBackgroundTerminal;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Widget;

use super::Section;
use super::TaskRowId;
use super::TasksView;
use super::TasksViewScreen;
use super::TasksViewTab;
use crate::bottom_pane::selection_popup_common::menu_surface_inset;
use crate::history_cell::format_compact_duration_ms;
use crate::history_cell::format_compact_tokens;
use crate::line_truncation::fit_line_with_flexible_middle;
use crate::line_truncation::line_width;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::line_truncation::truncate_str_to_width;
use crate::style::accent_style;
use crate::text_formatting::collapse_inline;
use crate::width::display_width;

mod detail;

pub(super) const MAX_VISIBLE_ROWS: usize = 10;

pub(super) fn render(view: &TasksView, area: Rect, buf: &mut Buffer) {
    let area = menu_surface_inset(area);
    if area.is_empty() {
        return;
    }
    let width = area.width as usize;
    let height = area.height as usize;
    let lines = match &view.screen {
        TasksViewScreen::List => build_list_lines(view, width, height),
        TasksViewScreen::Detail(detail) => detail::build_detail_lines(view, detail, width, height),
    }
    .into_iter()
    .map(|line| truncate_line_with_ellipsis_if_overflow(line, width))
    .collect::<Vec<_>>();
    Paragraph::new(lines).render(area, buf);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Running,
    Completed,
    Failed,
    Stopped,
    Exited,
}

impl Status {
    fn elapsed(self, start: i64, end: Option<i64>) -> Option<String> {
        let end =
            end.or_else(|| (self == Self::Running).then(|| chrono::Utc::now().timestamp_millis()))?;
        Some(format_compact_duration_ms(end.saturating_sub(start)))
    }

    fn spans(self) -> (Span<'static>, Span<'static>) {
        match self {
            Self::Running => ("▶ ".cyan(), "running".cyan()),
            Self::Completed => ("✓ ".green(), "completed".green()),
            Self::Failed => ("✗ ".red(), "failed".red()),
            Self::Stopped => ("■ ".dim(), "stopped".dim()),
            Self::Exited => ("■ ".dim(), "exited".dim()),
        }
    }
}

struct Summary {
    section: Section,
    label: String,
    status: Status,
    elapsed: Option<String>,
    metadata: Vec<String>,
}

impl Summary {
    fn shell(shell: &ThreadBackgroundTerminal) -> Self {
        let status = match (shell.ended_at_ms, shell.exit_code) {
            (None, _) => Status::Running,
            (Some(_), Some(0)) => Status::Completed,
            (Some(_), Some(_)) => Status::Failed,
            (Some(_), None) => Status::Stopped,
        };
        let mut metadata = Vec::new();
        if let Some(code) = shell.exit_code {
            metadata.push(format!("exit {code}"));
        }
        metadata.push(format!("pid {}", shell.process_id));
        Self {
            section: Section::terminal(shell),
            label: collapse_inline(
                shell
                    .monitor_description
                    .as_deref()
                    .unwrap_or(&shell.command),
            ),
            status,
            elapsed: shell
                .started_at_ms
                .and_then(|start| status.elapsed(start, shell.ended_at_ms)),
            metadata,
        }
    }

    fn agent(task: &SubagentTask) -> Self {
        let status = match task.status {
            SubagentTaskStatus::Running => Status::Running,
            SubagentTaskStatus::Completed => Status::Completed,
            SubagentTaskStatus::Failed => Status::Failed,
            SubagentTaskStatus::Killed => Status::Stopped,
        };
        let name = task
            .name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&task.agent_type);
        let count = task.tool_use_count;
        let tools = if count == 1 { "tool" } else { "tools" };
        let mut metadata = vec![
            collapse_inline(name),
            format!("{count} {tools}"),
            format!("{} tokens", format_compact_tokens(task.total_tokens)),
        ];
        if let Some(model) = &task.model {
            metadata.push(model.clone());
        }
        Self {
            section: Section::Agents,
            label: if task.description.trim().is_empty() {
                "Background agent".into()
            } else {
                collapse_inline(&task.description)
            },
            status,
            elapsed: status.elapsed(task.started_at_ms, task.ended_at_ms),
            metadata,
        }
    }

    fn mcp(task: &McpTask) -> Self {
        let status = match task.status {
            McpTaskStatus::Running => Status::Running,
            McpTaskStatus::Completed => Status::Completed,
            McpTaskStatus::Failed => Status::Failed,
            McpTaskStatus::Killed => Status::Stopped,
        };
        let mut metadata = Vec::new();
        if status == Status::Running {
            if let Some(progress) = task
                .progress_message
                .as_deref()
                .filter(|msg| !msg.trim().is_empty())
            {
                metadata.push(collapse_inline(progress));
            } else if let (Some(done), Some(total)) = (task.progress, task.total) {
                metadata.push(format!("{done}/{total}"));
            }
        }
        Self {
            section: Section::mcp(task),
            label: if Section::mcp(task) == Section::Monitors {
                collapse_inline(&task.tool)
            } else {
                format!("{}/{}", task.server, task.tool)
            },
            status,
            elapsed: status.elapsed(task.started_at_ms, task.ended_at_ms),
            metadata,
        }
    }

    fn status_spans(&self) -> Vec<Span<'static>> {
        let (_, status) = self.status.spans();
        let mut spans = vec![status];
        if let Some(elapsed) = &self.elapsed {
            spans.push(format!(" · {elapsed}").dim());
        }
        spans
    }

    fn row(&self, cursor: Span<'static>, width: usize) -> Line<'static> {
        let (icon, _) = self.status.spans();
        let mut suffix = vec![" · ".dim()];
        suffix.extend(self.status_spans());
        // Keep a readable label alongside the status. Drop secondary stats first.
        let mut budget = width.saturating_sub(
            4 + display_width(&self.label).min(14)
                + suffix
                    .iter()
                    .map(|span| display_width(&span.content))
                    .sum::<usize>(),
        );
        let mut metadata = Vec::new();
        for value in &self.metadata {
            let cost = display_width(value) + 3;
            if cost <= budget {
                metadata.push(format!(" · {value}").dim());
                budget -= cost;
            } else if self.section == Section::Mcp && budget > 5 {
                let progress = truncate_str_to_width(value, budget - 3);
                metadata.push(format!(" · {progress}").dim());
            }
        }
        metadata.extend(suffix);
        fit_line_with_flexible_middle(
            vec![cursor, icon],
            self.label.clone().into(),
            metadata,
            width,
        )
    }
}

fn shortcuts(
    view: &TasksView,
    selected: Option<&Summary>,
    width: usize,
    height: usize,
) -> Vec<Line<'static>> {
    let list = matches!(view.screen, TasksViewScreen::List);
    let back = !list
        && (view.transcript_mode
            || !view.skipped_list_on_mount
            || view.visible_row_ids().len() > 1);
    let mut keys = Vec::new();
    if let Some(task) = selected {
        if list {
            keys.extend([("↑↓", "select"), ("Enter", "view")]);
        } else {
            keys.push(("↑↓", "scroll"));
        }
        if !view.transcript_mode && task.section == Section::Agents {
            keys.push(("f", "transcript"));
        }
        if task.status == Status::Running {
            keys.push(("x", "stop"));
        }
    }
    if view.active_tab == TasksViewTab::All && view.running_agent_count() > 1 {
        keys.push(("ctrl+x ctrl+k", "stop all agents"));
    }
    keys.push(("r", "refresh"));
    let escape = if back {
        ("Esc", "back")
    } else {
        ("Esc/q", "close")
    };
    keys.push(escape);
    if back {
        keys.push(("q", "close"));
    }

    // Keep each shortcut together, reserving space for Esc on the final line.
    let max_lines = height.saturating_sub(3).clamp(1, 3);
    let mut lines = Vec::new();
    let mut line = Line::default();
    let mut escape_pending = true;
    for (key, action) in keys {
        let cost = display_width(key) + 1 + action.len();
        if !line.spans.is_empty()
            && line_width(&line) + 3 + cost > width
            && lines.len() + 1 < max_lines
        {
            lines.push(std::mem::take(&mut line));
        }
        if key == escape.0 {
            escape_pending = false;
        }
        let reserve = if lines.len() + 1 == max_lines && escape_pending {
            4 + escape.0.len() + escape.1.len()
        } else {
            0
        };
        let gap = if line.spans.is_empty() { 0 } else { 3 };
        if line_width(&line) + gap + cost + reserve > width && key != escape.0 {
            continue;
        }
        if gap > 0 {
            line.spans.push(" · ".dim());
        }
        line.spans.extend([key.bold(), format!(" {action}").dim()]);
    }
    lines.push(line);
    lines
}

fn build_list_lines(view: &TasksView, width: usize, height: usize) -> Vec<Line<'static>> {
    let ids = view.visible_row_ids();
    let mut scroll = view.scroll;
    let available = height.saturating_sub(2).max(1);
    scroll.scroll_top = scroll.scroll_top.min(ids.len().saturating_sub(available));
    scroll.ensure_visible(ids.len(), available);
    let start = scroll.scroll_top;
    let selected = scroll
        .selected_idx
        .unwrap_or_default()
        .saturating_sub(start);
    let rows: Vec<_> = ids
        .iter()
        .skip(start)
        .take(height)
        .filter_map(|id| match id {
            TaskRowId::Shell(pid) => view
                .shells
                .iter()
                .find(|t| t.process_id == *pid)
                .map(Summary::shell),
            TaskRowId::Mcp(id) => view
                .mcp_tasks
                .iter()
                .find(|t| t.task_id == *id)
                .map(Summary::mcp),
            TaskRowId::Agent(id) => view
                .agents
                .iter()
                .find(|t| t.agent_id == *id)
                .map(Summary::agent),
        })
        .collect();
    let active = view.running_row_ids().len();
    let shells_only = active == ids.len()
        && view
            .shells
            .iter()
            .all(|shell| shell.monitor_description.is_none())
        && active == view.shells.len();
    let footer = shortcuts(view, rows.get(selected), width, height);
    let budget = height.saturating_sub(footer.len() + 1).max(1);
    let mut body = Vec::new();
    let mut positions = Vec::new();
    let mut section = None;
    for (index, row) in rows.iter().enumerate() {
        let group = if row.status == Status::Running {
            row.section
        } else {
            Section::Completed
        };
        if !shells_only && section != Some(group) {
            if section.is_some() {
                body.push(Line::default());
            }
            let heading = match group {
                Section::Shells => "  Shells",
                Section::Monitors => "  Monitors",
                Section::Mcp => "  MCP tasks",
                Section::Agents => "  Background agents",
                Section::Completed => "  Completed",
            };
            body.push(Line::from(heading.bold()));
            section = Some(group);
        }
        positions.push(body.len());
        let cursor = if index == selected {
            "› ".bold().patch_style(accent_style())
        } else {
            "  ".into()
        };
        let line = row.row(cursor, width);
        body.push(if index == selected { line.bold() } else { line });
    }
    if body.is_empty() {
        let message = match view.active_tab {
            TasksViewTab::All => "  No tasks currently running",
            TasksViewTab::Shells => "  No shells currently running",
        };
        body.push(Line::from(message.dim()));
    }
    let mut title = vec!["Background".bold()];
    if !ids.is_empty() {
        title.push(format!("  {active} running").dim());
        if ids.len() > rows.len() || body.len() > budget {
            title.push(format!(" · {}/{}", start + selected + 1, ids.len()).dim());
        }
    }
    let mut lines = Vec::new();
    if height >= 3 {
        lines.push(Line::from(title));
    }
    if body.len() < budget {
        lines.push(Line::default());
    }
    // Section headings and gaps consume space, but never count as page steps.
    let focus = positions.get(selected).copied().unwrap_or_default();
    let offset = (focus + 1).saturating_sub(budget);
    let visible = positions
        .iter()
        .filter(|&&pos| (offset..offset + budget).contains(&pos));
    let end = visible.clone().next_back().map_or(1, |pos| pos + 1);
    view.page_size.set(visible.count().max(1));
    lines.extend(body.into_iter().take(end).skip(offset));
    if lines.len() + footer.len() < height {
        lines.push(Line::default());
    }
    lines.extend(footer);
    lines.truncate(height);
    lines
}
