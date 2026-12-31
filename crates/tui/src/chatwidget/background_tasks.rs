//! A task read may have started before a live progress, handoff or completion event.
//! Prefer the newer run and never let an older read turn a terminal task back into a live one.
use codex_app_server_protocol::CommandExecutionSource;
use codex_app_server_protocol::McpTask;
use codex_app_server_protocol::McpTaskStatus;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::SubagentTask;
use codex_app_server_protocol::SubagentTaskStatus;
use codex_app_server_protocol::ThreadBackgroundTerminal;
use codex_app_server_protocol::ThreadItem;
use ratatui::style::Stylize;
use ratatui::text::Line;
use std::collections::HashSet;
use std::time::Duration;

use super::ChatWidget;
use super::UnifiedExecProcessSummary;
use crate::app_event::AppEvent;
use crate::bottom_pane::MAX_RECENT_COMPLETED_PER_KIND;
use crate::bottom_pane::MONITOR_SERVER;
use crate::bottom_pane::SelectionItem;
use crate::bottom_pane::SelectionViewParams;
use crate::bottom_pane::popup_consts::standard_popup_hint_line;
use crate::bottom_pane::workflow_active;
use crate::render::renderable::ColumnRenderable;
use codex_protocol::workflow::WorkflowStatus;

pub(crate) const BACKGROUND_EXIT_VIEW_ID: &str = "background_exit_confirmation";
const MAX_BACKGROUND_EXIT_ITEMS: usize = 5;

enum TaskNoticePersistence {
    PersistInTranscript,
    FooterOnly,
}

/// Only calls present when Ctrl+B was pressed are eligible for its acknowledgement.
pub(super) struct BackgroundRequest {
    pub(super) shells: Vec<String>,
    pub(super) agents: HashSet<String>,
    pub(super) mcp: HashSet<String>,
}

impl ChatWidget {
    pub(crate) fn update_agent_panel_hover(
        &mut self,
        position: Option<ratatui::layout::Position>,
    ) -> bool {
        self.bottom_pane.update_agent_panel_hover(position)
    }

    pub(crate) fn handle_agent_panel_click(&mut self, position: ratatui::layout::Position) {
        self.bottom_pane
            .handle_agent_panel_click(position, &self.subagent_tasks);
    }

    pub(super) fn background_request(&self) -> BackgroundRequest {
        BackgroundRequest {
            shells: self.foreground_unified_exec_calls.keys().cloned().collect(),
            agents: self.foreground_subagent_calls.clone(),
            mcp: self.foreground_mcp_calls.clone(),
        }
    }

    pub(super) fn active_background_terminals(
        &self,
    ) -> impl Iterator<Item = &ThreadBackgroundTerminal> {
        self.unified_exec_processes
            .iter()
            .map(|p| &p.terminal)
            .filter(|shell| {
                shell.is_backgrounded != Some(false)
                    && !self
                        .foreground_unified_exec_calls
                        .contains_key(&shell.item_id)
            })
    }

    pub(crate) fn cached_background_terminals(&self) -> Vec<ThreadBackgroundTerminal> {
        self.active_background_terminals()
            .chain(&self.recent_terminals)
            .cloned()
            .collect()
    }

    fn remember_terminal(&mut self, terminal: ThreadBackgroundTerminal) {
        self.recent_terminals
            .retain(|old| old.process_id != terminal.process_id);
        self.recent_terminals.push(terminal);
        self.recent_terminals
            .sort_by_key(|t| std::cmp::Reverse(t.ended_at_ms));
        self.recent_terminals
            .truncate(MAX_RECENT_COMPLETED_PER_KIND);
    }

