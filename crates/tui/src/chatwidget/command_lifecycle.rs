//! Command execution lifecycle handlers for `ChatWidget`.
//!
//! This module owns command start/output/completion rendering, including active
//! exec-cell grouping and foreground/background terminal state.

use super::*;

// Avoid flashing a shortcut for short commands. The key remains available immediately.
const BACKGROUND_HINT_DELAY: Duration = Duration::from_secs(2);

impl ChatWidget {
    pub(super) fn on_command_execution_started(&mut self, item: ThreadItem) {
        let ThreadItem::CommandExecution {
            id,
            command,
            process_id,
            source,
            ..
        } = &item
        else {
            return;
        };
        if *source == ExecCommandSource::UnifiedExecInteraction {
            return;
        }
        self.flush_answer_stream_with_separator();
        if *source == ExecCommandSource::Agent && self.bottom_pane.is_task_running() {
            self.restore_status_indicator_after_modal();
        }
        if *source == ExecCommandSource::UnifiedExecStartup {
            if !self.bottom_pane.is_task_running() {
                return;
            }
            self.foreground_unified_exec_calls
                .entry(id.clone())
                .or_insert_with(|| Instant::now() + BACKGROUND_HINT_DELAY);
            self.track_unified_exec_process_begin(id, process_id.as_deref(), command);
            self.bottom_pane.ensure_status_indicator();
        }
        self.defer_or_handle(
            item,
            InterruptManager::push_item_started,
            Self::handle_command_execution_started_now,
        );
    }

    pub(super) fn on_exec_command_output_delta(&mut self, call_id: &str, delta: &str) {
        self.track_unified_exec_output_chunk(call_id, delta.as_bytes());
        if let Some(shared) = self.transcript.running_tool_cells.get(call_id) {
            if let Some(exec) = shared.lock().as_any_mut().downcast_mut::<ExecCell>() {
                exec.append_output(call_id, delta);
            }
            self.request_redraw();
            return;
        }
        let Some(cell) = self
            .transcript
            .active_cell
            .as_mut()
            .and_then(|c| c.as_any_mut().downcast_mut::<ExecCell>())
        else {
            return;
        };

        if cell.append_output(call_id, delta) {
            self.bump_active_cell_revision();
            self.request_redraw();
        }
    }

    pub(super) fn on_command_execution_completed(&mut self, item: ThreadItem) {
        let ThreadItem::CommandExecution {
            id,
            process_id,
            source,
            ..
        } = &item
        else {
            return;
        };
        if *source == ExecCommandSource::UnifiedExecInteraction {
            self.suppressed_exec_calls.remove(id);
            return;
        }
        if *source == ExecCommandSource::UnifiedExecStartup {
            let render_after_interrupt = self.interrupted_unified_exec_calls.remove(id);
            let was_tracked_unified_exec =
                self.is_tracked_unified_exec_process(id, process_id.as_deref());
            self.track_unified_exec_process_end(id, process_id.as_deref());
            if !self.bottom_pane.is_task_running()
                && !render_after_interrupt
                && !was_tracked_unified_exec
                && !self.transcript.running_tool_cells.contains_key(id)
                && !self
                    .transcript
                    .active_cell
                    .as_ref()
                    .and_then(|cell| cell.as_any().downcast_ref::<ExecCell>())
                    .is_some_and(|cell| cell.iter_calls().any(|call| &call.call_id == id))
            {
                return;
            }
        }
        self.defer_or_handle(
            item,
            InterruptManager::push_item_completed,
            Self::handle_command_execution_completed_now,
        );
    }

    pub(super) fn is_tracked_unified_exec_process(
        &self,
        call_id: &str,
        process_id: Option<&str>,
    ) -> bool {
        let key = process_id.unwrap_or(call_id);
        self.unified_exec_processes.iter().any(|process| {
            process.terminal.process_id == key || process.terminal.item_id == call_id
        })
    }

