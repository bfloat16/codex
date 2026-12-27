//! Claude Code-aligned unified background tasks bottom-pane view (`/tasks`, `/ps`, `↓`, `Shift+Down`).
//!
//! Displays and manages all three background task categories in one interactive manager:
//! - **Shells** (`local_bash` / `unified_exec`): inspect live output tail, runtime, cwd, output file, and stop individually (`x`).
//! - **Local Agents** (`local_agent` / subagents): inspect live recent tool activity + scrollable transcript, and stop individually (`x`).
//! - **MCP Tasks** (`mcp_task`): inspect live server progress, arguments, and scrollable output/error, and cancel individually (`x`).

use std::cell::Cell;

use codex_app_server_protocol::McpTask;
use codex_app_server_protocol::McpTaskStatus;
use codex_app_server_protocol::SubagentTask;
use codex_app_server_protocol::SubagentTaskStatus;
use codex_app_server_protocol::SubagentTranscriptEntry;
use codex_app_server_protocol::ThreadBackgroundTerminal;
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

mod render;

/// Stable view ID used to live-refresh an open `/tasks` view on background task notifications.
pub(crate) const TASKS_VIEW_ID: &str = "tasks";

const MAX_RECENT_COMPLETED_PER_KIND: usize = 5;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TasksViewTab {
    All,
    Shells,
    Agents,
    Mcp,
}

impl TasksViewTab {
    fn next(self) -> Self {
        match self {
            Self::All => Self::Shells,
            Self::Shells => Self::Agents,
            Self::Agents => Self::Mcp,
            Self::Mcp => Self::All,
        }
    }