    pub(super) fn reconcile_terminal(&mut self, shell: ThreadBackgroundTerminal) {
        if shell.is_backgrounded == Some(false) {
            if let Some(process) = self
                .unified_exec_processes
                .iter_mut()
                .find(|p| p.terminal.item_id == shell.item_id)
                && process.terminal.is_backgrounded.is_none()
            {
                process.terminal = shell;
            }
            return;
        }
        if shell.is_backgrounded.is_none()
            && self
                .foreground_unified_exec_calls
                .contains_key(&shell.item_id)
        {
            return;
        }
        if self
            .foreground_unified_exec_calls
            .remove(&shell.item_id)
            .is_some()
            && let Some(snapshot) = self.status_state.on_banner_tool_completed(&shell.item_id)
        {
            self.bottom_pane.update_banner_metrics(snapshot);
        }
        if shell.ended_at_ms.is_some() {
            if let Some(at) = self.pending_terminal_notices.remove(&shell.item_id)
                && at.elapsed() < Duration::from_secs(/*secs*/ 10)
            {
                self.show_terminal_notice(&shell);
            }
            self.unified_exec_processes
                .retain(|process| process.terminal.item_id != shell.item_id);
            self.remember_terminal(shell);
        } else if let Some(finished) = self
            .recent_terminals
            .iter_mut()
            .find(|t| t.item_id == shell.item_id)
        {
            // A late read can identify a monitor even after the live completion.
            if finished.monitor_description.is_none() {
                finished.monitor_description = shell.monitor_description;
            }
        } else if let Some(process) = self
            .unified_exec_processes
            .iter_mut()
            .find(|p| p.terminal.item_id == shell.item_id)
        {
            process.terminal = shell;
        } else {
            self.unified_exec_processes.push(UnifiedExecProcessSummary {
                terminal: shell,
                local: false,
                recent_chunks: Vec::new(),
            });
        }
    }

    pub(crate) fn update_tasks_view_shells(&mut self, shells: Vec<ThreadBackgroundTerminal>) {
        // Local starts may postdate this snapshot. Server-only processes disappear
        // with the next list, while a terminal completion wins over a late list.
        self.unified_exec_processes.retain(|process| process.local);
        // The server owns retention. A response already in flight may miss a
        // live completion, so give it the same grace period as the shortcut.
        let now = chrono::Utc::now().timestamp_millis();
        self.recent_terminals.retain(|terminal| {
            terminal
                .ended_at_ms
                .is_some_and(|end| now.saturating_sub(end) < 30_000)
                || shells
                    .iter()
                    .any(|shell| shell.item_id == terminal.item_id && shell.ended_at_ms.is_some())
        });
        for shell in shells {
            self.reconcile_terminal(shell);
        }
        self.sync_background_tasks_footer_state();
        if self.has_active_tasks_view() {
            let shells = self.cached_background_terminals();
            self.bottom_pane.update_tasks_view_shells(shells);
        }
        self.request_redraw();
    }

    pub(crate) fn set_viewed_agent_id(&mut self, agent_id: Option<String>) {
        self.bottom_pane.set_viewed_agent_id(agent_id);
    }

    pub(crate) fn apply_primary_subagent_panel_notification(
        &mut self,
        notification: &ServerNotification,
    ) {
        match notification {
            ServerNotification::SubagentTaskUpdated(update) => {
                let mut task = update.task.clone();
                self.reconcile_subagent(&mut task);
                self.subagent_tasks.insert(task.agent_id.clone(), task);
                self.bottom_pane.sync_agent_panel(&self.subagent_tasks);
                self.sync_background_tasks_footer_state();
            }
            ServerNotification::SubagentToolCallProgress(progress) => {
                if let Some(existing) = self.subagent_tasks.get_mut(&progress.agent_id)
                    && existing.tool_call_id == progress.item_id
                {
                    existing.tool_use_count = progress.tool_use_count;
                    if progress.total_tokens > 0 {
                        existing.total_tokens = progress.total_tokens;
                    }
                    if progress.last_activity.is_some() {
                        existing.last_activity = progress.last_activity.clone();
                    }
                    if !progress.recent_activities.is_empty() {
                        existing.recent_activities = progress.recent_activities.clone();
                    }
                    self.bottom_pane.sync_agent_panel(&self.subagent_tasks);
                }
            }
            _ => {}
        }
    }