    pub(super) fn track_unified_exec_process_begin(
        &mut self,
        call_id: &str,
        process_id: Option<&str>,
        command: &str,
    ) {
        let key = process_id.unwrap_or(call_id).to_string();
        let command = split_command_string(command);
        self.recent_terminals
            .retain(|shell| shell.process_id != key);
        self.unified_exec_processes
            .retain(|process| process.terminal.process_id != key);
        self.unified_exec_processes.push(UnifiedExecProcessSummary {
            terminal: codex_app_server_protocol::ThreadBackgroundTerminal {
                item_id: call_id.to_string(),
                process_id: key,
                command: strip_bash_lc_and_escape(&command),
                cwd: self.config.cwd.clone().into(),
                output_file: None,
                started_at_ms: None,
                ended_at_ms: None,
                exit_code: None,
                monitor_description: None,
                is_backgrounded: None,
                os_pid: None,
                cpu_percent: None,
                rss_kb: None,
            },
            local: true,
            recent_chunks: Vec::new(),
        });
        self.sync_background_tasks_footer_state();
        if self.has_active_tasks_view() {
            let shells = self.cached_background_terminals();
            self.bottom_pane.update_tasks_view_shells(shells);
            self.app_event_tx.send(AppEvent::RefreshBackgroundTasks);
        }
    }

    pub(super) fn track_unified_exec_process_end(
        &mut self,
        call_id: &str,
        process_id: Option<&str>,
    ) {
        let key = process_id.unwrap_or(call_id);
        self.unified_exec_processes.retain(|process| {
            process.terminal.process_id != key && process.terminal.item_id != call_id
        });
        self.foreground_unified_exec_calls.remove(call_id);
        self.sync_background_tasks_footer_state();
        if self.has_active_tasks_view() {
            let shells = self.cached_background_terminals();
            self.bottom_pane.update_tasks_view_shells(shells);
            self.app_event_tx.send(AppEvent::RefreshBackgroundTasks);
        }
    }

    fn refresh_background_handoff(&mut self, had_shells: bool) {
        for process in &mut self.unified_exec_processes {
            if process.local
                && !self
                    .foreground_unified_exec_calls
                    .contains_key(&process.terminal.item_id)
            {
                process.terminal.is_backgrounded = Some(true);
            }
        }
        self.sync_background_tasks_footer_state();
        if self.has_active_tasks_view() {
            let shells = self.cached_background_terminals();
            self.bottom_pane.update_tasks_view_shells(shells);
            self.app_event_tx.send(AppEvent::RefreshBackgroundTasks);
        } else if had_shells {
            self.app_event_tx.send(AppEvent::RefreshBackgroundTerminals);
        }
    }

    pub(super) fn can_background_foreground_command(&self) -> bool {
        self.bottom_pane.is_task_running()
            && (!self.foreground_unified_exec_calls.is_empty()
                || !self.foreground_subagent_calls.is_empty()
                || !self.foreground_mcp_calls.is_empty())
            && !crate::bottom_pane::is_background_tasks_disabled()
    }

    pub(super) fn clear_foreground_unified_exec_calls(&mut self) {
        if self.foreground_unified_exec_calls.is_empty()
            && self.foreground_subagent_calls.is_empty()
            && self.foreground_mcp_calls.is_empty()
        {
            return;
        }
        // A returned shell call may keep its process alive. It no longer
        // suppresses stall detection for the model's next request.
        let had_shells = !self.foreground_unified_exec_calls.is_empty();
        for (id, _) in self.foreground_unified_exec_calls.drain() {
            if let Some(snapshot) = self.status_state.on_banner_tool_completed(&id) {
                self.bottom_pane.update_banner_metrics(snapshot);
            }
        }
        self.foreground_subagent_calls.clear();
        self.foreground_mcp_calls.clear();
        self.refresh_background_handoff(had_shells);
    }

