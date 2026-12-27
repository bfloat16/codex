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
use crossterm::event::KeyModifiers;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use super::CancellationEvent;
use super::bottom_pane_view::BottomPaneView;
use super::scroll_state::ScrollState;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::key_hint;
use crate::render::renderable::Renderable;
use std::cell::Cell;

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
        running.sort_by(|a, b| b.started_at_ms.cmp(&a.started_at_ms));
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
        if let Some(target_id) = preserve_agent_id
            && let Some(new_idx) = rows.iter().position(|t| t.agent_id == target_id)
        {
            self.running_scroll.selected_idx = Some(new_idx);
        }
        self.running_scroll.clamp_selection(running_len);
        self.running_scroll
            .ensure_visible(running_len, render::MAX_VISIBLE_ROWS);
        let lib_len = self.available_agents.len();
        self.library_scroll.clamp_selection(lib_len);
        self.library_scroll
            .ensure_visible(lib_len, render::MAX_VISIBLE_ROWS);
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

    fn handle_key_event(&mut self, key_event: KeyEvent) {
        if key_event.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key_event.code, KeyCode::Char('c'))
        {
            self.complete = true;
            return;
        }

        let no_ctrl_or_alt = !key_hint::has_ctrl_or_alt(key_event.modifiers);
        let max_detail_scroll = self.last_detail_max_scroll.get();

        match &mut self.screen {
            AgentsViewScreen::List => match key_event.code {
                KeyCode::Esc => {
                    self.complete = true;
                }
                KeyCode::Char('q') if no_ctrl_or_alt => {
                    self.complete = true;
                }
                KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right => {
                    self.user_selected_tab = true;
                    self.active_tab = match self.active_tab {
                        AgentsViewTab::Running => AgentsViewTab::Library,
                        AgentsViewTab::Library => AgentsViewTab::Running,
                    };
                }
                KeyCode::Up => {
                    let (scroll, len) = self.active_scroll_and_len();
                    scroll.move_up_wrap(len);
                    scroll.ensure_visible(len, render::MAX_VISIBLE_ROWS);
                }
                KeyCode::Char('k') if no_ctrl_or_alt => {
                    let (scroll, len) = self.active_scroll_and_len();
                    scroll.move_up_wrap(len);
                    scroll.ensure_visible(len, render::MAX_VISIBLE_ROWS);
                }
                KeyCode::Down => {
                    let (scroll, len) = self.active_scroll_and_len();
                    scroll.move_down_wrap(len);
                    scroll.ensure_visible(len, render::MAX_VISIBLE_ROWS);
                }
                KeyCode::Char('j') if no_ctrl_or_alt => {
                    let (scroll, len) = self.active_scroll_and_len();
                    scroll.move_down_wrap(len);
                    scroll.ensure_visible(len, render::MAX_VISIBLE_ROWS);
                }
                KeyCode::Enter => {
                    self.open_selected_detail();
                }
                KeyCode::Char('x') if no_ctrl_or_alt => {
                    self.stop_selected_running_task();
                }
                KeyCode::Char('r') if no_ctrl_or_alt => {
                    self.app_event_tx.send(AppEvent::RefreshSubagents);
                }
                _ => {}
            },
            AgentsViewScreen::TaskDetail {
                agent_id, scroll, ..
            } => match key_event.code {
                KeyCode::Esc | KeyCode::Left | KeyCode::Backspace => {
                    self.screen = AgentsViewScreen::List;
                }
                KeyCode::Char('q') if no_ctrl_or_alt => {
                    self.complete = true;
                }
                KeyCode::Up => {
                    *scroll = (*scroll).min(max_detail_scroll).saturating_sub(1);
                }
                KeyCode::Char('k') if no_ctrl_or_alt => {
                    *scroll = (*scroll).min(max_detail_scroll).saturating_sub(1);
                }
                KeyCode::Down => {
                    *scroll = scroll.saturating_add(1).min(max_detail_scroll);
                }
                KeyCode::Char('j') if no_ctrl_or_alt => {
                    *scroll = scroll.saturating_add(1).min(max_detail_scroll);
                }
                KeyCode::PageUp => {
                    *scroll = (*scroll).min(max_detail_scroll).saturating_sub(6);
                }
                KeyCode::PageDown => {
                    *scroll = scroll.saturating_add(6).min(max_detail_scroll);
                }
                KeyCode::Char('x') if no_ctrl_or_alt => {
                    self.stop_selected_running_task();
                }
                KeyCode::Char('r') if no_ctrl_or_alt => {
                    let id = agent_id.clone();
                    self.app_event_tx
                        .send(AppEvent::ReadSubagentDetail { agent_id: id });
                }
                _ => {}
            },
            AgentsViewScreen::RoleDetail { .. } => match key_event.code {
                KeyCode::Esc | KeyCode::Left | KeyCode::Backspace => {
                    self.screen = AgentsViewScreen::List;
                }
                KeyCode::Char('q') if no_ctrl_or_alt => {
                    self.complete = true;
                }
                _ => {}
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