    pub(super) fn reconcile_subagent(&self, incoming: &mut SubagentTask) {
        let Some(current) = self.subagent_tasks.get(&incoming.agent_id) else {
            return;
        };
        if current.started_at_ms > incoming.started_at_ms
            || (current.tool_call_id == incoming.tool_call_id
                && incoming.status == SubagentTaskStatus::Running
                && (current.status != SubagentTaskStatus::Running
                    || current.is_backgrounded && !incoming.is_backgrounded
                    || current.tool_use_count > incoming.tool_use_count
                    || current.total_tokens > incoming.total_tokens))
        {
            incoming.clone_from(current);
        }
    }

    pub(super) fn reconcile_mcp(&self, incoming: &mut McpTask) {
        let Some(current) = self.mcp_tasks.get(&incoming.task_id) else {
            return;
        };
        if incoming.status == McpTaskStatus::Running
            && (current.status != McpTaskStatus::Running
                || current.is_backgrounded && !incoming.is_backgrounded
                || current.progress > incoming.progress)
        {
            incoming.clone_from(current);
        }
    }

    /// Notify only once on a live transition. A list refresh or session replay is silent.
    pub(super) fn notify_background_completion(&mut self, event: &ServerNotification) {
        let (label, result, detail, persistence) = match event {
            ServerNotification::ItemCompleted(update) => {
                let ThreadItem::CommandExecution {
                    id,
                    source: CommandExecutionSource::UnifiedExecStartup,
                    exit_code,
                    ..
                } = &update.item
                else {
                    return;
                };
                let Some(mut terminal) = self
                    .active_background_terminals()
                    .find(|t| t.item_id == *id)
                    .cloned()
                else {
                    // A short monitor may finish before its initial command returns.
                    // Only an archived background row confirms that it merits a notice.
                    if self.foreground_unified_exec_calls.contains_key(id) {
                        self.pending_terminal_notices
                            .retain(|_, at| at.elapsed() < Duration::from_secs(/*secs*/ 10));
                        if self.pending_terminal_notices.len() < 64 {
                            self.pending_terminal_notices
                                .insert(id.clone(), super::Instant::now());
                            self.app_event_tx
                                .send(crate::app_event::AppEvent::RefreshBackgroundTerminals);
                        }
                    }
                    return;
                };
                terminal.ended_at_ms = Some(if update.completed_at_ms > 0 {
                    update.completed_at_ms
                } else {
                    chrono::Utc::now().timestamp_millis()
                });
                terminal.exit_code = *exit_code;
                self.show_terminal_notice(&terminal);
                self.remember_terminal(terminal);
                return;
            }
            ServerNotification::SubagentTaskUpdated(update) => {
                let task = &update.task;
                if !task.is_backgrounded
                    || !self.subagent_tasks.get(&task.agent_id).is_some_and(|old| {
                        old.tool_call_id == task.tool_call_id
                            && old.status == SubagentTaskStatus::Running
                    })
                {
                    return;
                }
                let result = match task.status {
                    SubagentTaskStatus::Running => return,
                    SubagentTaskStatus::Completed => "✓ Agent completed".green(),
                    SubagentTaskStatus::Failed => "✗ Agent failed".red(),
                    SubagentTaskStatus::Killed => "■ Agent stopped".dim(),
                };
                let mut parts = Vec::new();
                if task.tool_use_count > 0 {
                    let noun = if task.tool_use_count == 1 {
                        "use"
                    } else {
                        "uses"
                    };
                    parts.push(format!("{} tool {noun}", task.tool_use_count));
                }
                if task.total_tokens > 0 {
                    parts.push(format!(
                        "{} tokens",
                        crate::status::format_tokens_compact(task.total_tokens)
                    ));
                }
                if let Some(duration) =
                    format_background_duration(Some(task.started_at_ms), task.ended_at_ms)
                {
                    parts.push(duration);
                }
                let detail = (!parts.is_empty()).then(|| parts.join(" · "));
                (
                    task.description.clone(),
                    result,
                    detail,
                    TaskNoticePersistence::PersistInTranscript,
                )
            }
            ServerNotification::WorkflowUpdated(update) => {
                let task = &update.task;
                if !self.workflows.get(&task.id).is_some_and(workflow_active) {
                    return;
                }
                let result = match task.status {
                    WorkflowStatus::Running | WorkflowStatus::Paused => return,
                    WorkflowStatus::Completed => "✓ Workflow completed".green(),
                    WorkflowStatus::Failed => "✗ Workflow failed".red(),
                    WorkflowStatus::Stopped => "■ Workflow stopped".dim(),
                };
                (
                    task.name.clone(),
                    result,
                    None,
                    TaskNoticePersistence::FooterOnly,
                )
            }
            ServerNotification::McpTaskUpdated(update) => {
                let task = &update.task;
                if !task.is_backgrounded
                    || !self
                        .mcp_tasks
                        .get(&task.task_id)
                        .is_some_and(|old| old.status == McpTaskStatus::Running)
                {
                    return;
                }
                let (kind, label) = if task.server == MONITOR_SERVER {
                    ("Monitor", task.tool.clone())
                } else {
                    ("MCP task", format!("{}/{}", task.server, task.tool))
                };
                let result = match task.status {
                    McpTaskStatus::Running => return,
                    McpTaskStatus::Completed => format!("✓ {kind} completed").green(),
                    McpTaskStatus::Failed => format!("✗ {kind} failed").red(),
                    McpTaskStatus::Killed => format!("■ {kind} stopped").dim(),
                };
                (label, result, None, TaskNoticePersistence::FooterOnly)
            }
            _ => return,
        };
        self.show_task_notice(&label, result, detail.as_deref(), persistence);
    }