    pub(super) fn sync_background_tasks_footer_state(&mut self) {
        self.bottom_pane.sync_panel_workflows(&self.workflows);
        self.bottom_pane.sync_agent_panel(&self.subagent_tasks);
        let mut background_terminal_count = 0;
        let mut background_monitor_count = 0;
        let mut background_agent_count = 0;
        let mut background_mcp_count = 0;
        let mut background_workflow_count = 0;
        let mut latest_task_end_ms = self
            .recent_terminals
            .first()
            .and_then(|task| task.ended_at_ms);
        for shell in self.active_background_terminals() {
            if shell.monitor_description.is_some() {
                background_monitor_count += 1;
            } else {
                background_terminal_count += 1;
            }
        }
        for task in self
            .subagent_tasks
            .values()
            .filter(|task| task.is_backgrounded)
        {
            if task.status == codex_app_server_protocol::SubagentTaskStatus::Running {
                background_agent_count += 1;
            } else {
                latest_task_end_ms = latest_task_end_ms.max(task.ended_at_ms);
            }
        }
        for task in self.mcp_tasks.values().filter(|task| task.is_backgrounded) {
            if task.status != codex_app_server_protocol::McpTaskStatus::Running {
                latest_task_end_ms = latest_task_end_ms.max(task.ended_at_ms);
            } else if task.server == crate::bottom_pane::MONITOR_SERVER {
                background_monitor_count += 1;
            } else {
                background_mcp_count += 1;
            }
        }
        for task in self.workflows.values() {
            if crate::bottom_pane::workflow_active(task) {
                background_workflow_count += 1;
            } else {
                latest_task_end_ms =
                    latest_task_end_ms.max(task.ended_at.map(|end| end.saturating_mul(1000)));
            }
        }
        let background_hint_at = if !self.can_background_foreground_command() {
            None
        } else if !self.foreground_subagent_calls.is_empty()
            || !self.foreground_mcp_calls.is_empty()
        {
            Some(Instant::now())
        } else {
            self.foreground_unified_exec_calls.values().copied().min()
        };
        self.bottom_pane.set_background_tasks_footer_state(
            crate::bottom_pane::BackgroundTasksFooterState {
                background_terminal_count,
                background_agent_count,
                background_mcp_count,
                background_workflow_count,
                background_monitor_count,
                latest_task_end_ms,
                background_hint_at,
                ..Default::default()
            },
        );
    }

    pub(crate) fn on_foreground_commands_backgrounded(&mut self, backgrounded: u32) {
        let captured = self.pending_background_request.take();
        if backgrounded == 0 {
            return;
        }
        let captured = captured.unwrap_or_else(|| self.background_request());
        let had_shells = !captured.shells.is_empty();
        let had_agents = !captured.agents.is_empty();
        let had_mcp = !captured.mcp.is_empty();
        // A partial reply carries only a count. In that case the per-task events and
        // return to the model identify which calls actually left the foreground.
        if backgrounded as usize
            >= captured.shells.len() + captured.agents.len() + captured.mcp.len()
        {
            for id in captured.shells {
                if self.foreground_unified_exec_calls.remove(&id).is_some()
                    && let Some(snapshot) = self.status_state.on_banner_tool_completed(&id)
                {
                    self.bottom_pane.update_banner_metrics(snapshot);
                }
            }
            self.foreground_subagent_calls
                .retain(|id| !captured.agents.contains(id));
            self.foreground_mcp_calls
                .retain(|id| !captured.mcp.contains(id));
        }
        self.refresh_background_handoff(had_shells);
        let kinds = usize::from(had_shells) + usize::from(had_agents) + usize::from(had_mcp);
        let label = if kinds > 1 {
            format!("Moved {backgrounded} tasks to background (/tasks or ↓ to manage)")
        } else if had_agents {
            if backgrounded == 1 {
                "Moved agent to background (/tasks or ↓ to manage)".to_string()
            } else {
                format!("Moved {backgrounded} agents to background (/tasks or ↓ to manage)")
            }
        } else if had_mcp {
            if backgrounded == 1 {
                "Moved MCP task to background (/tasks or ↓ to manage)".to_string()
            } else {
                format!("Moved {backgrounded} MCP tasks to background (/tasks or ↓ to manage)")
            }
        } else if backgrounded == 1 {
            "Moved command to background (/tasks or ↓ to manage)".to_string()
        } else {
            format!("Moved {backgrounded} commands to background (/tasks or ↓ to manage)")
        };
        self.bottom_pane
            .show_footer_flash(Line::from(label).cyan(), Duration::from_secs(3));
    }

