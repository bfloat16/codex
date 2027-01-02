//! Live rows below the composer footer. Selection follows a run, not its position
//! in the list, so a completion never redirects an X press to a different agent.
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::HashSet;
use std::time::Duration;

use codex_app_server_protocol::SubagentTask;
use codex_app_server_protocol::SubagentTaskStatus;
use codex_protocol::workflow::WorkflowSnapshot;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::Widget;

use super::BottomPane;
use crate::app_event::AppEvent;
use crate::key_hint;
use crate::line_truncation::truncate_str_to_width;
use crate::render::renderable::Renderable;
use crate::status_indicator_widget::format_banner_duration;
use crate::status_indicator_widget::format_banner_tokens;
use crate::text_formatting::collapse_inline;
use crate::ui_consts::LIVE_PREFIX_COLS;
use crate::width::display_width;

const MAX_ROWS: usize = 5;
mod background;
pub(super) const KEEP_FINISHED_MS: i64 = 30_000;

#[derive(Clone, Default, PartialEq)]
enum Focus {
    #[default]
    Composer,
    Tasks,
    Workflow(String),
    Main,
    Agent(String),
}

struct Row {
    agent_id: String,
    call_id: String,
    name: String,
    named: bool,
    background: bool,
    summary: String,
    status: SubagentTaskStatus,
    start: i64,
    end: Option<i64>,
    tokens: i64,
    has_activity: bool,
}

#[derive(Default)]
pub(super) struct AgentPanel {
    rows: Vec<Row>,
    focus: Focus,
    viewed_agent_id: Option<String>,
    retained_until: HashMap<String, i64>,
    tasks: super::BackgroundTasksFooterState,
    workflows: Vec<WorkflowSnapshot>,
    dismissed: HashSet<String>,
    now_ms: i64,
    task_hit: Cell<Option<Rect>>,
    hit_rows: RefCell<Vec<(Rect, Focus)>>,
    hovered_row: Option<(Rect, Focus)>,
}

impl AgentPanel {
    fn hit_at(&self, position: Position) -> Option<(Rect, Focus)> {
        if let Some(rect) = self.task_hit.get()
            && rect.contains(position)
        {
            return Some((rect, Focus::Tasks));
        }
        if !self.has_detail_rows() {
            return None;
        }
        self.hit_rows
            .borrow()
            .iter()
            .find(|(rect, _)| rect.contains(position))
            .cloned()
    }

    pub(super) fn set_other_tasks(&mut self, tasks: super::BackgroundTasksFooterState) {
        self.tasks = tasks;
        if !self.tasks.has_tasks() && self.focus == Focus::Tasks {
            self.blur();
        }
    }

    pub(super) fn tasks_focused(&self) -> bool {
        self.focus == Focus::Tasks
    }

    pub(super) fn clear_task_hit(&self) {
        self.task_hit.set(None);
    }

    pub(super) fn register_task_hit(
        &self,
        area: Rect,
        columns: Option<std::ops::Range<usize>>,
        buf: &mut Buffer,
    ) {
        let Some(columns) = columns else { return };
        if area.is_empty() || columns.is_empty() {
            return;
        }
        let rect = Rect::new(
            area.x + columns.start as u16,
            area.y,
            columns.len() as u16,
            /*height*/ 1,
        );
        self.task_hit.set(Some(rect));
        if self.tasks_focused() || self.hovered_row == Some((rect, Focus::Tasks)) {
            buf.set_style(rect, panel_highlight_style());
        }
    }

    fn has_targets(&self) -> bool {
        self.has_detail_rows() || self.tasks.has_tasks()
    }

    pub(super) fn needs_tick(&self) -> bool {
        self.has_detail_rows() || self.tasks_focused() || self.tasks.has_recent_tasks()
    }

    pub(super) fn has_detail_rows(&self) -> bool {
        !self.rows.is_empty() || !self.workflows.is_empty()
    }

    pub(super) fn focused(&self) -> bool {
        self.focus != Focus::Composer
    }

    pub(super) fn blur(&mut self) {
        self.focus = Focus::Composer;
    }

