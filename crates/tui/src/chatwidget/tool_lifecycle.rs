//! Non-command tool lifecycle rendering for `ChatWidget`.
//!
//! This module handles patch, MCP, web search, image, and collaborator tool
//! events as transcript cells.

use super::*;
use codex_utils_path_uri::LegacyAppPathString;

impl ChatWidget {
    pub(super) fn on_patch_apply_begin(&mut self, changes: HashMap<PathBuf, FileChange>) {
        for cell in history_cell::new_patch_events(changes, &self.config.cwd) {
            self.add_to_history(cell);
        }
    }

    pub(super) fn on_view_image_tool_call(&mut self, path: LegacyAppPathString) {
        self.flush_answer_stream_with_separator();
        self.add_to_history(history_cell::new_view_image_tool_call(
            path,
            &self.config.cwd,
        ));
        self.request_redraw();
    }

    pub(super) fn on_image_generation_begin(&mut self, call_id: String) {
        self.flush_answer_stream_with_separator();
        if self.bottom_pane.is_task_running() {
            self.bottom_pane.ensure_status_indicator();
        }
        self.flush_active_cell();
        self.transcript.active_cell =
            Some(Box::new(history_cell::new_active_image_generation_call(
                call_id,
                self.local_settings.tui.animations,
            )));
        self.bump_active_cell_revision();
        self.request_redraw();
    }

    pub(super) fn on_image_generation_end(
        &mut self,
        call_id: String,
        status: String,
        revised_prompt: Option<String>,
        saved_path: Option<AbsolutePathBuf>,
    ) {
        self.flush_answer_stream_with_separator();
        if let Some(shared) = self.transcript.running_tool_cells.remove(&call_id) {
            if let Some(img) = shared
                .lock()
                .as_any_mut()
                .downcast_mut::<history_cell::ImageGenerationCell>()
            {
                img.complete(status, revised_prompt, saved_path);
            }
            self.transcript.had_work_activity = true;
            self.request_redraw();
            return;
        }
        if let Some(cell) = self.transcript.active_cell.as_mut().and_then(|cell| {
            cell.as_any_mut()
                .downcast_mut::<history_cell::ImageGenerationCell>()
        }) && cell.call_id() == call_id
        {
            cell.complete(status, revised_prompt, saved_path);
            self.bump_active_cell_revision();
            self.flush_active_cell();
        } else {
            self.add_to_history(history_cell::new_image_generation_call(
                call_id,
                &status,
                revised_prompt,
                saved_path,
            ));
        }
        self.transcript.had_work_activity = true;
        self.request_redraw();
    }

    pub(super) fn on_file_change_completed(&mut self, item: ThreadItem) {
        self.defer_or_handle(
            item,
            InterruptManager::push_item_completed,
            Self::handle_file_change_completed_now,
        );
    }

    pub(super) fn on_mcp_tool_call_started(&mut self, item: ThreadItem) {
        self.defer_or_handle(
            item,
            InterruptManager::push_item_started,
            Self::handle_mcp_tool_call_started_now,
        );
    }

    pub(super) fn on_mcp_tool_call_completed(&mut self, item: ThreadItem) {
        self.defer_or_handle(
            item,
            InterruptManager::push_item_completed,
            Self::handle_mcp_tool_call_completed_now,
        );
    }

    pub(super) fn on_web_search_begin(&mut self, call_id: String) {
        self.flush_answer_stream_with_separator();
        if let Some(cell) = self
            .transcript
            .active_cell
            .as_mut()
            .and_then(|cell| cell.as_any_mut().downcast_mut::<WebSearchCell>())
        {
            cell.add_call(call_id, String::new(), /*action*/ None);
        } else {
            self.flush_active_cell();
            self.transcript.active_cell = Some(Box::new(history_cell::new_active_web_search_call(
                call_id,
                String::new(),
                self.local_settings.tui.animations,
            )));
        }
        self.bump_active_cell_revision();
        self.request_redraw();
    }