    /// Record recent stdout/stderr lines for `/ps` output.
    pub(super) fn track_unified_exec_output_chunk(&mut self, call_id: &str, chunk: &[u8]) {
        let Some(process) = self
            .unified_exec_processes
            .iter_mut()
            .find(|process| process.terminal.item_id == call_id)
        else {
            return;
        };

        let text = String::from_utf8_lossy(chunk);
        let new_lines: Vec<String> = text
            .lines()
            .map(str::trim_end)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();
        let process_key = process.terminal.process_id.clone();
        process.recent_chunks.extend(new_lines.iter().cloned());

        const MAX_RECENT_CHUNKS: usize = 3;
        if process.recent_chunks.len() > MAX_RECENT_CHUNKS {
            let drop_count = process.recent_chunks.len() - MAX_RECENT_CHUNKS;
            process.recent_chunks.drain(0..drop_count);
        }
        if !new_lines.is_empty() && self.has_active_tasks_view() {
            self.bottom_pane
                .append_tasks_view_shell_output(&process_key, &new_lines);
        }
    }

    pub(crate) fn handle_command_execution_started_now(&mut self, item: ThreadItem) {
        let ThreadItem::CommandExecution {
            id,
            command,
            source,
            command_actions,
            ..
        } = item
        else {
            return;
        };
        let (command, parsed_cmd) =
            command_execution_command_and_parsed(&command, &command_actions);
        // Ensure the status indicator is visible while the command runs.
        self.bottom_pane.ensure_status_indicator();
        let parsed_cmd = self.annotate_skill_reads_in_parsed_cmd(parsed_cmd);
        self.running_commands.insert(
            id.clone(),
            RunningCommand {
                command: command.clone(),
                parsed_cmd: parsed_cmd.clone(),
                source,
            },
        );
        if let Some(cell) = self
            .transcript
            .active_cell
            .as_mut()
            .and_then(|c| c.as_any_mut().downcast_mut::<ExecCell>())
            && cell.add_call(id.clone(), command.clone(), parsed_cmd.clone(), source)
        {
            self.bump_active_cell_revision();
        } else {
            self.flush_active_cell();

            self.transcript.active_cell = Some(Box::new(new_active_exec_command(
                id,
                command,
                parsed_cmd,
                source,
                self.local_settings.tui.animations,
            )));
            self.bump_active_cell_revision();
        }

        self.request_redraw();
    }

