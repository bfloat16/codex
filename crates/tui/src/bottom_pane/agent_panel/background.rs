use super::AgentPanel;
use super::BottomPane;
use super::Focus;
use super::MAX_ROWS;
use super::WorkflowSnapshot;
use crate::bottom_pane::workflow_active;
use crate::line_truncation::truncate_str_to_width;
use crate::text_formatting::collapse_inline;
use codex_protocol::workflow::WorkflowStatus;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use std::collections::HashMap;

impl BottomPane {
    pub(crate) fn sync_panel_workflows(&mut self, tasks: &HashMap<String, WorkflowSnapshot>) {
        let panel = &mut self.composer.agent_panel;
        panel.workflows = tasks
            .values()
            .filter(|w| workflow_active(w))
            .cloned()
            .collect();
        panel
            .workflows
            .sort_by(|a, b| (a.started_at, &a.id).cmp(&(b.started_at, &b.id)));
        if let Focus::Workflow(id) = &panel.focus
            && !panel.workflows.iter().any(|w| w.id == *id)
        {
            panel.blur();
        }
    }
}

impl AgentPanel {
    pub(super) fn move_focus(&mut self, delta: isize) {
        let order = std::iter::once(Focus::Composer)
            .chain(self.show_tasks().then_some(Focus::Tasks))
            .chain(self.workflows.iter().map(|w| Focus::Workflow(w.id.clone())))
            .chain((!self.rows.is_empty()).then_some(Focus::Main))
            .chain(
                self.rows
                    .iter()
                    .map(|row| Focus::Agent(row.call_id.clone())),
            )
            .collect::<Vec<_>>();
        let current = order
            .iter()
            .position(|item| *item == self.focus)
            .unwrap_or_default();
        if let Some(next) = order.get(current.saturating_add_signed(delta)) {
            self.focus = next.clone();
        }
    }

    pub(super) fn background_height(&self) -> usize {
        usize::from(self.show_tasks()) + self.workflows.len().min(MAX_ROWS)
    }

    pub(super) fn render_background(
        &self,
        area: Rect,
        lines: &mut Vec<Line<'static>>,
        hits: &mut Vec<(Rect, Focus)>,
    ) {
        let available = usize::from(area.height).saturating_sub(lines.len());
        let width = usize::from(area.width);
        let reserve = match self.focus {
            Focus::Agent(_) => 2,
            Focus::Main | Focus::Workflow(_) => 1,
            Focus::Composer | Focus::Tasks => 0,
        };
        let mut push = |target: Focus, mut line: Line<'static>| {
            let rect = Rect::new(
                area.x,
                area.y + lines.len() as u16,
                area.width,
                /*height*/ 1,
            );
            let cursor = if self.focus == target {
                "❯ ".cyan()
            } else {
                "  ".into()
            };
            line.spans.insert(0, cursor);
            lines.push(line);
            hits.push((rect, target));
        };
        let show_tasks = self.show_tasks() && available > reserve;
        if show_tasks {
            let count = self.tasks.total_background_count();
            let mut line = Line::from("Background tasks".cyan());
            if count > 0 {
                line.push_span(format!(" · {count} active").dim());
            }
            push(Focus::Tasks, line);
        }
        let reserved = if matches!(self.focus, Focus::Workflow(_)) {
            0
        } else {
            reserve
        };
        let count = available
            .saturating_sub(usize::from(show_tasks) + reserved)
            .min(MAX_ROWS);
        let selected = self
            .workflows
            .iter()
            .position(|w| matches!(&self.focus,Focus::Workflow(id) if *id == w.id));
        let start = (selected.unwrap_or_default() + 1).saturating_sub(count);
        for task in self.workflows.iter().skip(start).take(count) {
            let status = if task.status == WorkflowStatus::Paused {
                "paused".magenta()
            } else {
                "running".cyan()
            };
            let mut line = Line::from(vec!["Workflow ".bold(), status, " · ".dim()]);
            let progress = format!(" · {}/{}", task.finished, task.total);
            let space = width.saturating_sub(2 + line.width());
            let reserve = if task.total > 0 && space > progress.len() + 5 {
                progress.len()
            } else {
                0
            };
            line.push_span(truncate_str_to_width(
                &collapse_inline(&task.name),
                space.saturating_sub(reserve),
            ));
            if reserve > 0 {
                line.push_span(progress.dim());
            }
            let remaining = width.saturating_sub(2 + line.width());
            if remaining > 6 && !task.message.is_empty() {
                line.push_span(" · ".dim());
                line.push_span(
                    truncate_str_to_width(&collapse_inline(&task.message), remaining - 3).dim(),
                );
            }
            push(Focus::Workflow(task.id.clone()), line);
        }
    }
}
