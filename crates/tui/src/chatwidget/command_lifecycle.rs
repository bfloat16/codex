//! Command execution lifecycle handlers for `ChatWidget`.
//!
//! This module owns command start/output/completion rendering, including active
//! exec-cell grouping and unified exec wait state.

use super::*;

impl ChatWidget {
    pub(super) fn flush_unified_exec_wait_streak(&mut self) {
        let Some(wait) = self.unified_exec_wait_streak.take() else {
            return;
        };
        self.status_state.terminal_title_status_kind = wait.previous_terminal_title_status_kind;
        self.set_status(
            wait.previous_status.header,
            wait.previous_status.details,
            StatusDetailsCapitalization::Preserve,
            wait.previous_status.details_max_lines,
        );
    }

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
        self.flush_answer_stream_with_separator();
        if *source == ExecCommandSource::Agent && self.bottom_pane.is_task_running() {
            self.restore_status_indicator_after_modal();
        }
        if is_unified_exec_source(*source) {
            if !self.bottom_pane.is_task_running() {
                return;
            }
            if *source == ExecCommandSource::UnifiedExecStartup {
                self.foreground_unified_exec_calls.insert(id.clone());
                self.track_unified_exec_process_begin(id, process_id.as_deref(), command);
            }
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

    pub(super) fn on_terminal_interaction(&mut self, process_id: String, stdin: String) {
        if !self.bottom_pane.is_task_running() {
            return;
        }
        let process_is_running = self
            .unified_exec_processes
            .iter()
            .any(|process| process.key == process_id);
        if stdin.is_empty() && !process_is_running {
            return;
        }

        self.flush_answer_stream_with_separator();
        if stdin.is_empty() {
            match &self.unified_exec_wait_streak {
                Some(wait) if wait.process_id == process_id => {}
                Some(_) => {
                    self.flush_unified_exec_wait_streak();
                    self.unified_exec_wait_streak = Some(UnifiedExecWaitStreak::new(
                        process_id,
                        self.status_state.current_status.clone(),
                        self.status_state.terminal_title_status_kind,
                    ));
                }
                None => {
                    self.unified_exec_wait_streak = Some(UnifiedExecWaitStreak::new(
                        process_id,
                        self.status_state.current_status.clone(),
                        self.status_state.terminal_title_status_kind,
                    ));
                }
            }
            // Empty stdin means we are polling for terminal output.
            // Surface this in the status indicator (single "waiting" surface) instead of
            // the transcript. Keep the header short so the elapsed time remains visible.
            self.bottom_pane.ensure_status_indicator();
            self.bottom_pane
                .reset_waiting_animation(Duration::from_secs(/*secs*/ 120));
            self.status_state.terminal_title_status_kind =
                TerminalTitleStatusKind::WaitingForTerminal;
            self.set_status(
                "Waiting for terminal".to_string(),
                /*details*/ None,
                StatusDetailsCapitalization::Preserve,
                /*details_max_lines*/ 1,
            );
            self.request_redraw();
        } else {
            if self
                .unified_exec_wait_streak
                .as_ref()
                .is_some_and(|wait| wait.process_id == process_id)
            {
                self.flush_unified_exec_wait_streak();
            }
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
        if is_unified_exec_source(*source) {
            let render_after_interrupt = self.interrupted_unified_exec_calls.remove(id);
            let was_tracked_unified_exec =
                self.is_tracked_unified_exec_process(id, process_id.as_deref());
            if let Some(process_id) = process_id.as_deref()
                && self
                    .unified_exec_wait_streak
                    .as_ref()
                    .is_some_and(|wait| wait.process_id == process_id)
            {
                self.flush_unified_exec_wait_streak();
            }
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
        self.unified_exec_processes
            .iter()
            .any(|process| process.key == key || process.call_id == call_id)
    }

    pub(super) fn track_unified_exec_process_begin(
        &mut self,
        call_id: &str,
        process_id: Option<&str>,
        command: &str,
    ) {
        let key = process_id.unwrap_or(call_id).to_string();
        let command = split_command_string(command);
        let command_display = strip_bash_lc_and_escape(&command);
        if let Some(existing) = self
            .unified_exec_processes
            .iter_mut()
            .find(|process| process.key == key)
        {
            existing.call_id = call_id.to_string();
            existing.command_display = command_display;
            existing.recent_chunks.clear();
        } else {
            self.unified_exec_processes.push(UnifiedExecProcessSummary {
                key,
                call_id: call_id.to_string(),
                command_display,
                recent_chunks: Vec::new(),
            });
        }
        self.sync_background_tasks_footer_state();
    }

    pub(super) fn track_unified_exec_process_end(
        &mut self,
        call_id: &str,
        process_id: Option<&str>,
    ) {
        let key = process_id.unwrap_or(call_id);
        self.unified_exec_processes
            .retain(|process| process.key != key && process.call_id != call_id);
        self.foreground_unified_exec_calls.remove(call_id);
        self.sync_background_tasks_footer_state();
    }

    pub(super) fn can_background_foreground_command(&self) -> bool {
        self.bottom_pane.is_task_running()
            && (!self.foreground_unified_exec_calls.is_empty()
                || !self.foreground_subagent_calls.is_empty())
            && !crate::bottom_pane::is_background_tasks_disabled()
    }

    pub(super) fn clear_foreground_unified_exec_calls(&mut self) {
        if self.foreground_unified_exec_calls.is_empty()
            && self.foreground_subagent_calls.is_empty()
        {
            return;
        }
        self.foreground_unified_exec_calls.clear();
        self.foreground_subagent_calls.clear();
        self.sync_background_tasks_footer_state();
    }

    pub(super) fn sync_background_tasks_footer_state(&mut self) {
        let background_terminal_count = self
            .unified_exec_processes
            .iter()
            .filter(|process| {
                !self
                    .foreground_unified_exec_calls
                    .contains(&process.call_id)
            })
            .count();
        let background_agent_count = self
            .subagent_tasks
            .values()
            .filter(|task| {
                task.status == codex_app_server_protocol::SubagentTaskStatus::Running
                    && task.is_backgrounded
            })
            .count();
        let can_background_foreground = self.can_background_foreground_command();
        self.bottom_pane.set_background_tasks_footer_state(
            crate::bottom_pane::BackgroundTasksFooterState {
                background_terminal_count,
                background_agent_count,
                can_background_foreground,
            },
        );
    }

    pub(crate) fn on_foreground_commands_backgrounded(&mut self, backgrounded: u32) {
        if backgrounded == 0 {
            return;
        }
        let had_agents = !self.foreground_subagent_calls.is_empty();
        let had_shells = !self.foreground_unified_exec_calls.is_empty();
        self.foreground_unified_exec_calls.clear();
        self.foreground_subagent_calls.clear();
        self.sync_background_tasks_footer_state();
        let label = match (had_shells, had_agents, backgrounded) {
            (false, true, 1) => "Moved agent to background (/agents to inspect)".to_string(),
            (false, true, n) => format!("Moved {n} agents to background (/agents to inspect)"),
            (true, true, n) => {
                format!("Moved {n} tasks to background (/agents or /ps to inspect)")
            }
            (_, _, 1) => "Moved command to background (/ps to inspect)".to_string(),
            (_, _, n) => format!("Moved {n} commands to background (/ps to inspect)"),
        };
        self.bottom_pane
            .show_footer_flash(Line::from(label).cyan(), Duration::from_secs(3));
    }

    /// Record recent stdout/stderr lines for `/ps` output.
    pub(super) fn track_unified_exec_output_chunk(&mut self, call_id: &str, chunk: &[u8]) {
        let Some(process) = self
            .unified_exec_processes
            .iter_mut()
            .find(|process| process.call_id == call_id)
        else {
            return;
        };

        let text = String::from_utf8_lossy(chunk);
        for line in text
            .lines()
            .map(str::trim_end)
            .filter(|line| !line.is_empty())
        {
            process.recent_chunks.push(line.to_string());
        }

        const MAX_RECENT_CHUNKS: usize = 3;
        if process.recent_chunks.len() > MAX_RECENT_CHUNKS {
            let drop_count = process.recent_chunks.len() - MAX_RECENT_CHUNKS;
            process.recent_chunks.drain(0..drop_count);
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
        if source == ExecCommandSource::UnifiedExecInteraction {
            self.suppressed_exec_calls.insert(id);
            return;
        }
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