    fn show_terminal_notice(&mut self, terminal: &ThreadBackgroundTerminal) {
        let (kind, label) = match &terminal.monitor_description {
            Some(description) => ("Monitor", description),
            None => ("Shell", &terminal.command),
        };
        let result = match terminal.exit_code {
            Some(0) => format!("✓ {kind} completed").green(),
            Some(code) => format!("✗ {kind} failed (exit {code})").red(),
            None => format!("■ {kind} stopped").dim(),
        };
        self.show_task_notice(
            label,
            result,
            /*detail*/ None,
            TaskNoticePersistence::FooterOnly,
        );
    }

    fn show_task_notice(
        &mut self,
        label: &str,
        result: ratatui::text::Span<'static>,
        detail: Option<&str>,
        persistence: TaskNoticePersistence,
    ) {
        let mut line = Line::from(result);
        if !label.trim().is_empty() {
            line.push_span(format!(" · {}", crate::text_formatting::collapse_inline(label)).dim());
        }
        if matches!(persistence, TaskNoticePersistence::PersistInTranscript) {
            let mut history_line = line.clone();
            if let Some(detail) = detail.filter(|d| !d.trim().is_empty()) {
                history_line.push_span(format!(" · {detail}").dim());
            }
            self.add_to_history(crate::history_cell::PlainHistoryCell::new(vec![
                history_line,
            ]));
        }
        if !self.bottom_pane.has_active_view() {
            self.bottom_pane
                .show_footer_flash(line, Duration::from_secs(/*secs*/ 3));
        }
    }

    pub(crate) fn has_running_background_work(&self) -> bool {
        self.subagent_tasks
            .values()
            .any(|task| task.status == SubagentTaskStatus::Running)
            || self.active_background_terminals().next().is_some()
            || self.workflows.values().any(workflow_active)
            || self
                .mcp_tasks
                .values()
                .any(|task| task.is_backgrounded && task.status == McpTaskStatus::Running)
    }

    pub(crate) fn has_background_exit_confirmation_open(&self) -> bool {
        self.bottom_pane
            .selected_index_for_active_view(BACKGROUND_EXIT_VIEW_ID)
            .is_some()
    }

    pub(crate) fn running_background_subagent_ids(&self) -> Vec<String> {
        let mut tasks: Vec<&SubagentTask> = self
            .subagent_tasks
            .values()
            .filter(|task| task.status == SubagentTaskStatus::Running)
            .collect();
        tasks.sort_by_key(|task| (task.started_at_ms, task.agent_id.as_str()));
        tasks
            .into_iter()
            .map(|task| task.agent_id.clone())
            .collect()
    }