    pub(super) fn on_web_search_end(
        &mut self,
        call_id: String,
        query: String,
        action: codex_app_server_protocol::WebSearchAction,
    ) {
        self.flush_answer_stream_with_separator();
        if let Some(shared) = self.transcript.running_tool_cells.remove(&call_id) {
            if let Some(search) = shared.lock().as_any_mut().downcast_mut::<WebSearchCell>() {
                search.complete_call(&call_id, action, query);
            }
            self.transcript.had_work_activity = true;
            self.request_redraw();
            return;
        }
        if let Some(cell) = self
            .transcript
            .active_cell
            .as_mut()
            .and_then(|cell| cell.as_any_mut().downcast_mut::<WebSearchCell>())
            && cell.contains_call_id(&call_id)
        {
            cell.complete_call(&call_id, action, query);
            self.bump_active_cell_revision();
            self.request_redraw();
            self.transcript.had_work_activity = true;
            return;
        }

        if let Some(cell) = self
            .transcript
            .active_cell
            .as_mut()
            .and_then(|cell| cell.as_any_mut().downcast_mut::<WebSearchCell>())
        {
            cell.add_call(call_id.clone(), query.clone(), Some(action.clone()));
            cell.complete_call(&call_id, action, query);
            self.bump_active_cell_revision();
            self.request_redraw();
            self.transcript.had_work_activity = true;
            return;
        }

        self.add_to_history(history_cell::new_web_search_call(call_id, query, action));
        self.transcript.had_work_activity = true;
    }

    pub(super) fn on_subagent_tool_call_started(&mut self, item: ThreadItem) {
        let ThreadItem::SubagentToolCall {
            id,
            tool,
            status,
            agent_id,
            agent_type,
            description,
            run_in_background: is_background,
            prompt,
            recent_activities,
            last_activity,
            result_preview,
            error,
            tool_use_count,
            total_tokens,
            duration_ms,
            ..
        } = item
        else {
            return;
        };

        self.flush_answer_stream_with_separator();
        if tool == codex_app_server_protocol::SubagentToolKind::Agent
            && !is_background
            && status == codex_app_server_protocol::SubagentToolCallStatus::InProgress
        {
            self.foreground_subagent_calls.insert(id.clone());
            self.sync_background_tasks_footer_state();
        }

        let entry = history_cell::SubagentCallEntry {
            item_id: id,
            tool,
            agent_id,
            agent_type: agent_type.unwrap_or_else(|| "general-purpose".to_string()),
            description: description.unwrap_or_default(),
            status,
            is_background,
            tool_use_count,
            total_tokens,
            duration_ms,
            last_activity: last_activity.or_else(|| recent_activities.last().cloned()),
            recent_activities,
            prompt,
            result_preview,
            error,
            started_at: Instant::now(),
            completed_at: None,
        };

        let grouped_into_active = if tool == codex_app_server_protocol::SubagentToolKind::Agent
            && let Some(cell) = self
                .transcript
                .active_cell
                .as_mut()
                .and_then(|c| c.as_any_mut().downcast_mut::<history_cell::SubagentCell>())
            && cell.can_group_agent_call()
        {
            cell.upsert_entry(entry.clone());
            true
        } else {
            false
        };

        if !grouped_into_active {
            self.flush_active_cell();
            self.transcript.active_cell = Some(Box::new(history_cell::SubagentCell::new(
                entry,
                self.local_settings.tui.animations,
                !crate::bottom_pane::is_background_tasks_disabled(),
            )));
        }

        self.bump_active_cell_revision();
        self.request_redraw();
    }