    /// Finalizes an exec call while preserving the active exec cell grouping contract.
    ///
    /// Exec begin/end events usually pair through `running_commands`, but unified exec can emit an
    /// end event for a call that was never materialized as the current active `ExecCell` (for
    /// example, when another exploring group is still active). In that case we render the end as a
    /// standalone history entry instead of replacing or flushing the unrelated active exploring
    /// cell. If this method treated every unknown end as "complete the active cell", the UI could
    /// merge unrelated commands and hide still-running exploring work.
    pub(crate) fn handle_command_execution_completed_now(&mut self, item: ThreadItem) {
        enum ExecEndTarget {
            // Normal case: the active exec cell already tracks this call id.
            ActiveTracked,
            // We have an active exec group, but it does not contain this call id. Render the end
            // as a standalone finalized history cell so the active group remains intact.
            OrphanHistoryWhileActiveExec,
            // No active exec cell can safely own this end; build a new cell from the end payload.
            NewCell,
        }

        let ThreadItem::CommandExecution {
            id,
            command,
            process_id: _,
            source,
            status,
            command_actions,
            aggregated_output,
            exit_code,
            duration_ms,
            ..
        } = item
        else {
            return;
        };
        let event_command = split_command_string(&command);
        let event_parsed = command_actions
            .into_iter()
            .map(codex_app_server_protocol::CommandAction::into_core)
            .collect();
        let duration = Duration::from_millis(duration_ms.unwrap_or_default().max(0) as u64);
        let exit_code = if status == codex_app_server_protocol::CommandExecutionStatus::Completed {
            exit_code.unwrap_or_default()
        } else {
            exit_code.filter(|code| *code != 0).unwrap_or(1)
        };
        let aggregated_output = aggregated_output.unwrap_or_default();

        let running = self.running_commands.remove(&id);
        if self.suppressed_exec_calls.remove(&id) {
            return;
        }
        let (command, parsed, source) = match running {
            Some(rc) => (rc.command, rc.parsed_cmd, rc.source),
            None => (event_command, event_parsed, source),
        };
        let parsed = self.annotate_skill_reads_in_parsed_cmd(parsed);
        let is_user_shell = source == ExecCommandSource::UserShell;
        let end_target = match self.transcript.active_cell.as_ref() {
            Some(cell) => match cell.as_any().downcast_ref::<ExecCell>() {
                Some(exec_cell) if exec_cell.iter_calls().any(|call| call.call_id == id) => {
                    ExecEndTarget::ActiveTracked
                }
                Some(exec_cell) if exec_cell.is_active() => {
                    ExecEndTarget::OrphanHistoryWhileActiveExec
                }
                None if cell.as_any().is::<McpToolCallCell>() => {
                    ExecEndTarget::OrphanHistoryWhileActiveExec
                }
                Some(_) | None => ExecEndTarget::NewCell,
            },
            None => ExecEndTarget::NewCell,
        };

        let output = CommandOutput::new(exit_code, aggregated_output);

        if let Some(shared) = self.transcript.running_tool_cells.remove(&id) {
            if let Some(exec) = shared.lock().as_any_mut().downcast_mut::<ExecCell>() {
                exec.complete_call(&id, output, duration);
            }
            self.transcript.had_work_activity = true;
            self.request_redraw();
            if is_user_shell {
                self.maybe_send_next_queued_input();
            }
            return;
        }

        match end_target {
            ExecEndTarget::ActiveTracked => {
                if let Some(cell) = self
                    .transcript
                    .active_cell
                    .as_mut()
                    .and_then(|c| c.as_any_mut().downcast_mut::<ExecCell>())
                {
                    let completed = cell.complete_call(&id, output, duration);
                    debug_assert!(completed, "active exec cell should contain {id}");
                    if cell.should_flush() {
                        self.flush_active_cell();
                    } else {
                        self.bump_active_cell_revision();
                        self.request_redraw();
                    }
                }
            }
            ExecEndTarget::OrphanHistoryWhileActiveExec => {
                let mut orphan = new_active_exec_command(
                    id.clone(),
                    command,
                    parsed,
                    source,
                    self.local_settings.tui.animations,
                );
                let completed = orphan.complete_call(&id, output, duration);
                debug_assert!(completed, "new orphan exec cell should contain {id}");
                self.transcript.needs_final_message_separator = true;
                self.app_event_tx
                    .send(AppEvent::InsertHistoryCell(Box::new(orphan)));
                self.request_redraw();
            }
            ExecEndTarget::NewCell => {
                self.flush_active_cell();
                let mut cell = new_active_exec_command(
                    id.clone(),
                    command,
                    parsed,
                    source,
                    self.local_settings.tui.animations,
                );
                let completed = cell.complete_call(&id, output, duration);
                debug_assert!(completed, "new exec cell should contain {id}");
                if cell.should_flush() || !self.bottom_pane.is_task_running() {
                    self.add_to_history(cell);
                } else {
                    self.transcript.active_cell = Some(Box::new(cell));
                    self.bump_active_cell_revision();
                    self.request_redraw();
                }
            }
        }
        // Mark that actual work was done during the active turn (avoid mutating
        // turn metrics when a background command finishes while idle).
        if self.bottom_pane.is_task_running() {
            self.transcript.had_work_activity = true;
        }
        if is_user_shell {
            self.maybe_send_next_queued_input();
        }
    }
}
