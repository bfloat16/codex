//! Claude Code-aligned unified background tasks bottom-pane view (`/tasks`, `/ps`, `↓`, `Shift+Down`).
//!
//! Displays and manages background tasks in one interactive manager:
//! - **Shells** (`local_bash` / `unified_exec`): inspect live output tail, runtime, cwd, output file, and stop individually (`x`).
//! - **Monitors**: follow terminal, WebSocket or MCP activity and reopen recent output.
//! - **Local Agents** (`local_agent` / subagents): inspect live recent tool activity + scrollable transcript, and stop individually (`x`).
//! - **MCP Tasks** (`mcp_task`): inspect live server progress, arguments, and scrollable output/error, and cancel individually (`x`).
//! - **Workflows** (`/workflows`): follow phases, agents, and logs, inspect the result, or stop the run.

use std::cell::Cell;
use std::cmp::Reverse;
use std::time::Duration;
use std::time::Instant;

use codex_app_server_protocol::McpTask;
use codex_app_server_protocol::McpTaskStatus;
use codex_app_server_protocol::SubagentTask;
use codex_app_server_protocol::SubagentTaskStatus;
use codex_app_server_protocol::SubagentTranscriptEntry;
use codex_app_server_protocol::ThreadBackgroundTerminal;
use codex_protocol::workflow::WorkflowAction;
use codex_protocol::workflow::WorkflowSnapshot;
use codex_protocol::workflow::WorkflowStatus;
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

mod navigation;
mod render;
#[cfg(test)]
#[path = "tasks_view_tests.rs"]
mod tests;
mod workflow;

/// Stable view ID used to live-refresh an open `/tasks` view on background task notifications.
pub(crate) const TASKS_VIEW_ID: &str = "tasks";

pub(crate) const MAX_RECENT_COMPLETED_PER_KIND: usize = 5;
pub(crate) const MONITOR_SERVER: &str = "codex-monitor";