    pub(super) fn on_subagent_tool_call_completed(&mut self, item: ThreadItem) {
        let ThreadItem::SubagentToolCall {
            id,
            tool,
            status,
            agent_id,
            agent_type,
            description,
            run_in_background: is_background,
            prompt,
            recent_activities,
            last_activity,
            result_preview,
            error,
            tool_use_count,
            total_tokens,
            duration_ms,
            ..
        } = item
        else {
            return;
        };

        self.foreground_subagent_calls.remove(&id);
        self.sync_background_tasks_footer_state();
        self.flush_answer_stream_with_separator();

        let entry = history_cell::SubagentCallEntry {
            item_id: id.clone(),
            tool,
            agent_id,
            agent_type: agent_type.unwrap_or_else(|| "general-purpose".to_string()),
            description: description.unwrap_or_default(),
            status,
            is_background,
            tool_use_count,
            total_tokens,
            duration_ms,
            last_activity: last_activity.or_else(|| recent_activities.last().cloned()),
            recent_activities,
            prompt,
            result_preview,
            error,
            started_at: Instant::now(),
            completed_at: Some(Instant::now()),
        };

        let mut updated_active = false;
        let mut should_flush_active = false;
        if let Some(cell) = self
            .transcript
            .active_cell
            .as_mut()
            .and_then(|c| c.as_any_mut().downcast_mut::<history_cell::SubagentCell>())
            && cell.contains_item_id(&id)
        {
            cell.upsert_entry(entry.clone());
            updated_active = true;
            should_flush_active = !cell.has_running_entries();
        }

        if updated_active {
            self.bump_active_cell_revision();
            if should_flush_active {
                self.flush_active_cell();
            }
        } else if let Some(shared) = self.transcript.running_tool_cells.remove(&id) {
            let mut cell = shared.lock();
            if let Some(subagent) = cell
                .as_any_mut()
                .downcast_mut::<history_cell::SubagentCell>()
            {
                subagent.upsert_entry(entry);
            }
        } else {
            self.add_to_history(history_cell::SubagentCell::new(
                entry,
                self.local_settings.tui.animations,
                !crate::bottom_pane::is_background_tasks_disabled(),
            ));
        }

        self.transcript.had_work_activity = true;
        self.request_redraw();
    }

    pub(crate) fn on_subagent_tool_call_progress(
        &mut self,
        notification: codex_app_server_protocol::SubagentToolCallProgressNotification,
    ) {
        // Progress can precede the next task snapshot. Do not apply late deltas to
        // a new run of the same named agent or to a finished task.
        if let Some(task) = self.subagent_tasks.get_mut(&notification.agent_id)
            && task.tool_call_id == notification.item_id
            && task.status == codex_app_server_protocol::SubagentTaskStatus::Running
            && notification.tool_use_count >= task.tool_use_count
        {
            task.total_tokens = task.total_tokens.max(notification.total_tokens);
            task.tool_use_count = notification.tool_use_count;
            if !notification.recent_activities.is_empty() {
                task.recent_activities
                    .clone_from(&notification.recent_activities);
            }
            if let Some(activity) = notification
                .last_activity
                .as_ref()
                .or_else(|| notification.recent_activities.last())
            {
                task.last_activity = Some(activity.clone());
            }
            if self.bottom_pane.has_active_tasks_view() || self.bottom_pane.has_active_agents_view()
            {
                let task = task.clone();
                self.bottom_pane.update_agents_view_task(task.clone());
                self.bottom_pane.update_tasks_view_agent_task(task);
            }
            self.bottom_pane.sync_agent_panel(&self.subagent_tasks);
        }
        if let Some(cell) = self
            .transcript
            .active_cell
            .as_mut()
            .and_then(|c| c.as_any_mut().downcast_mut::<history_cell::SubagentCell>())
            && cell.apply_progress(
                &notification.item_id,
                &notification.agent_id,
                notification.tool_use_count,
                notification.total_tokens,
                notification.last_activity.clone(),
                &notification.recent_activities,
            )
        {
            self.bump_active_cell_revision();
            self.request_redraw();
            return;
        }

        if let Some(shared) = self
            .transcript
            .running_tool_cells
            .get(&notification.item_id)
            .cloned()
        {
            let updated = {
                let mut cell = shared.lock();
                cell.as_any_mut()
                    .downcast_mut::<history_cell::SubagentCell>()
                    .is_some_and(|subagent| {
                        subagent.apply_progress(
                            &notification.item_id,
                            &notification.agent_id,
                            notification.tool_use_count,
                            notification.total_tokens,
                            notification.last_activity.clone(),
                            &notification.recent_activities,
                        )
                    })
            };
            if updated {
                self.request_redraw();
            }
        }
    }