    fn prev(self) -> Self {
        match self {
            Self::All => Self::Mcp,
            Self::Shells => Self::All,
            Self::Agents => Self::Shells,
            Self::Mcp => Self::Agents,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum TaskRowId {
    Shell(String),
    Agent(String),
    Mcp(String),
}

#[derive(Clone, Debug)]
pub(super) enum TaskDetailScreen {
    Shell {
        process_id: String,
        loading: bool,
        output: String,
        pending_live_lines: Vec<String>,
        total_bytes: u64,
        truncated: bool,
        error: Option<String>,
        scroll: usize,
    },
    Agent {
        agent_id: String,
        loading: bool,
        transcript: Vec<SubagentTranscriptEntry>,
        error: Option<String>,
        scroll: usize,
    },
    Mcp {
        task_id: String,
        loading: bool,
        output: String,
        total_bytes: u64,
        truncated: bool,
        error: Option<String>,
        scroll: usize,
    },
}

#[derive(Clone, Debug)]
pub(super) enum TasksViewScreen {
    List,
    Detail(TaskDetailScreen),
}

pub(crate) struct TasksView {
    pub(super) shells: Vec<ThreadBackgroundTerminal>,
    pub(super) agents: Vec<SubagentTask>,
    pub(super) mcp_tasks: Vec<McpTask>,
    pub(super) active_tab: TasksViewTab,
    pub(super) screen: TasksViewScreen,
    skipped_list_on_mount: bool,
    pub(super) scroll: ScrollState,
    pub(super) last_detail_max_scroll: Cell<usize>,
    complete: bool,
    app_event_tx: AppEventSender,
}

impl TasksView {
    pub(crate) fn new(
        shells: Vec<ThreadBackgroundTerminal>,
        agents: Vec<SubagentTask>,
        mcp_tasks: Vec<McpTask>,
        initial_tab: TasksViewTab,
        app_event_tx: AppEventSender,
    ) -> Self {
        let mut view = Self {
            shells,
            agents,
            mcp_tasks,
            active_tab: initial_tab,
            screen: TasksViewScreen::List,
            skipped_list_on_mount: false,
            scroll: ScrollState::new(),
            last_detail_max_scroll: Cell::new(0),
            complete: false,
            app_event_tx,
        };
        view.clamp_selection(/*preserve*/ None);

        // Mirror Claude Code's BackgroundTasksDialog: when opened in unified `All` mode
        // with exactly 1 running task, jump directly to its detail screen.
        if initial_tab == TasksViewTab::All {
            let running = view.running_row_ids();
            if running.len() == 1
                && let Some(only) = running.into_iter().next()
            {
                view.skipped_list_on_mount = true;
                view.open_detail_for(only);
            }
        }
        view
    }

    pub(crate) fn select_tab(&mut self, tab: TasksViewTab) {
        self.active_tab = tab;
        self.screen = TasksViewScreen::List;
        self.skipped_list_on_mount = false;
        self.clamp_selection(/*preserve*/ None);
    }

    pub(crate) fn apply_shells(&mut self, mut shells: Vec<ThreadBackgroundTerminal>) {
        let prev = self.selected_row_id();
        // Preserve authoritative metadata (output_file, started_at_ms) when a local
        // cached refresh arrives without those fields populated yet.
        for incoming in &mut shells {
            if let Some(existing) = self
                .shells
                .iter()
                .find(|s| s.process_id == incoming.process_id)
            {
                if incoming.output_file.is_none() {
                    incoming.output_file = existing.output_file.clone();
                }
                if incoming.started_at_ms.is_none() {
                    incoming.started_at_ms = existing.started_at_ms;
                }
            }
        }
        self.shells = shells;
        self.clamp_selection(prev.as_ref());
    }

    pub(crate) fn apply_agents(&mut self, agents: Vec<SubagentTask>) {
        let prev = self.selected_row_id();
        self.agents = agents;
        self.clamp_selection(prev.as_ref());
    }

    pub(crate) fn upsert_agent(&mut self, task: SubagentTask) {
        let prev = self.selected_row_id();
        if let Some(existing) = self.agents.iter_mut().find(|t| t.agent_id == task.agent_id) {
            *existing = task;
        } else {
            self.agents.insert(0, task);
        }
        self.clamp_selection(prev.as_ref());
    }

    pub(crate) fn apply_mcp_tasks(&mut self, tasks: Vec<McpTask>) {
        let prev = self.selected_row_id();
        self.mcp_tasks = tasks;
        self.clamp_selection(prev.as_ref());
    }

    pub(crate) fn upsert_mcp_task(&mut self, task: McpTask) {
        let prev = self.selected_row_id();
        if let Some(existing) = self
            .mcp_tasks
            .iter_mut()
            .find(|t| t.task_id == task.task_id)
        {
            *existing = task;
        } else {
            self.mcp_tasks.insert(0, task);
        }
        self.clamp_selection(prev.as_ref());
    }

    pub(crate) fn update_mcp_progress(&mut self, item_id: &str, message: &str) {
        if let Some(task) = self.mcp_tasks.iter_mut().find(|t| t.task_id == item_id) {
            task.progress_message = Some(message.to_string());
        }
    }

    pub(crate) fn append_shell_output_lines(&mut self, process_id: &str, lines: &[String]) {
        if lines.is_empty() {
            return;
        }
        if let TasksViewScreen::Detail(TaskDetailScreen::Shell {
            process_id: open_id,
            loading,
            output,
            pending_live_lines,
            total_bytes,
            truncated,
            ..
        }) = &mut self.screen
            && open_id == process_id
        {
            if *loading {
                pending_live_lines.extend(lines.iter().cloned());
                const MAX_PENDING_LINES: usize = 256;
                if pending_live_lines.len() > MAX_PENDING_LINES {
                    let drop_count = pending_live_lines.len() - MAX_PENDING_LINES;
                    pending_live_lines.drain(0..drop_count);
                }
                return;
            }
            append_and_trim_live_output(output, total_bytes, truncated, lines);
        }
    }

    pub(crate) fn apply_shell_detail(
        &mut self,
        terminal: ThreadBackgroundTerminal,
        output: String,
        total_bytes: u64,
        truncated: bool,
    ) {
        let process_id = terminal.process_id.clone();
        if let Some(existing) = self
            .shells
            .iter_mut()
            .find(|s| s.process_id == terminal.process_id)
        {
            *existing = terminal;
        }
        if let TasksViewScreen::Detail(TaskDetailScreen::Shell {
            process_id: open_id,
            loading,
            output: open_output,
            pending_live_lines,
            total_bytes: open_bytes,
            truncated: open_truncated,
            error,
            ..
        }) = &mut self.screen
            && *open_id == process_id
        {
            *loading = false;
            *open_output = output;
            *open_bytes = total_bytes;
            *open_truncated = truncated;
            *error = None;
            if !pending_live_lines.is_empty() {
                let pending = std::mem::take(pending_live_lines);
                let missing: Vec<String> = pending
                    .into_iter()
                    .filter(|line| {
                        !open_output.ends_with(line) && !open_output.contains(&format!("{line}\n"))
                    })
                    .collect();
                append_and_trim_live_output(open_output, open_bytes, open_truncated, &missing);
            }
        }
    }

    pub(crate) fn apply_shell_detail_error(&mut self, process_id: &str, message: String) {
        if let TasksViewScreen::Detail(TaskDetailScreen::Shell {
            process_id: open_id,
            loading,
            error,
            ..
        }) = &mut self.screen
            && open_id == process_id
        {
            *loading = false;
            *error = Some(message);
        }
    }

    pub(crate) fn apply_agent_detail(
        &mut self,
        task: SubagentTask,
        transcript: Vec<SubagentTranscriptEntry>,
    ) {
        let agent_id = task.agent_id.clone();
        self.upsert_agent(task);
        if let TasksViewScreen::Detail(TaskDetailScreen::Agent {
            agent_id: open_id,
            loading,
            transcript: open_transcript,
            error,
            ..
        }) = &mut self.screen
            && *open_id == agent_id
        {
            *loading = false;
            *open_transcript = transcript;
            *error = None;
        }
    }

    pub(crate) fn apply_agent_detail_error(&mut self, agent_id: &str, message: String) {
        if let TasksViewScreen::Detail(TaskDetailScreen::Agent {
            agent_id: open_id,
            loading,
            error,
            ..
        }) = &mut self.screen
            && open_id == agent_id
        {
            *loading = false;
            *error = Some(message);
        }
    }

    pub(crate) fn apply_mcp_detail(
        &mut self,
        task: McpTask,
        output: String,
        total_bytes: u64,
        truncated: bool,
    ) {
        let task_id = task.task_id.clone();
        self.upsert_mcp_task(task);
        if let TasksViewScreen::Detail(TaskDetailScreen::Mcp {
            task_id: open_id,
            loading,
            output: open_output,
            total_bytes: open_bytes,
            truncated: open_truncated,
            error,
            ..
        }) = &mut self.screen
            && *open_id == task_id
        {
            *loading = false;
            *open_output = output;
            *open_bytes = total_bytes;
            *open_truncated = truncated;
            *error = None;
        }
    }

    pub(crate) fn apply_mcp_detail_error(&mut self, task_id: &str, message: String) {
        if let TasksViewScreen::Detail(TaskDetailScreen::Mcp {
            task_id: open_id,
            loading,
            error,
            ..
        }) = &mut self.screen
            && open_id == task_id
        {
            *loading = false;
            *error = Some(message);
        }
    }

    pub(super) fn visible_agents(&self) -> Vec<&SubagentTask> {
        let mut running: Vec<&SubagentTask> = self
            .agents
            .iter()
            .filter(|t| t.status == SubagentTaskStatus::Running)
            .collect();
        let mut completed: Vec<&SubagentTask> = self
            .agents
            .iter()
            .filter(|t| t.status != SubagentTaskStatus::Running)
            .collect();
        running.sort_by(|a, b| b.started_at_ms.cmp(&a.started_at_ms));
        completed.sort_by(|a, b| {
            b.ended_at_ms
                .unwrap_or(b.started_at_ms)
                .cmp(&a.ended_at_ms.unwrap_or(a.started_at_ms))
        });
        completed.truncate(MAX_RECENT_COMPLETED_PER_KIND);
        running.extend(completed);
        running
    }

    pub(super) fn visible_mcp_tasks(&self) -> Vec<&McpTask> {
        let mut running: Vec<&McpTask> = self
            .mcp_tasks
            .iter()
            .filter(|t| t.status == McpTaskStatus::Running)
            .collect();
        let mut completed: Vec<&McpTask> = self
            .mcp_tasks
            .iter()
            .filter(|t| t.status != McpTaskStatus::Running)
            .collect();
        running.sort_by(|a, b| b.started_at_ms.cmp(&a.started_at_ms));
        completed.sort_by(|a, b| {
            b.ended_at_ms
                .unwrap_or(b.started_at_ms)
                .cmp(&a.ended_at_ms.unwrap_or(a.started_at_ms))
        });
        completed.truncate(MAX_RECENT_COMPLETED_PER_KIND);
        running.extend(completed);
        running
    }

    pub(super) fn visible_row_ids(&self) -> Vec<TaskRowId> {
        let mut ids = Vec::new();
        if matches!(self.active_tab, TasksViewTab::All | TasksViewTab::Shells) {
            for shell in &self.shells {
                ids.push(TaskRowId::Shell(shell.process_id.clone()));
            }
        }
        if matches!(self.active_tab, TasksViewTab::All | TasksViewTab::Agents) {
            for agent in self.visible_agents() {
                ids.push(TaskRowId::Agent(agent.agent_id.clone()));
            }
        }
        if matches!(self.active_tab, TasksViewTab::All | TasksViewTab::Mcp) {
            for task in self.visible_mcp_tasks() {
                ids.push(TaskRowId::Mcp(task.task_id.clone()));
            }
        }
        ids
    }

    fn running_row_ids(&self) -> Vec<TaskRowId> {
        let mut ids = Vec::new();
        for shell in &self.shells {
            ids.push(TaskRowId::Shell(shell.process_id.clone()));
        }
        for agent in &self.agents {
            if agent.status == SubagentTaskStatus::Running {
                ids.push(TaskRowId::Agent(agent.agent_id.clone()));
            }
        }
        for task in &self.mcp_tasks {
            if task.status == McpTaskStatus::Running {
                ids.push(TaskRowId::Mcp(task.task_id.clone()));
            }
        }
        ids
    }

    pub(super) fn running_agent_count(&self) -> usize {
        self.agents
            .iter()
            .filter(|t| t.status == SubagentTaskStatus::Running)
            .count()
    }

    pub(super) fn running_mcp_count(&self) -> usize {
        self.mcp_tasks
            .iter()
            .filter(|t| t.status == McpTaskStatus::Running)
            .count()
    }

    fn selected_row_id(&self) -> Option<TaskRowId> {
        let idx = self.scroll.selected_idx?;
        self.visible_row_ids().get(idx).cloned()
    }

    fn clamp_selection(&mut self, preserve: Option<&TaskRowId>) {
        let rows = self.visible_row_ids();
        let len = rows.len();
        if let Some(target) = preserve
            && let Some(pos) = rows.iter().position(|row| row == target)
        {
            self.scroll.selected_idx = Some(pos);
        }
        self.scroll.clamp_selection(len);
        self.scroll.ensure_visible(len, render::MAX_VISIBLE_ROWS);
    }

    fn open_detail_for(&mut self, id: TaskRowId) {
        self.last_detail_max_scroll.set(0);
        match id {
            TaskRowId::Shell(process_id) => {
                self.screen = TasksViewScreen::Detail(TaskDetailScreen::Shell {
                    process_id: process_id.clone(),
                    loading: true,
                    output: String::new(),
                    pending_live_lines: Vec::new(),
                    total_bytes: 0,
                    truncated: false,
                    error: None,
                    scroll: 0,
                });
                self.app_event_tx
                    .send(AppEvent::ReadBackgroundTerminal { process_id });
            }
            TaskRowId::Agent(agent_id) => {
                self.screen = TasksViewScreen::Detail(TaskDetailScreen::Agent {
                    agent_id: agent_id.clone(),
                    loading: true,
                    transcript: Vec::new(),
                    error: None,
                    scroll: 0,
                });
                self.app_event_tx
                    .send(AppEvent::ReadSubagentDetail { agent_id });
            }
            TaskRowId::Mcp(task_id) => {
                self.screen = TasksViewScreen::Detail(TaskDetailScreen::Mcp {
                    task_id: task_id.clone(),
                    loading: true,
                    output: String::new(),
                    total_bytes: 0,
                    truncated: false,
                    error: None,
                    scroll: 0,
                });
                self.app_event_tx
                    .send(AppEvent::ReadMcpTaskDetail { task_id });
            }
        }
    }

    fn stop_selected_task(&mut self) {
        let target = match &self.screen {
            TasksViewScreen::List => self.selected_row_id(),
            TasksViewScreen::Detail(TaskDetailScreen::Shell { process_id, .. }) => {
                Some(TaskRowId::Shell(process_id.clone()))
            }
            TasksViewScreen::Detail(TaskDetailScreen::Agent { agent_id, .. }) => {
                Some(TaskRowId::Agent(agent_id.clone()))
            }
            TasksViewScreen::Detail(TaskDetailScreen::Mcp { task_id, .. }) => {
                Some(TaskRowId::Mcp(task_id.clone()))
            }
        };
        let Some(target) = target else {
            return;
        };
        match target {
            TaskRowId::Shell(process_id) => {
                if self.shells.iter().any(|s| s.process_id == process_id) {
                    self.app_event_tx
                        .send(AppEvent::TerminateBackgroundTerminal { process_id });
                }
            }
            TaskRowId::Agent(agent_id) => {
                if self
                    .agents
                    .iter()
                    .any(|t| t.agent_id == agent_id && t.status == SubagentTaskStatus::Running)
                {
                    self.app_event_tx.send(AppEvent::StopSubagent { agent_id });
                }
            }
            TaskRowId::Mcp(task_id) => {
                if self
                    .mcp_tasks
                    .iter()
                    .any(|t| t.task_id == task_id && t.status == McpTaskStatus::Running)
                {
                    self.app_event_tx.send(AppEvent::StopMcpTask { task_id });
                }
            }
        }
    }

    fn refresh_current_detail(&mut self) {
        match &mut self.screen {
            TasksViewScreen::Detail(TaskDetailScreen::Shell {
                process_id,
                loading,
                ..
            }) => {
                *loading = true;
                self.app_event_tx.send(AppEvent::ReadBackgroundTerminal {
                    process_id: process_id.clone(),
                });
            }
            TasksViewScreen::Detail(TaskDetailScreen::Agent {
                agent_id, loading, ..
            }) => {
                *loading = true;
                self.app_event_tx.send(AppEvent::ReadSubagentDetail {
                    agent_id: agent_id.clone(),
                });
            }
            TasksViewScreen::Detail(TaskDetailScreen::Mcp {
                task_id, loading, ..
            }) => {
                *loading = true;
                self.app_event_tx.send(AppEvent::ReadMcpTaskDetail {
                    task_id: task_id.clone(),
                });
            }
            TasksViewScreen::List => {
                self.app_event_tx.send(AppEvent::RefreshBackgroundTasks);
            }
        }
    }

    fn leave_detail(&mut self) {
        if self.skipped_list_on_mount && self.visible_row_ids().len() <= 1 {
            self.complete = true;
        } else {
            self.skipped_list_on_mount = false;
            self.screen = TasksViewScreen::List;
        }
    }
}

impl BottomPaneView for TasksView {
    fn view_id(&self) -> Option<&'static str> {
        Some(TASKS_VIEW_ID)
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
            TasksViewScreen::List => match key_event.code {
                KeyCode::Esc => self.complete = true,
                KeyCode::Char('q') if no_ctrl_or_alt => self.complete = true,
                KeyCode::Tab | KeyCode::Right => {
                    self.active_tab = self.active_tab.next();
                    self.clamp_selection(/*preserve*/ None);
                }
                KeyCode::BackTab | KeyCode::Left => {
                    self.active_tab = self.active_tab.prev();
                    self.clamp_selection(/*preserve*/ None);
                }
                KeyCode::Up => {
                    let len = self.visible_row_ids().len();
                    self.scroll.move_up_wrap(len);
                    self.scroll.ensure_visible(len, render::MAX_VISIBLE_ROWS);
                }
                KeyCode::Char('k') if no_ctrl_or_alt => {
                    let len = self.visible_row_ids().len();
                    self.scroll.move_up_wrap(len);
                    self.scroll.ensure_visible(len, render::MAX_VISIBLE_ROWS);
                }
                KeyCode::Down => {
                    let len = self.visible_row_ids().len();
                    self.scroll.move_down_wrap(len);
                    self.scroll.ensure_visible(len, render::MAX_VISIBLE_ROWS);
                }
                KeyCode::Char('j') if no_ctrl_or_alt => {
                    let len = self.visible_row_ids().len();
                    self.scroll.move_down_wrap(len);
                    self.scroll.ensure_visible(len, render::MAX_VISIBLE_ROWS);
                }
                KeyCode::Enter => {
                    if let Some(id) = self.selected_row_id() {
                        self.open_detail_for(id);
                    }
                }
                KeyCode::Char('x') if no_ctrl_or_alt => {
                    self.stop_selected_task();
                }
                KeyCode::Char('r') if no_ctrl_or_alt => {
                    self.app_event_tx.send(AppEvent::RefreshBackgroundTasks);
                }
                _ => {}
            },
            TasksViewScreen::Detail(detail) => {
                let scroll = match detail {
                    TaskDetailScreen::Shell { scroll, .. }
                    | TaskDetailScreen::Agent { scroll, .. }
                    | TaskDetailScreen::Mcp { scroll, .. } => scroll,
                };
                match key_event.code {
                    KeyCode::Esc | KeyCode::Left | KeyCode::Backspace => {
                        self.leave_detail();
                    }
                    KeyCode::Char('q') if no_ctrl_or_alt => {
                        self.complete = true;
                    }
                    KeyCode::Up => *scroll = (*scroll).min(max_detail_scroll).saturating_sub(1),
                    KeyCode::Char('k') if no_ctrl_or_alt => {
                        *scroll = (*scroll).min(max_detail_scroll).saturating_sub(1);
                    }
                    KeyCode::Down => *scroll = scroll.saturating_add(1).min(max_detail_scroll),
                    KeyCode::Char('j') if no_ctrl_or_alt => {
                        *scroll = scroll.saturating_add(1).min(max_detail_scroll)
                    }
                    KeyCode::PageUp => {
                        *scroll = (*scroll).min(max_detail_scroll).saturating_sub(6);
                    }
                    KeyCode::PageDown => {
                        *scroll = scroll.saturating_add(6).min(max_detail_scroll);
                    }
                    KeyCode::Char('x') if no_ctrl_or_alt => {
                        self.stop_selected_task();
                    }
                    KeyCode::Char('r') if no_ctrl_or_alt => {
                        self.refresh_current_detail();
                    }
                    _ => {}
                }
            }
        }
    }
}

impl Renderable for TasksView {
    fn desired_height(&self, width: u16) -> u16 {
        render::desired_height(self, width)
    }

    fn render(&self, area: Rect, buf: &mut Buffer) {
        render::render(self, area, buf);
    }
}

fn append_and_trim_live_output(
    output: &mut String,
    total_bytes: &mut u64,
    truncated: &mut bool,
    lines: &[String],
) {
    for line in lines {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(line);
        output.push('\n');
        *total_bytes = total_bytes.saturating_add((line.len() + 1) as u64);
    }
    const MAX_LIVE_OUTPUT_BYTES: usize = 32_768;
    if output.len() > MAX_LIVE_OUTPUT_BYTES {
        let mut trim_start = output.len() - MAX_LIVE_OUTPUT_BYTES;
        while trim_start < output.len() && !output.is_char_boundary(trim_start) {
            trim_start += 1;
        }
        let cut = output[trim_start..]
            .find('\n')
            .map_or(trim_start, |offset| trim_start + offset + 1);
        output.drain(..cut);
        *truncated = true;
    }
}

#[cfg(test)]
#[path = "../../test/bottom_pane/tasks_view_tests.rs"]
mod tests;