    fn sync(&mut self, tasks: &HashMap<String, SubagentTask>, now_ms: i64) {
        self.dismissed
            .retain(|id| tasks.values().any(|task| task.tool_call_id == *id));
        self.retained_until
            .retain(|agent_id, &mut until| until > now_ms && tasks.contains_key(agent_id));
        self.rows.clear();
        for task in tasks.values() {
            // Workflow steps are addressed as wf-<run UUID>-<index> by the driver.
            // They are inspected from the workflow's phase view.
            if let Some((run, index)) = task.tool_call_id.rsplit_once('-')
                && let Some(uuid) = run.strip_prefix("wf-")
                && uuid::Uuid::parse_str(uuid).is_ok()
                && index.parse::<u32>().is_ok()
            {
                continue;
            }
            // Completed, failed, and stopped subagents stay briefly so the user can inspect
            // or clear them (and remain pinned indefinitely while currently viewed).
            if self.dismissed.contains(&task.tool_call_id) {
                continue;
            }
            let name = task.name.as_deref().filter(|s| !s.trim().is_empty());
            let activity = task
                .last_activity
                .as_deref()
                .or_else(|| task.recent_activities.last().map(String::as_str))
                .filter(|s| !s.trim().is_empty());
            self.rows.push(Row {
                agent_id: task.agent_id.clone(),
                call_id: task.tool_call_id.clone(),
                name: collapse_inline(name.unwrap_or(&task.agent_type)),
                named: name.is_some(),
                background: task.is_backgrounded,
                summary: collapse_inline(activity.unwrap_or(&task.description)),
                status: task.status,
                start: task.started_at_ms,
                end: (task.status != SubagentTaskStatus::Running)
                    .then_some(task.ended_at_ms.unwrap_or(task.started_at_ms)),
                tokens: task.total_tokens,
                has_activity: activity.is_some(),
            });
        }
        self.rows
            .sort_by(|a, b| (a.start, &a.agent_id).cmp(&(b.start, &b.agent_id)));
        self.tick(now_ms);
    }

    pub(super) fn tick(&mut self, now_ms: i64) {
        self.now_ms = now_ms;
        let viewed = self.viewed_agent_id.as_deref();
        let retained_until = &self.retained_until;
        self.rows.retain(|row| {
            viewed == Some(row.agent_id.as_str())
                || row.end.is_none_or(|end| {
                    let deadline = end
                        .saturating_add(KEEP_FINISHED_MS)
                        .max(retained_until.get(&row.agent_id).copied().unwrap_or(0));
                    now_ms < deadline
                })
        });
        self.retained_until.retain(|_, &mut until| until > now_ms);
        if !self.has_targets() {
            self.hovered_row = None;
            self.blur();
        } else if self.tasks_focused() && !self.tasks.has_tasks() {
            self.blur();
        } else if let Focus::Agent(call) = &self.focus
            && !self.rows.iter().any(|r| &r.call_id == call)
        {
            self.blur();
        } else if self.rows.is_empty() && self.focus == Focus::Main {
            self.blur();
        }
    }

    pub(super) fn hints(&self, width: u16) -> Option<Line<'static>> {
        let mut keys = vec!["↑↓ select"];
        match self.focus {
            Focus::Composer | Focus::Tasks => return None,
            Focus::Workflow(_) => keys.push("Enter view workflow"),
            Focus::Main => {
                if self.viewed_agent_id.is_some() {
                    keys.push("Enter view");
                }
            }
            Focus::Agent(_) => {
                if let Some(i) = self.selected() {
                    let row = &self.rows[i];
                    if self.viewed_agent_id.as_deref() != Some(row.agent_id.as_str()) {
                        keys.push("Enter view");
                    }
                    if row.status == SubagentTaskStatus::Running {
                        keys.push("x stop");
                    } else {
                        keys.push("x clear");
                    }
                }
                if width >= 85
                    && self
                        .rows
                        .iter()
                        .filter(|row| row.status == SubagentTaskStatus::Running && row.background)
                        .count()
                        > 1
                {
                    keys.push("ctrl+x ctrl+k stop all agents");
                }
            }
        }
        let available = usize::from(width.saturating_sub(LIVE_PREFIX_COLS));
        let mut hints = keys.join(" · ");
        while keys.len() > 1 && display_width(&hints) > available {
            keys.pop();
            hints = keys.join(" · ");
        }
        for suffix in [" · Esc collapse", " · Esc"] {
            if display_width(&hints) + display_width(suffix) <= available {
                hints.push_str(suffix);
                break;
            }
        }
        Some(Line::from(truncate_str_to_width(&hints, available).dim()))
    }

    fn selected(&self) -> Option<usize> {
        match &self.focus {
            Focus::Agent(call) => self.rows.iter().position(|row| &row.call_id == call),
            Focus::Main | Focus::Tasks | Focus::Workflow(_) | Focus::Composer => None,
        }
    }
}

