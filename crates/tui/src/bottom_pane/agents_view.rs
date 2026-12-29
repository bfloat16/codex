//! Claude Code-aligned `/agents` interactive bottom-pane view.
//!
//! Displays two primary tabs:
//! - **Running**: live running subagents + up to 5 recently completed subagents, with
//!   `Enter` to inspect full detail/transcript and `x` to stop a running subagent.
//! - **Library**: built-in (`general-purpose`, `Explore`, `Plan`) and user-defined TOML
//!   subagent roles with live running count badges, model/tools summary, and `Enter` to
//!   inspect role details.

use codex_app_server_protocol::SubagentDefinitionSummary;
use codex_app_server_protocol::SubagentTask;
use codex_app_server_protocol::SubagentTaskStatus;
use codex_app_server_protocol::SubagentTranscriptEntry;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::CancellationEvent;
use super::bottom_pane_view::BottomPaneView;
use super::scroll_state::ScrollState;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::render::renderable::Renderable;
use std::cell::Cell;
use std::time::Duration;
use std::time::Instant;

mod render;

/// Stable view ID used to live-refresh an open `/agents` view on subagent notifications.
pub(crate) const AGENTS_VIEW_ID: &str = "agents";

const MAX_RECENT_COMPLETED: usize = 5;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AgentsViewTab {
    Running,
    Library,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum AgentsViewScreen {
    List,
    TaskDetail {
        agent_id: String,
        loading: bool,
        transcript: Vec<SubagentTranscriptEntry>,
        error: Option<String>,
        scroll: usize,
    },
    RoleDetail {
        agent_type: String,
    },
}

pub(crate) struct AgentsView {
    pub(super) tasks: Vec<SubagentTask>,
    pub(super) available_agents: Vec<SubagentDefinitionSummary>,
    pub(super) active_tab: AgentsViewTab,
    user_selected_tab: bool,
    from_panel: bool,
    guard_replacement: bool,
    page_size: Cell<usize>,
    next_read: Option<Instant>,
    screen: AgentsViewScreen,
    pub(super) running_scroll: ScrollState,
    pub(super) library_scroll: ScrollState,
    pub(super) last_detail_max_scroll: Cell<usize>,
    complete: bool,
    app_event_tx: AppEventSender,
}

impl AgentsView {
    pub(crate) fn new(
        tasks: Vec<SubagentTask>,
        available_agents: Vec<SubagentDefinitionSummary>,
        app_event_tx: AppEventSender,
    ) -> Self {
        let active_tab = if tasks.is_empty() {
            AgentsViewTab::Library
        } else {
            AgentsViewTab::Running
        };
        let mut view = Self {
            tasks,
            available_agents,
            active_tab,
            user_selected_tab: false,
            from_panel: false,
            guard_replacement: false,
            page_size: Cell::new(render::MAX_VISIBLE_ROWS),
            next_read: None,
            screen: AgentsViewScreen::List,
            running_scroll: ScrollState::new(),
            library_scroll: ScrollState::new(),
            last_detail_max_scroll: Cell::new(0),
            complete: false,
            app_event_tx,
        };
        view.clamp_selections(/*preserve_agent_id*/ None);
        view
    }

    pub(super) fn inspect(task: SubagentTask, tx: AppEventSender) -> Self {
        let mut view = Self::new(vec![task], Vec::new(), tx);
        view.from_panel = true;
        view.open_selected_detail();
        if let AgentsViewScreen::TaskDetail { scroll, .. } = &mut view.screen {
            *scroll = usize::MAX;
        }
        view
    }

    fn selected_running_agent_id(&self) -> Option<String> {
        let idx = self.running_scroll.selected_idx?;
        self.visible_running_rows()
            .get(idx)
            .map(|task| task.agent_id.clone())
    }

    /// Replaces the full task & library snapshot (called when `thread/subagent/list` returns).
    pub(crate) fn apply_snapshot(
        &mut self,
        tasks: Vec<SubagentTask>,
        available_agents: Vec<SubagentDefinitionSummary>,
    ) {
        let prev_agent_id = self.selected_running_agent_id();
        self.tasks = tasks;
        self.available_agents = available_agents;
        if !self.user_selected_tab && self.total_running_count() > 0 {
            self.active_tab = AgentsViewTab::Running;
        }
        self.clamp_selections(prev_agent_id.as_deref());
    }

    /// Applies a single real-time `SubagentTaskUpdated` notification.
    pub(crate) fn upsert_task(&mut self, task: SubagentTask) {
        let prev_agent_id = self.selected_running_agent_id();
        if let Some(existing) = self.tasks.iter_mut().find(|t| t.agent_id == task.agent_id) {
            *existing = task;
        } else {
            self.tasks.insert(0, task);
        }
        self.clamp_selections(prev_agent_id.as_deref());
    }

    /// Applies the response of `thread/subagent/read` when inspecting a task detail screen.
    pub(crate) fn apply_task_detail(
        &mut self,
        task: SubagentTask,
        transcript: Vec<SubagentTranscriptEntry>,
    ) {
        let agent_id = task.agent_id.clone();
        self.upsert_task(task);
        if let AgentsViewScreen::TaskDetail {
            agent_id: open_id,
            loading,
            transcript: open_transcript,
            error,
            ..
        } = &mut self.screen
            && *open_id == agent_id
        {
            *loading = false;
            *open_transcript = transcript;
            *error = None;
        }
    }

    pub(crate) fn apply_task_detail_error(&mut self, agent_id: &str, message: String) {
        if let AgentsViewScreen::TaskDetail {
            agent_id: open_id,
            loading,
            error,
            ..
        } = &mut self.screen
            && open_id == agent_id
        {
            *loading = false;
            *error = Some(message);
        }
    }

    pub(super) fn visible_running_rows(&self) -> Vec<&SubagentTask> {
        let mut running: Vec<&SubagentTask> = self
            .tasks
            .iter()
            .filter(|t| t.status == SubagentTaskStatus::Running)
            .collect();
        let mut completed: Vec<&SubagentTask> = self
            .tasks
            .iter()
            .filter(|t| t.status != SubagentTaskStatus::Running)
            .collect();
        running.sort_by_key(|task| std::cmp::Reverse(task.started_at_ms));
        completed.sort_by(|a, b| {
            b.ended_at_ms
                .unwrap_or(b.started_at_ms)
                .cmp(&a.ended_at_ms.unwrap_or(a.started_at_ms))
        });
        completed.truncate(MAX_RECENT_COMPLETED);
        running.extend(completed);
        running
    }

    pub(super) fn running_count_for_role(&self, agent_type: &str) -> usize {
        self.tasks
            .iter()
            .filter(|t| t.status == SubagentTaskStatus::Running && t.agent_type == agent_type)
            .count()
    }

    pub(super) fn total_running_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| t.status == SubagentTaskStatus::Running)
            .count()
    }

    fn clamp_selections(&mut self, preserve_agent_id: Option<&str>) {
        let rows = self.visible_running_rows();
        let running_len = rows.len();
        if let Some(target_id) = preserve_agent_id {
            if let Some(new_idx) = rows.iter().position(|t| t.agent_id == target_id) {
                self.running_scroll.selected_idx = Some(new_idx);
            } else {
                self.guard_replacement = true;
            }
        }
        self.running_scroll.clamp_selection(running_len);
        self.running_scroll
            .ensure_visible(running_len, self.page_size.get());
        let lib_len = self.available_agents.len();
        self.library_scroll.clamp_selection(lib_len);
        self.library_scroll
            .ensure_visible(lib_len, self.page_size.get());
    }

    fn active_scroll_and_len(&mut self) -> (&mut ScrollState, usize) {
        match self.active_tab {
            AgentsViewTab::Running => {
                let len = self.visible_running_rows().len();
                (&mut self.running_scroll, len)
            }
            AgentsViewTab::Library => {
                let len = self.available_agents.len();
                (&mut self.library_scroll, len)
            }
        }
    }

    fn open_selected_detail(&mut self) {
        match self.active_tab {
            AgentsViewTab::Running => {
                let selected = self.running_scroll.selected_idx;
                let rows = self.visible_running_rows();
                if let Some(task) = selected.and_then(|idx| rows.get(idx)).copied() {
                    let agent_id = task.agent_id.clone();
                    self.next_read = (task.status == SubagentTaskStatus::Running)
                        .then(|| Instant::now() + Duration::from_secs(/*secs*/ 2));
                    self.screen = AgentsViewScreen::TaskDetail {
                        agent_id: agent_id.clone(),
                        loading: true,
                        transcript: Vec::new(),
                        error: None,
                        scroll: 0,
                    };
                    self.app_event_tx
                        .send(AppEvent::ReadSubagentDetail { agent_id });
                }
            }
            AgentsViewTab::Library => {
                if let Some(role) = self
                    .library_scroll
                    .selected_idx
                    .and_then(|idx| self.available_agents.get(idx))
                {
                    self.screen = AgentsViewScreen::RoleDetail {
                        agent_type: role.agent_type.clone(),
                    };
                }
            }
        }
    }

    fn stop_selected_running_task(&mut self) {
        if matches!(self.screen, AgentsViewScreen::List)
            && std::mem::take(&mut self.guard_replacement)
        {
            return;
        }
        let agent_id = match &self.screen {
            AgentsViewScreen::List if self.active_tab == AgentsViewTab::Running => self
                .running_scroll
                .selected_idx
                .and_then(|idx| self.visible_running_rows().get(idx).copied())
                .filter(|t| t.status == SubagentTaskStatus::Running)
                .map(|t| t.agent_id.clone()),
            AgentsViewScreen::TaskDetail { agent_id, .. } => self
                .tasks
                .iter()
                .find(|t| &t.agent_id == agent_id && t.status == SubagentTaskStatus::Running)
                .map(|t| t.agent_id.clone()),
            _ => None,
        };
        if let Some(agent_id) = agent_id {
            self.app_event_tx.send(AppEvent::StopSubagent { agent_id });
        }
    }
}