pub(crate) fn workflow_active(task: &WorkflowSnapshot) -> bool {
    matches!(
        task.status,
        WorkflowStatus::Running | WorkflowStatus::Paused
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TasksViewTab {
    All,
    Shells,
    Workflows,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Section {
    Shells,
    Monitors,
    Workflows,
    Mcp,
    Agents,
    Completed,
}

impl Section {
    fn terminal(shell: &ThreadBackgroundTerminal) -> Self {
        if shell.monitor_description.is_some() {
            Self::Monitors
        } else {
            Self::Shells
        }
    }

    fn mcp(task: &McpTask) -> Self {
        if task.server == MONITOR_SERVER {
            Self::Monitors
        } else {
            Self::Mcp
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum TaskRowId {
    Shell(String),
    Agent(String),
    Mcp(String),
    Workflow(String),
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
    Workflow(Box<workflow::Browser>),
}

pub(crate) struct TasksView {
    pub(super) shells: Vec<ThreadBackgroundTerminal>,
    pub(super) agents: Vec<SubagentTask>,
    pub(super) mcp_tasks: Vec<McpTask>,
    workflows: Vec<WorkflowSnapshot>,
    pub(crate) workflow_error: Option<String>,
    pub(super) active_tab: TasksViewTab,
    pub(super) screen: TasksViewScreen,
    skipped_list_on_mount: bool,
    pub(super) transcript_mode: bool,
    parent_scroll: Option<usize>,
    pub(super) page_size: Cell<usize>,
    guard_replacement: bool,
    last_read: Instant,
    final_read: bool,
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
        workflows: Vec<WorkflowSnapshot>,
        initial_tab: TasksViewTab,
        app_event_tx: AppEventSender,
    ) -> Self {
        let mut view = Self {
            shells,
            agents,
            mcp_tasks,
            workflows,
            workflow_error: None,
            active_tab: initial_tab,
            screen: TasksViewScreen::List,
            skipped_list_on_mount: false,
            transcript_mode: false,
            parent_scroll: None,
            page_size: Cell::new(render::MAX_VISIBLE_ROWS),
            guard_replacement: false,
            last_read: Instant::now(),
            final_read: false,
            scroll: ScrollState::new(),
            last_detail_max_scroll: Cell::new(0),
            complete: false,
            app_event_tx,
        };
        view.clamp_selection(/*preserve*/ None);

        if initial_tab != TasksViewTab::Shells
            && let [only] = view.visible_row_ids().as_slice()
            && view.running_row_ids().contains(only)
        {
            view.skipped_list_on_mount = true;
            view.open_detail_for(only.clone());
        }
        view
    }

    pub(crate) fn select_tab(&mut self, tab: TasksViewTab) {
        self.active_tab = tab;
        self.transcript_mode = false;
        self.parent_scroll = None;
        self.final_read = false;
        self.guard_replacement = false;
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
                .find(|s| s.process_id == incoming.process_id && s.item_id == incoming.item_id)
            {
                if existing.ended_at_ms.is_some() && incoming.ended_at_ms.is_none() {
                    incoming.clone_from(existing);
                    continue;
                }
                if incoming.output_file.is_none() {
                    incoming.output_file = existing.output_file.clone();
                }
                if incoming.started_at_ms.is_none() {
                    incoming.started_at_ms = existing.started_at_ms;
                }
                if incoming.monitor_description.is_none() {
                    incoming
                        .monitor_description
                        .clone_from(&existing.monitor_description);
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
        let prev = self.selected_row_id();
        if let Some(existing) = self
            .shells
            .iter_mut()
            .find(|s| s.process_id == terminal.process_id && s.item_id == terminal.item_id)
            && (existing.ended_at_ms.is_none() || terminal.ended_at_ms.is_some())
        {
            *existing = terminal;
            self.clamp_selection(prev.as_ref());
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

    fn running_row_ids(&self) -> Vec<TaskRowId> {
        let mut rows = Vec::new();
        for shell in &self.shells {
            if self.active_tab != TasksViewTab::Workflows
                && shell.is_backgrounded != Some(false)
                && shell.ended_at_ms.is_none()
            {
                rows.push((
                    Section::terminal(shell),
                    Reverse(shell.started_at_ms),
                    TaskRowId::Shell(shell.process_id.clone()),
                ));
            }
        }
        if self.active_tab != TasksViewTab::Shells {
            for task in self.workflows.iter().filter(|task| workflow_active(task)) {
                rows.push((
                    Section::Workflows,
                    Reverse(Some(task.started_at.saturating_mul(1000))),
                    TaskRowId::Workflow(task.id.clone()),
                ));
            }
        }
        if self.active_tab == TasksViewTab::All {
            for task in &self.mcp_tasks {
                if task.is_backgrounded && task.status == McpTaskStatus::Running {
                    rows.push((
                        Section::mcp(task),
                        Reverse(Some(task.started_at_ms)),
                        TaskRowId::Mcp(task.task_id.clone()),
                    ));
                }
            }
            for task in &self.agents {
                if task.is_backgrounded && task.status == SubagentTaskStatus::Running {
                    rows.push((
                        Section::Agents,
                        Reverse(Some(task.started_at_ms)),
                        TaskRowId::Agent(task.agent_id.clone()),
                    ));
                }
            }
        }
        rows.sort_by_key(|(section, time, _)| (*section, *time));
        rows.into_iter().map(|(_, _, id)| id).collect()
    }

    pub(super) fn visible_row_ids(&self) -> Vec<TaskRowId> {
        let mut ids = self.running_row_ids();
        let mut completed = Vec::new();
        let limit = if self.active_tab == TasksViewTab::Workflows {
            self.workflows.len()
        } else {
            MAX_RECENT_COMPLETED_PER_KIND
        };
        let mut append_recent = |mut tasks: Vec<(i64, TaskRowId)>| {
            tasks.sort_by_key(|(time, _)| Reverse(*time));
            completed.extend(tasks.into_iter().take(limit));
        };
        if self.active_tab != TasksViewTab::Workflows {
            append_recent(
                self.shells
                    .iter()
                    .filter(|t| t.is_backgrounded != Some(false))
                    .filter_map(|t| Some((t.ended_at_ms?, TaskRowId::Shell(t.process_id.clone()))))
                    .collect(),
            );
        }
        let completed_tasks = |t: &McpTask| {
            (
                t.ended_at_ms.unwrap_or(t.started_at_ms),
                TaskRowId::Mcp(t.task_id.clone()),
            )
        };
        let finished = self
            .mcp_tasks
            .iter()
            .filter(|t| t.is_backgrounded && t.status != McpTaskStatus::Running);
        if self.active_tab != TasksViewTab::Shells {
            append_recent(
                self.workflows
                    .iter()
                    .filter(|t| !workflow_active(t))
                    .map(|t| {
                        (
                            t.ended_at.unwrap_or(t.started_at).saturating_mul(1000),
                            TaskRowId::Workflow(t.id.clone()),
                        )
                    })
                    .collect(),
            );
        }
        if self.active_tab == TasksViewTab::All {
            append_recent(finished.map(completed_tasks).collect());
            append_recent(
                self.agents
                    .iter()
                    .filter(|t| t.is_backgrounded && t.status != SubagentTaskStatus::Running)
                    .map(|t| {
                        (
                            t.ended_at_ms.unwrap_or(t.started_at_ms),
                            TaskRowId::Agent(t.agent_id.clone()),
                        )
                    })
                    .collect(),
            );
        }
        completed.sort_by_key(|(time, _)| Reverse(*time));
        ids.extend(completed.into_iter().map(|(_, id)| id));
        ids
    }

    pub(super) fn running_agent_count(&self) -> usize {
        self.agents
            .iter()
            .filter(|t| t.is_backgrounded && t.status == SubagentTaskStatus::Running)
            .count()
    }

    fn selected_row_id(&self) -> Option<TaskRowId> {
        let idx = self.scroll.selected_idx?;
        self.visible_row_ids().get(idx).cloned()
    }

    fn clamp_selection(&mut self, preserve: Option<&TaskRowId>) {
        let rows = self.visible_row_ids();
        let len = rows.len();
        if let Some(target) = preserve {
            if let Some(pos) = rows.iter().position(|row| row == target) {
                self.scroll.selected_idx = Some(pos);
            } else {
                // A live update moved another task under the pointer. Don't stop it by accident.
                self.guard_replacement = true;
            }
        }
        self.scroll.clamp_selection(len);
        self.scroll.ensure_visible(len, self.page_size.get());
        // A list response can supply history after we opened the sole cached task.
        let reveal_history = self.skipped_list_on_mount
            && !matches!(self.screen, TasksViewScreen::Workflow(_))
            && !self.transcript_mode
            && len > 1
            && len > self.running_row_ids().len();
        if let Some(id) = self.detail_id()
            && (!rows.contains(&id) || reveal_history)
        {
            self.leave_detail();
        }
    }

    pub(crate) fn open_workflow(&mut self, id: String) {
        let target = TaskRowId::Workflow(id);
        self.skipped_list_on_mount = true;
        if self.detail_id().as_ref() != Some(&target) {
            self.open_detail_for(target);
        }
    }

    fn open_detail_for(&mut self, id: TaskRowId) {
        self.last_detail_max_scroll.set(0);
        self.final_read = self.running_row_ids().contains(&id);
        self.last_read = Instant::now();
        match id {
            TaskRowId::Workflow(id) => {
                self.screen = TasksViewScreen::Workflow(Box::new(workflow::Browser::new(id)));
                self.refresh_current_detail();
            }
            TaskRowId::Shell(process_id) => {
                self.screen = TasksViewScreen::Detail(TaskDetailScreen::Shell {
                    process_id: process_id.clone(),
                    loading: true,
                    output: String::new(),
                    pending_live_lines: Vec::new(),
                    total_bytes: 0,
                    truncated: false,
                    error: None,
                    scroll: usize::MAX,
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
        if matches!(self.screen, TasksViewScreen::List)
            && std::mem::take(&mut self.guard_replacement)
        {
            return;
        }
        let target = self.detail_id().or_else(|| self.selected_row_id());
        if let Some(target) = target
            && self.running_row_ids().contains(&target)
        {
            self.app_event_tx.send(match target {
                TaskRowId::Shell(process_id) => {
                    AppEvent::TerminateBackgroundTerminal { process_id }
                }
                TaskRowId::Agent(agent_id) => AppEvent::StopSubagent { agent_id },
                TaskRowId::Mcp(task_id) => AppEvent::StopMcpTask { task_id },
                TaskRowId::Workflow(id) => {
                    if !self
                        .workflows
                        .iter()
                        .any(|t| t.id == id && t.status == WorkflowStatus::Running)
                    {
                        return;
                    }
                    AppEvent::ControlWorkflow {
                        id,
                        action: WorkflowAction::Stop,
                    }
                }
            });
        }
    }

    fn detail_id(&self) -> Option<TaskRowId> {
        match &self.screen {
            TasksViewScreen::List => None,
            TasksViewScreen::Workflow(browser) => Some(TaskRowId::Workflow(browser.id.clone())),
            TasksViewScreen::Detail(TaskDetailScreen::Shell { process_id, .. }) => {
                Some(TaskRowId::Shell(process_id.clone()))
            }
            TasksViewScreen::Detail(TaskDetailScreen::Agent { agent_id, .. }) => {
                Some(TaskRowId::Agent(agent_id.clone()))
            }
            TasksViewScreen::Detail(TaskDetailScreen::Mcp { task_id, .. }) => {
                Some(TaskRowId::Mcp(task_id.clone()))
            }
        }
    }

    fn refresh_current_detail(&mut self) {
        match &mut self.screen {
            TasksViewScreen::Workflow(browser) => browser.refresh(&self.app_event_tx),
            TasksViewScreen::Detail(TaskDetailScreen::Shell {
                process_id,
                loading,
                ..
            }) => {
                if *loading {
                    return;
                }
                *loading = true;
                self.app_event_tx.send(AppEvent::ReadBackgroundTerminal {
                    process_id: process_id.clone(),
                });
            }
            TasksViewScreen::Detail(TaskDetailScreen::Agent {
                agent_id, loading, ..
            }) => {
                if *loading {
                    return;
                }
                *loading = true;
                self.app_event_tx.send(AppEvent::ReadSubagentDetail {
                    agent_id: agent_id.clone(),
                });
            }
            TasksViewScreen::Detail(TaskDetailScreen::Mcp {
                task_id, loading, ..
            }) => {
                if *loading {
                    return;
                }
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
        self.transcript_mode = false;
        self.parent_scroll = None;
        self.final_read = false;
        let rows = self.visible_row_ids();
        if self.skipped_list_on_mount
            && (rows.is_empty() || (rows.len() == 1 && self.detail_id().as_ref() == rows.first()))
        {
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
        self.navigate(key_event);
    }

    fn next_frame_delay(&self) -> Option<Duration> {
        (!self.running_row_ids().is_empty() || self.final_read)
            .then_some(Duration::from_secs(/*secs*/ 1))
    }

    fn pre_draw_tick(&mut self, now: Instant) -> bool {
        self.refresh_live_detail(now);
        false
    }
}

impl Renderable for TasksView {
    fn desired_height(&self, _width: u16) -> u16 {
        u16::MAX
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