impl BottomPane {
    pub(crate) fn set_viewed_agent_id(&mut self, agent_id: Option<String>) {
        let panel = &mut self.composer.agent_panel;
        if panel.viewed_agent_id != agent_id {
            if let Some(prev) = panel.viewed_agent_id.take() {
                let now_ms = if panel.now_ms > 0 {
                    panel.now_ms
                } else {
                    chrono::Utc::now().timestamp_millis()
                };
                panel
                    .retained_until
                    .insert(prev, now_ms.saturating_add(KEEP_FINISHED_MS));
            }
            if let Some(next) = &agent_id {
                panel.retained_until.remove(next);
            }
            panel.viewed_agent_id = agent_id;
            panel.hovered_row = None;
            self.request_redraw();
        }
    }

    pub(crate) fn sync_agent_panel(&mut self, tasks: &HashMap<String, SubagentTask>) {
        if tasks.is_empty()
            && self.composer.agent_panel.rows.is_empty()
            && self.composer.agent_panel.dismissed.is_empty()
        {
            return;
        }
        self.composer
            .agent_panel
            .sync(tasks, chrono::Utc::now().timestamp_millis());
        self.request_redraw();
    }

    pub(crate) fn update_agent_panel_hover(&mut self, position: Option<Position>) -> bool {
        let panel = &mut self.composer.agent_panel;
        let next = position.and_then(|pos| panel.hit_at(pos));
        if next == panel.hovered_row {
            return false;
        }
        panel.hovered_row = next;
        true
    }

    pub(crate) fn handle_agent_panel_click(
        &mut self,
        position: Position,
        tasks: &HashMap<String, SubagentTask>,
    ) {
        if self.has_active_view() || self.composer.popup_active() {
            return;
        }
        let hit = self.composer.agent_panel.hit_at(position);
        self.activate_panel_target(hit.map(|(_, target)| target), tasks);
    }

    fn activate_panel_target(
        &mut self,
        target: Option<Focus>,
        tasks: &HashMap<String, SubagentTask>,
    ) {
        let panel = &mut self.composer.agent_panel;
        panel.blur();
        match target {
            Some(Focus::Tasks) if panel.tasks.has_tasks() => {
                self.app_event_tx.send(AppEvent::OpenTasksView {
                    initial_tab: super::TasksViewTab::All,
                });
            }
            Some(Focus::Workflow(id)) if panel.workflows.iter().any(|w| w.id == id) => {
                self.app_event_tx.send(AppEvent::OpenWorkflow { id });
            }
            Some(Focus::Main) => {
                if panel.viewed_agent_id.is_some() {
                    self.app_event_tx
                        .send(AppEvent::SelectAgentPanelTarget { agent_id: None });
                }
            }
            Some(Focus::Agent(call_id)) => {
                if let Some(row) = panel.rows.iter().find(|row| row.call_id == call_id)
                    && let Some(task) = tasks.get(&row.agent_id)
                    && task.tool_call_id == call_id
                    && panel.viewed_agent_id.as_deref() != Some(task.agent_id.as_str())
                {
                    self.app_event_tx.send(AppEvent::SelectAgentPanelTarget {
                        agent_id: Some(task.agent_id.clone()),
                    });
                }
            }
            Some(Focus::Composer | Focus::Tasks | Focus::Workflow(_)) | None => {}
        }
    }