    pub(crate) fn on_subagent_task_updated(
        &mut self,
        notification: codex_app_server_protocol::SubagentTaskUpdatedNotification,
    ) {
        let mut task = notification.task;
        self.reconcile_subagent(&mut task);
        if task.is_backgrounded
            || task.status != codex_app_server_protocol::SubagentTaskStatus::Running
        {
            // Only remove this specific tool call so sibling parallel foreground subagents
            // retain `Ctrl+B` backgrounding support.
            self.foreground_subagent_calls.remove(&task.tool_call_id);
        }
        if task.is_backgrounded {
            if let Some(cell) = self
                .transcript
                .active_cell
                .as_mut()
                .and_then(|c| c.as_any_mut().downcast_mut::<history_cell::SubagentCell>())
                && cell.mark_entry_backgrounded(&task.tool_call_id, &task.agent_id)
            {
                self.bump_active_cell_revision();
            } else if let Some(shared) = self
                .transcript
                .running_tool_cells
                .get(&task.tool_call_id)
                .cloned()
            {
                let mut cell = shared.lock();
                if let Some(subagent) = cell
                    .as_any_mut()
                    .downcast_mut::<history_cell::SubagentCell>()
                {
                    subagent.mark_entry_backgrounded(&task.tool_call_id, &task.agent_id);
                }
            }
        }
        self.subagent_tasks
            .insert(task.agent_id.clone(), task.clone());
        self.sync_background_tasks_footer_state();
        self.bottom_pane.update_agents_view_task(task.clone());
        self.bottom_pane.update_tasks_view_agent_task(task);
        self.request_redraw();
    }

    pub(crate) fn on_mcp_tool_call_progress(
        &mut self,
        notification: codex_app_server_protocol::McpToolCallProgressNotification,
    ) {
        if let Some(cell) = self
            .transcript
            .active_cell
            .as_mut()
            .and_then(|c| c.as_any_mut().downcast_mut::<McpToolCallCell>())
            && cell.call_id() == notification.item_id
        {
            cell.set_progress(notification.message.clone());
            self.bump_active_cell_revision();
        } else if let Some(shared) = self
            .transcript
            .running_tool_cells
            .get(&notification.item_id)
            .cloned()
            && let Some(mcp) = shared.lock().as_any_mut().downcast_mut::<McpToolCallCell>()
        {
            mcp.set_progress(notification.message.clone());
        }
        if let Some(task) = self.mcp_tasks.get_mut(&notification.item_id) {
            task.progress_message = Some(notification.message.clone());
        }
        self.bottom_pane
            .update_tasks_view_mcp_progress(&notification.item_id, &notification.message);
        self.request_redraw();
    }

    pub(crate) fn on_mcp_task_updated(
        &mut self,
        notification: codex_app_server_protocol::McpTaskUpdatedNotification,
    ) {
        let mut task = notification.task;
        self.reconcile_mcp(&mut task);
        if task.is_backgrounded || task.status != codex_app_server_protocol::McpTaskStatus::Running
        {
            self.foreground_mcp_calls.remove(&task.task_id);
        }
        if task.is_backgrounded {
            if let Some(cell) = self
                .transcript
                .active_cell
                .as_mut()
                .and_then(|c| c.as_any_mut().downcast_mut::<McpToolCallCell>())
                && cell.call_id() == task.task_id
            {
                cell.mark_backgrounded();
                self.bump_active_cell_revision();
            } else if let Some(shared) = self
                .transcript
                .running_tool_cells
                .get(&task.task_id)
                .cloned()
                && let Some(mcp) = shared.lock().as_any_mut().downcast_mut::<McpToolCallCell>()
            {
                mcp.mark_backgrounded();
            }
        }
        self.mcp_tasks.insert(task.task_id.clone(), task.clone());
        self.sync_background_tasks_footer_state();
        self.bottom_pane.update_tasks_view_mcp_task(task);
        self.request_redraw();
    }