    pub(crate) fn show_background_exit_confirmation(&mut self, allow_detach: bool) {
        let mut running_items = Vec::new();

        let mut agents: Vec<&SubagentTask> = self
            .subagent_tasks
            .values()
            .filter(|task| task.status == SubagentTaskStatus::Running)
            .collect();
        agents.sort_by_key(|task| (task.started_at_ms, task.agent_id.as_str()));
        for task in agents {
            let summary = crate::text_formatting::collapse_inline(&task.description);
            let label = if summary.is_empty() {
                format!("Agent: {}", task.agent_id)
            } else {
                format!("Agent: {summary}")
            };
            running_items.push(label);
        }

        for terminal in self.active_background_terminals() {
            let label = match &terminal.monitor_description {
                Some(description) => {
                    format!(
                        "Monitor: {}",
                        crate::text_formatting::collapse_inline(description)
                    )
                }
                None => format!(
                    "Shell: {}",
                    crate::text_formatting::collapse_inline(&terminal.command)
                ),
            };
            running_items.push(label);
        }

        let mut workflows: Vec<_> = self
            .workflows
            .values()
            .filter(|t| workflow_active(t))
            .collect();
        workflows.sort_by_key(|t| (t.started_at, t.id.as_str()));
        for task in workflows {
            running_items.push(format!(
                "Workflow: {}",
                crate::text_formatting::collapse_inline(&task.name)
            ));
        }
        let mut mcp_tasks: Vec<&McpTask> = self
            .mcp_tasks
            .values()
            .filter(|task| task.is_backgrounded && task.status == McpTaskStatus::Running)
            .collect();
        mcp_tasks.sort_by_key(|task| (task.started_at_ms, task.task_id.as_str()));
        for task in mcp_tasks {
            let label = if task.server == MONITOR_SERVER {
                format!(
                    "Monitor: {}",
                    crate::text_formatting::collapse_inline(&task.tool)
                )
            } else {
                format!(
                    "MCP: {}/{}",
                    task.server,
                    crate::text_formatting::collapse_inline(&task.tool)
                )
            };
            running_items.push(label);
        }

        let mut header = ColumnRenderable::new();
        header.push(Line::from("Background work is running".bold()));
        header.push(Line::from("The following will stop when you exit:".dim()));
        for label in running_items.iter().take(MAX_BACKGROUND_EXIT_ITEMS) {
            header.push(Line::from(vec!["  • ".dim(), label.clone().into()]));
        }
        if running_items.len() > MAX_BACKGROUND_EXIT_ITEMS {
            let remaining = running_items.len() - MAX_BACKGROUND_EXIT_ITEMS;
            header.push(Line::from(format!("  • … and {remaining} more").dim()));
        }

        let mut items = vec![SelectionItem {
            name: "Exit and stop tasks".to_string(),
            actions: vec![Box::new(|tx| {
                tx.send(AppEvent::ConfirmBackgroundExit { detach: false });
            })],
            dismiss_on_select: true,
            ..Default::default()
        }];
        if allow_detach {
            items.push(SelectionItem {
                name: "Move to background and exit".to_string(),
                actions: vec![Box::new(|tx| {
                    tx.send(AppEvent::ConfirmBackgroundExit { detach: true });
                })],
                dismiss_on_select: true,
                ..Default::default()
            });
        }
        items.push(SelectionItem {
            name: "Stay".to_string(),
            dismiss_on_select: true,
            ..Default::default()
        });

        self.bottom_pane.show_selection_view(SelectionViewParams {
            view_id: Some(BACKGROUND_EXIT_VIEW_ID),
            header: Box::new(header),
            footer_hint: Some(standard_popup_hint_line()),
            items,
            ..Default::default()
        });
    }
}

fn format_background_duration(
    started_at_ms: Option<i64>,
    ended_at_ms: Option<i64>,
) -> Option<String> {
    let elapsed_ms = ended_at_ms?.checked_sub(started_at_ms?)?;
    if elapsed_ms < 1_000 {
        return None;
    }
    let total_secs = elapsed_ms / 1_000;
    if total_secs < 60 {
        return Some(format!("{total_secs}s"));
    }
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    if secs == 0 {
        Some(format!("{mins}m"))
    } else {
        Some(format!("{mins}m {secs}s"))
    }
}