    pub(crate) fn handle_agent_panel_key(
        &mut self,
        key: KeyEvent,
        tasks: &HashMap<String, SubagentTask>,
    ) -> bool {
        if self.has_active_view() || key.kind == KeyEventKind::Release {
            return false;
        }
        // The draft shortcut shares Shift+Down with reasoning effort. Resolve
        // it before global chat bindings, while the editor still owns focus.
        if key.kind == KeyEventKind::Press
            && key_hint::shift(KeyCode::Down).is_press(key)
            && self.composer.handle_tasks_shortcut(key)
        {
            return true;
        }
        if !self.composer.agent_panel.has_targets()
            || !self.composer.agent_panel_navigation_available()
        {
            self.composer.agent_panel.blur();
            return false;
        }
        let panel = &mut self.composer.agent_panel;
        let down = key_hint::plain(KeyCode::Down).is_press(key);
        if !panel.focused() && !down {
            return false;
        }
        if down || key_hint::ctrl(KeyCode::Char('n')).is_press(key) {
            panel.move_focus(1);
        } else if key_hint::plain(KeyCode::Up).is_press(key)
            || key_hint::ctrl(KeyCode::Char('p')).is_press(key)
        {
            panel.move_focus(-1);
        } else if key.code == KeyCode::Esc {
            panel.blur();
        } else if key_hint::plain(KeyCode::Enter).is_press(key) {
            let target = panel.focus.clone();
            self.activate_panel_target(Some(target), tasks);
        } else if !panel.tasks_focused() && key_hint::plain(KeyCode::Char('x')).is_press(key) {
            if let Some(i) = panel.selected()
                && key.kind == KeyEventKind::Press
            {
                let row = &panel.rows[i];
                if row.status == SubagentTaskStatus::Running {
                    self.app_event_tx.send(AppEvent::StopSubagent {
                        agent_id: row.agent_id.clone(),
                    });
                } else {
                    let was_viewed =
                        panel.viewed_agent_id.as_deref() == Some(row.agent_id.as_str());
                    panel.dismissed.insert(row.call_id.clone());
                    panel.retained_until.remove(&row.agent_id);
                    panel.rows.remove(i);
                    panel.focus = if panel.rows.is_empty() {
                        Focus::Composer
                    } else if i == 0 {
                        Focus::Main
                    } else {
                        Focus::Agent(panel.rows[i - 1].call_id.clone())
                    };
                    if was_viewed {
                        panel.viewed_agent_id = None;
                        self.app_event_tx
                            .send(AppEvent::SelectAgentPanelTarget { agent_id: None });
                    }
                }
            }
        } else {
            panel.blur();
            self.request_redraw();
            return false;
        }
        self.request_redraw();
        true
    }
}

fn panel_highlight_style() -> ratatui::style::Style {
    let style = crate::style::user_message_style();
    if matches!(style.bg, None | Some(Color::Reset)) {
        style.reversed()
    } else {
        style
    }
}

pub(super) struct AgentPanelView<'a> {
    pub(super) panel: &'a AgentPanel,
    pub(super) separator: bool,
}