impl BottomPaneView for AgentsView {
    fn view_id(&self) -> Option<&'static str> {
        Some(AGENTS_VIEW_ID)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn is_complete(&self) -> bool {
        self.complete
    }

    fn prefer_esc_to_handle_key_event(&self) -> bool {
        true
    }

    fn on_ctrl_c(&mut self) -> CancellationEvent {
        self.complete = true;
        CancellationEvent::Handled
    }

    fn next_frame_delay(&self) -> Option<Duration> {
        self.next_read.map(|due| {
            due.saturating_duration_since(Instant::now())
                .max(Duration::from_millis(/*millis*/ 250))
        })
    }

    fn pre_draw_tick(&mut self, now: Instant) -> bool {
        if let AgentsViewScreen::TaskDetail {
            agent_id, loading, ..
        } = &mut self.screen
            && !*loading
            && let Some(due) = self.next_read
        {
            let running = self
                .tasks
                .iter()
                .any(|t| t.agent_id == *agent_id && t.status == SubagentTaskStatus::Running);
            if !running || due <= now {
                self.next_read = running.then(|| now + Duration::from_secs(/*secs*/ 2));
                *loading = true;
                self.app_event_tx.send(AppEvent::ReadSubagentDetail {
                    agent_id: agent_id.clone(),
                });
            }
        }
        false
    }