    pub(crate) fn handle_file_change_completed_now(&mut self, item: ThreadItem) {
        let ThreadItem::FileChange { status, .. } = item else {
            return;
        };
        // If the patch was successful, let the per-file change blocks stand. Otherwise, add a
        // failure block.
        if matches!(status, codex_app_server_protocol::PatchApplyStatus::Failed) {
            self.add_to_history(history_cell::new_patch_apply_failure(String::new()));
        }
        // Mark that actual work was done (patch applied)
        self.transcript.had_work_activity = true;
    }

    pub(crate) fn handle_mcp_tool_call_started_now(&mut self, item: ThreadItem) {
        let ThreadItem::McpToolCall {
            id,
            server,
            tool,
            arguments,
            ..
        } = item
        else {
            return;
        };
        self.flush_answer_stream_with_separator();
        if self.bottom_pane.is_task_running() {
            self.restore_status_indicator_after_modal();
        }
        self.foreground_mcp_calls.insert(id.clone());
        self.sync_background_tasks_footer_state();
        self.flush_active_cell();
        self.transcript.active_cell = Some(Box::new(history_cell::new_active_mcp_tool_call(
            id,
            McpInvocation {
                server,
                tool,
                arguments: Some(arguments),
            },
            self.local_settings.tui.animations,
        )));
        self.bump_active_cell_revision();
        self.request_redraw();
    }

    pub(crate) fn handle_mcp_tool_call_completed_now(&mut self, item: ThreadItem) {
        self.flush_answer_stream_with_separator();

        let ThreadItem::McpToolCall {
            id,
            server,
            tool,
            status,
            arguments,
            result,
            error,
            duration_ms,
            ..
        } = item
        else {
            return;
        };
        self.foreground_mcp_calls.remove(&id);
        self.sync_background_tasks_footer_state();
        let invocation = McpInvocation {
            server,
            tool,
            arguments: Some(arguments),
        };
        let duration = Duration::from_millis(duration_ms.unwrap_or_default().max(0) as u64);
        let result = match (result, error) {
            (_, Some(error)) => Err(error.message),
            (Some(result), None) => {
                let result = *result;
                Ok(codex_protocol::mcp::CallToolResult {
                    content: result.content,
                    structured_content: result.structured_content,
                    is_error: Some(status == codex_app_server_protocol::McpToolCallStatus::Failed),
                    meta: None,
                })
            }
            (None, None) => Err("MCP tool call completed without a result".to_string()),
        };

        if let Some(shared) = self.transcript.running_tool_cells.remove(&id) {
            if let Some(cell) = shared.lock().as_any_mut().downcast_mut::<McpToolCallCell>() {
                cell.complete(duration, result);
            }
            self.transcript.had_work_activity = true;
            self.request_redraw();
            return;
        }

        match self
            .transcript
            .active_cell
            .as_mut()
            .and_then(|cell| cell.as_any_mut().downcast_mut::<McpToolCallCell>())
        {
            Some(cell) if cell.call_id() == id => cell.complete(duration, result),
            _ => {
                self.flush_active_cell();
                let mut cell = history_cell::new_active_mcp_tool_call(
                    id,
                    invocation,
                    self.local_settings.tui.animations,
                );
                cell.complete(duration, result);
                self.transcript.active_cell = Some(Box::new(cell));
            }
        }

        self.flush_active_cell();
        // Mark that actual work was done (MCP tool call)
        self.transcript.had_work_activity = true;
    }

    pub(crate) fn handle_queued_item_started_now(&mut self, item: ThreadItem) {
        match item {
            item @ ThreadItem::CommandExecution { .. } => {
                self.handle_command_execution_started_now(item);
            }
            item @ ThreadItem::McpToolCall { .. } => {
                self.handle_mcp_tool_call_started_now(item);
            }
            _ => {}
        }
    }

    pub(crate) fn handle_queued_item_completed_now(&mut self, item: ThreadItem) {
        match item {
            item @ ThreadItem::CommandExecution { .. } => {
                self.handle_command_execution_completed_now(item);
            }
            item @ ThreadItem::FileChange { .. } => self.handle_file_change_completed_now(item),
            item @ ThreadItem::McpToolCall { .. } => self.handle_mcp_tool_call_completed_now(item),
            _ => {}
        }
    }
}