impl Renderable for AgentPanelView<'_> {
    fn desired_height(&self, _width: u16) -> u16 {
        if !self.panel.has_detail_rows() {
            return 0;
        }
        let rows = self.panel.rows.len();
        (usize::from(self.separator)
            + self.panel.background_height()
            + usize::from(rows > 0)
            + rows.min(MAX_ROWS)
            + usize::from(rows > MAX_ROWS)) as u16
    }

    fn render(&self, mut area: Rect, buf: &mut Buffer) {
        let gap = usize::from(self.separator && area.height >= 2);
        let panel = self.panel;
        let mut hits = panel.hit_rows.borrow_mut();
        hits.clear();
        // The pointer occupies the footer's left gutter. Only the right gutter is padding.
        area.width = area.width.saturating_sub(LIVE_PREFIX_COLS);
        if !panel.has_detail_rows() || area.is_empty() {
            return;
        }
        let selected = panel.selected();
        let viewed = panel
            .viewed_agent_id
            .as_ref()
            .and_then(|id| panel.rows.iter().position(|row| &row.agent_id == id));
        let width = usize::from(area.width);
        let mut lines = Vec::<Line>::new();
        let height = usize::from(area.height);
        if gap > 0 {
            lines.push(Line::default());
        }
        panel.render_background(area, &mut lines, &mut hits);
        let remaining = height - lines.len();
        let header = usize::from(
            !panel.rows.is_empty()
                && remaining > 0
                && (remaining >= 2 || panel.focus == Focus::Main),
        );
        let overflow = remaining > 3 && panel.rows.len() > (remaining - header).min(MAX_ROWS);
        let count = (remaining - header - usize::from(overflow)).min(MAX_ROWS);
        // Enter returns focus to the composer. Keep the viewed run on screen even then.
        let start = (selected.or(viewed).unwrap_or_default() + 1).saturating_sub(count.max(1));
        let end = (start + count).min(panel.rows.len());
        let prefix = |selected| if selected { "❯ ".cyan() } else { "  ".into() };
        if header > 0 {
            let main_rect = Rect::new(
                area.x,
                area.y + lines.len() as u16,
                area.width,
                /*height*/ 1,
            );
            let hit = (main_rect, Focus::Main);
            let main_viewed = panel.viewed_agent_id.is_none();
            let main_selected = panel.focus == Focus::Main;
            let bullet = if main_viewed { "●" } else { "○" };
            let mut main = Line::from(prefix(main_selected));
            hits.push(hit);
            let label = format!("{bullet} main");
            main.push_span(if main_selected && main_viewed {
                label.cyan().bold()
            } else if main_selected {
                label.cyan()
            } else if main_viewed {
                label.bold()
            } else {
                label.dim()
            });
            if start > 0 {
                let more = format!("↑ {start} more");
                main.push_span(
                    " ".repeat(width.saturating_sub(main.width() + display_width(&more))),
                );
                main.push_span(more.dim());
            }
            lines.push(main);
        }
        let label_width = panel
            .rows
            .iter()
            .map(|r| display_width(&r.name))
            .max()
            .unwrap_or_default()
            .clamp(4, 28)
            .min((width / 3).max(4));
        for (i, row) in panel.rows.iter().enumerate().take(end).skip(start) {
            let rect = Rect::new(
                area.x,
                area.y + lines.len() as u16,
                area.width,
                /*height*/ 1,
            );
            let hit = (rect, Focus::Agent(row.call_id.clone()));
            let active = selected == Some(i);
            let viewed = viewed == Some(i);
            let mut line = Line::from(prefix(active));
            hits.push(hit);
            let bullet = if viewed { "● " } else { "○ " };
            let marker = match row.status {
                SubagentTaskStatus::Running if active && viewed => bullet.cyan().bold(),
                SubagentTaskStatus::Running if active => bullet.cyan(),
                SubagentTaskStatus::Running if viewed => bullet.bold(),
                SubagentTaskStatus::Running => bullet.dim(),
                SubagentTaskStatus::Completed if viewed => bullet.green().bold(),
                SubagentTaskStatus::Completed => bullet.green(),
                SubagentTaskStatus::Failed | SubagentTaskStatus::Killed if viewed => {
                    bullet.red().bold()
                }
                SubagentTaskStatus::Failed | SubagentTaskStatus::Killed => bullet.red(),
            };
            line.push_span(marker);
            let name = truncate_str_to_width(&row.name, label_width);
            let padding = label_width.saturating_sub(display_width(&name));
            line.push_span(if active && viewed {
                name.cyan().bold()
            } else if active {
                name.cyan()
            } else if viewed {
                name.bold()
            } else if row.named {
                name.into()
            } else {
                name.dim()
            });
            line.push_span(" ".repeat(padding + 2));
            let elapsed = row
                .end
                .unwrap_or(panel.now_ms)
                .saturating_sub(row.start)
                .max(0) as u64;
            let time = format_banner_duration(Duration::from_millis(elapsed));
            let mut status = match row.status {
                SubagentTaskStatus::Failed => format!("failed · {time}"),
                SubagentTaskStatus::Killed => format!("stopped · {time}"),
                SubagentTaskStatus::Completed if row.named => "idle".to_string(),
                _ => time,
            };
            let available = width.saturating_sub(line.width());
            if row.tokens > 0 && status != "idle" {
                let direction = if row.has_activity { "↓" } else { "↑" };
                let tokens = format_banner_tokens(row.tokens as u64);
                let extra = format!(" · {direction} {tokens} tokens");
                if display_width(&status) + display_width(&extra) + 6 <= available {
                    status.push_str(&extra);
                }
            }
            let room = available.saturating_sub(display_width(&status));
            let summary = truncate_str_to_width(&row.summary, room.saturating_sub(1));
            let space = room.saturating_sub(display_width(&summary));
            line.push_span(if active && viewed {
                summary.cyan().bold()
            } else if active {
                summary.cyan()
            } else if viewed {
                summary.bold()
            } else {
                summary.dim()
            });
            line.push_span(" ".repeat(space));
            line.push_span(if viewed {
                status.bold()
            } else if active {
                status.into()
            } else {
                status.dim()
            });
            lines.push(line);
        }
        if overflow && end < panel.rows.len() {
            lines.push(format!("  ↓ {} more", panel.rows.len() - end).dim().into());
        }
        let hovered = panel.hovered_row.as_ref().filter(|hit| hits.contains(hit));
        for (rect, line) in area.rows().zip(lines) {
            let highlight = hovered.is_some_and(|(hit, _)| *hit == rect)
                || hits
                    .iter()
                    .any(|(hit, target)| *hit == rect && target == &panel.focus);
            if highlight {
                buf.set_style(rect, panel_highlight_style());
            }
            Widget::render(line, rect, buf);
        }
    }
}

#[cfg(test)]
#[path = "agent_panel_tests.rs"]
mod tests;