    fn handle_key_event(&mut self, key_event: KeyEvent) {
        let Some(code) = super::background_controls::browser_key(key_event) else {
            return;
        };
        let page = self.page_size.get().max(1);
        match code {
            KeyCode::Char('q') => self.complete = true,
            KeyCode::Esc | KeyCode::Left | KeyCode::Backspace
                if !matches!(self.screen, AgentsViewScreen::List) =>
            {
                self.next_read = None;
                if self.from_panel {
                    self.complete = true;
                } else {
                    self.screen = AgentsViewScreen::List;
                }
            }
            KeyCode::Char('x') => self.stop_selected_running_task(),
            _ => match &mut self.screen {
                AgentsViewScreen::List => match code {
                    KeyCode::Esc => self.complete = true,
                    KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right => {
                        self.user_selected_tab = true;
                        self.active_tab = match self.active_tab {
                            AgentsViewTab::Running => AgentsViewTab::Library,
                            AgentsViewTab::Library => AgentsViewTab::Running,
                        };
                    }
                    KeyCode::Enter => self.open_selected_detail(),
                    KeyCode::Char('f') if self.active_tab == AgentsViewTab::Running => {
                        self.open_selected_detail();
                        if let AgentsViewScreen::TaskDetail { scroll, .. } = &mut self.screen {
                            *scroll = usize::MAX;
                        }
                    }
                    KeyCode::Char('r') => self.app_event_tx.send(AppEvent::RefreshSubagents),
                    _ => {
                        let (scroll, len) = self.active_scroll_and_len();
                        if super::background_controls::navigate_list(code, scroll, len, page) {
                            self.guard_replacement = false;
                        }
                    }
                },
                AgentsViewScreen::TaskDetail {
                    agent_id,
                    scroll,
                    loading,
                    ..
                } => {
                    if code == KeyCode::Char('r') && !*loading {
                        *loading = true;
                        self.app_event_tx.send(AppEvent::ReadSubagentDetail {
                            agent_id: agent_id.clone(),
                        });
                    } else {
                        super::background_controls::navigate_detail(
                            code,
                            scroll,
                            self.last_detail_max_scroll.get(),
                            page,
                        );
                    }
                }
                AgentsViewScreen::RoleDetail { .. } => {}
            },
        }
    }
}

impl Renderable for AgentsView {
    fn desired_height(&self, width: u16) -> u16 {
        render::desired_height(self, width)
    }
    fn render(&self, area: Rect, buf: &mut Buffer) {
        render::render(self, area, buf);
    }
}

#[cfg(test)]
#[path = "../../test/bottom_pane/agents_view_tests.rs"]
mod tests;
