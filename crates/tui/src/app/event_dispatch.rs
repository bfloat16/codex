//! AppEvent dispatch for the TUI app.
//!
//! This module contains the exhaustive `AppEvent` dispatcher and exit-mode handling. Large domain
//! actions are delegated to focused app submodules so the central match remains the routing layer.

use super::rate_limit_refresh::RateLimitReadStatus;
use super::rate_limit_refresh::RateLimitRefreshOutcome;
use super::resize_reflow::trailing_run_start;
use super::*;
use crate::app_event::RecapTrigger;
use crate::app_event::ThreadTitleDestination;
use crate::app_server_session::ForkGoalContinuation;
use crate::app_server_session::UnsupportedLegacyPermissionProfile;
use crate::app_server_session::turn_permissions_overrides;
use crate::config_update::format_config_error;
use crate::session_resume::cwds_differ;
#[cfg(target_os = "windows")]
use codex_config::types::WindowsSandboxModeToml;

const SHUTDOWN_FIRST_EXIT_TIMEOUT: Duration = Duration::from_secs(/*secs*/ 2);

impl App {
    pub(super) async fn handle_event(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        event: AppEvent,
    ) -> Result<AppRunControl> {
        if self.reconnect.offline
            && !matches!(
                &event,
                AppEvent::InsertHistoryCell(_)
                    | AppEvent::ManagedWorktreeCreated(_)
                    | AppEvent::AppendMessageHistoryEntry { .. }
                    | AppEvent::BeginInitialHistoryReplayBuffer
                    | AppEvent::BeginThreadSwitchHistoryReplayBuffer
                    | AppEvent::EndInitialHistoryReplayBuffer
                    | AppEvent::FatalExitRequest(_)
            )
        {
            return Ok(AppRunControl::Continue);
        }

        match event {
            AppEvent::RollbackOutputFreeTurnForPromptRestore { thread_id, turn_id } => {
                // A completion can wake the agent while this event is queued.
                if self.chat_widget.thread_id() == Some(thread_id)
                    && !self.chat_widget.is_user_turn_pending_or_running()
                    && !self.chat_widget.has_running_background_work()
                    && let Some(channel) = self.thread_event_channels.get(&thread_id)
                    && {
                        let store = channel.store.lock().await;
                        store.active_turn_id().is_none()
                            && store.latest_turn_id.as_deref() == Some(turn_id.as_str())
                    }
                {
                    let user_total = crate::app_backtrack::user_count(&self.transcript_cells);
                    match app_server
                        .thread_rewind(
                            thread_id,
                            turn_id.clone(),
                            codex_app_server_protocol::ThreadRewindMode::Conversation,
                            /*feedback*/ None,
                        )
                        .await
                    {
                        Ok(_) => {
                            if let Some(channel) = self.thread_event_channels.get(&thread_id) {
                                let mut store = channel.store.lock().await;
                                store.truncate_before_turn(&turn_id);
                            }
                            app_server.clear_thread_history_pagination(thread_id);
                            self.discard_reverted_thread_events(thread_id);
                            // An automatic Esc restore removes this turn only. A rewind picker
                            // opened in the meantime must not override its transcript boundary.
                            self.backtrack.pending_rollback = None;
                            if let Some(nth_user_message) = user_total.checked_sub(1) {
                                self.handle_backtrack_rollback_succeeded(
                                    nth_user_message,
                                    Some(&turn_id),
                                );
                            }
                        }
                        Err(err) => self.chat_widget.add_error_message(format!(
                            "Failed to remove the interrupted turn from conversation history: {err:#}"
                        )),
                    }
                }
                tui.frame_requester().schedule_frame();
            }
            AppEvent::SkillsListLoaded { ref cwd, .. }
                if cwds_differ(cwd, self.config.cwd.as_path()) =>
            {
                self.skill_load_warnings.startup_complete = true;
            }
            AppEvent::NewSession { name } => {
                self.start_fresh_session_with_summary_hint(
                    tui, app_server, /*session_start_source*/ None,
                    /*initial_user_message*/ None, name,
                )
                .await;
            }
            AppEvent::StartManagedWorktree { mode, name } => {
                if self.pending_start_managed_worktree.is_some() {
                    self.chat_widget
                        .add_error_message("A worktree is already being created.".to_string());
                } else {
                    self.pending_start_managed_worktree = Some((mode, name));
                }
            }
            AppEvent::ManagedWorktreeCreated(created) => {
                self.pending_managed_worktree_created = Some(created);
            }
            AppEvent::BrowseManagedWorktrees => {
                if let Some(request) = self.chat_widget.request_managed_worktrees() {
                    crate::worktree_browser::fetch(
                        request,
                        self.config.codex_home.to_path_buf(),
                        self.app_event_tx.clone(),
                    );
                }
            }
            AppEvent::ManagedWorktreesLoaded { request, result } => {
                self.chat_widget
                    .on_managed_worktrees_loaded(request, result);
            }
            AppEvent::ManagedWorktreeAction { request, action } => {
                if let Some(event) = self.chat_widget.managed_worktree_action(&request, action) {
                    self.app_event_tx.send(event);
                }
            }
            AppEvent::ShowManagedWorktreeActions { request, entry } => {
                self.chat_widget
                    .show_managed_worktree_actions(request, entry);
            }
            AppEvent::ChangeWorkingDirectory {
                thread_id,
                requested_cwd,
            } => {
                if self.pending_working_directory_change.is_some()
                    || self.primary_thread_id != Some(thread_id)
                    || !self.chat_widget.can_change_working_directory(thread_id)
                {
                    self.chat_widget.add_error_message(
                        "Changing directories requires an idle primary session without queued input."
                            .to_string(),
                    );
                } else if crate::uses_remote_workspace_or_environment(
                    &self.app_server_target,
                    self.environment_manager.as_ref(),
                ) {
                    self.chat_widget.add_error_message(
                        "Changing directories is not supported for remote workspaces or remote execution environments."
                            .to_string(),
                    );
                } else {
                    let cwd = AbsolutePathBuf::resolve_path_against_base(
                        requested_cwd.as_path(),
                        self.chat_widget.config_ref().cwd.as_path(),
                    );
                    match std::fs::metadata(cwd.as_path()) {
                        Ok(metadata) if metadata.is_dir() => {
                            self.pending_working_directory_change =
                                Some(working_directory::PendingWorkingDirectoryChange {
                                    source_thread_id: thread_id,
                                    source_cwd: self.config.cwd.clone(),
                                    destination: cwd,
                                });
                        }
                        Ok(_) => self
                            .chat_widget
                            .add_error_message(format!("Not a directory: {}", cwd.display())),
                        Err(error) => self.chat_widget.add_error_message(format!(
                            "Cannot access directory {}: {error}",
                            cwd.display()
                        )),
                    }
                }
            }
            AppEvent::StartupThreadStarted { result } => {
                self.handle_startup_thread_started(app_server, result)
                    .await?;
            }
            AppEvent::DynamicToolThreadStarted {
                thread_id,
                task_tools_available,
                registered,
            } => {
                if task_tools_available {
                    app_server.remember_task_tool_thread(thread_id);
                }
                let _ = registered.send(());
            }
            AppEvent::DynamicToolCallCompleted {
                request_id,
                response,
            } => {
                self.dynamic_tool_tasks.remove(&request_id);
                match serde_json::to_value(response) {
                    Ok(result) => {
                        if let Err(error) = app_server
                            .resolve_server_request(request_id.clone(), result)
                            .await
                        {
                            tracing::warn!(?request_id, %error, "failed to resolve dynamic tool call");
                        }
                    }
                    Err(error) => {
                        tracing::warn!(?request_id, %error, "failed to serialize dynamic tool response");
                    }
                }
            }
            AppEvent::TaskToolsAvailable { thread_id } => {
                app_server.remember_task_tool_thread(thread_id);
            }
            AppEvent::RequestOlderScrollbackHistory { thread_id } => {
                if self.chat_widget.thread_id() == Some(thread_id)
                    && (self.overlay.is_none()
                        || self.has_owned_screen()
                        || self.backtrack.loading_older_history)
                    && self.scrollback_has_older_history
                {
                    let started = self.request_older_history_page(app_server, thread_id);
                    if !started
                        && !app_server.has_older_history(thread_id)
                        && self.backtrack.loading_older_history
                    {
                        self.scrollback_has_older_history = false;
                        self.backtrack.loading_older_history = false;
                        self.open_backtrack_message_picker(tui);
                    }
                }
            }
            AppEvent::OlderThreadHistoryLoaded {
                thread_id,
                cursor,
                result,
            } => {
                if let Err(err) = self
                    .handle_older_history_page(tui, app_server, thread_id, &cursor, result)
                    .await
                {
                    app_server.cancel_older_history_page(thread_id);
                    if self.backtrack.loading_older_history {
                        self.backtrack.loading_older_history = false;
                        self.scrollback_has_older_history = false;
                        self.chat_widget.add_error_message(format!(
                            "Failed to load earlier prompts before rewind: {err}"
                        ));
                        self.open_backtrack_message_picker(tui);
                    }
                    tracing::warn!(%thread_id, error = %err, "failed to load older transcript history");
                }
            }
            AppEvent::OpenTranscriptExportFilePrompt => {
                self.chat_widget.show_transcript_export_file_prompt();
            }
            AppEvent::ExportTranscript { destination } => {
                if let Err(error) = self.export_transcript(app_server, destination).await {
                    self.chat_widget
                        .add_error_message(format!("Export failed: {error}"));
                }
                if self.chat_widget.no_modal_or_popup_active() {
                    self.chat_widget
                        .set_queue_autosend_suppressed(/*suppressed*/ false);
                    self.chat_widget.maybe_send_next_queued_input();
                }
            }
            AppEvent::CopySelection {
                text,
                label,
                format,
            } => {
                self.chat_widget.copy_selection(text, label, format);
            }
            AppEvent::ClearUi { name } => {
                self.clear_terminal_ui(tui, /*redraw_header*/ false)?;
                self.reset_app_ui_state_after_clear(tui);

                self.start_fresh_session_with_summary_hint(
                    tui,
                    app_server,
                    Some(ThreadStartSource::Clear),
                    /*initial_user_message*/ None,
                    name,
                )
                .await;
            }
            AppEvent::RawOutputModeChanged { enabled } => {
                self.apply_raw_output_mode(tui, enabled, /*notify*/ false);
            }
            AppEvent::ClearUiAndSubmitUserMessage { text } => {
                self.clear_terminal_ui(tui, /*redraw_header*/ false)?;
                self.reset_app_ui_state_after_clear(tui);

                self.start_fresh_session_with_summary_hint(
                    tui,
                    app_server,
                    Some(ThreadStartSource::Clear),
                    crate::chatwidget::create_initial_user_message(
                        Some(text),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                    ),
                    /*new_thread_name*/ None,
                )
                .await;
            }
            AppEvent::OpenResumePicker => {
                self.pending_open_resume_picker = true;
            }
            AppEvent::ResumeSessionByIdOrName(id_or_name) => {
                match crate::lookup_session_target_with_app_server(
                    app_server,
                    &self.config,
                    &id_or_name,
                    crate::cwd_prompt::CwdPromptAction::Resume,
                )
                .await
                {
                    Ok(Some(target_session)) => {
                        return self
                            .resume_target_session(tui, app_server, target_session)
                            .await;
                    }
                    Ok(None) => {
                        self.chat_widget.add_error_message(format!(
                            "No saved chat found matching '{id_or_name}'."
                        ));
                    }
                    Err(err)
                        if err
                            .downcast_ref::<crate::named_session_lookup::AmbiguousSessionName>()
                            .is_some() =>
                    {
                        self.chat_widget.add_error_message(err.to_string());
                    }
                    Err(err) => return Err(err),
                }
            }
            AppEvent::ArchiveCurrentThread => {
                return Ok(self.archive_current_thread(app_server).await);
            }
            AppEvent::DeleteCurrentThread => {
                return Ok(self.delete_current_thread(app_server).await);
            }
            AppEvent::ForkCurrentSession { name } => {
                self.session_telemetry.counter(
                    "codex.thread.fork",
                    /*inc*/ 1,
                    &[("source", "slash_command")],
                );
                let summary = session_summary(
                    self.chat_widget.token_usage(),
                    self.chat_widget.thread_id(),
                    self.chat_widget.thread_name(),
                    self.chat_widget.rollout_path().as_deref(),
                );
                self.chat_widget
                    .add_plain_history_lines(vec!["/fork".magenta().into()]);
                if let Some(thread_id) = self.chat_widget.thread_id() {
                    if self.pending_server_profiles.contains_key(&thread_id) {
                        self.chat_widget.add_error_message(
                            "Wait for permissions to update before forking.".into(),
                        );
                        return Ok(AppRunControl::Continue);
                    }
                    self.refresh_in_memory_config_from_disk_best_effort("forking the thread")
                        .await;
                    let mut fork_config = self.config.clone();
                    fork_config.model = Some(self.chat_widget.current_model().to_string());
                    fork_config.model_reasoning_effort =
                        self.chat_widget.current_reasoning_effort();
                    let selected_profile = self.confirmed_server_profile(thread_id);
                    match app_server
                        .fork_thread_at(
                            &self.local_settings,
                            fork_config,
                            thread_id,
                            /*last_turn_id*/ None,
                            /*before_turn_id*/ None,
                            ForkGoalContinuation::StartIfIdle,
                            selected_profile.as_ref(),
                        )
                        .await
                    {
                        Ok(mut forked) => {
                            let name_error = if let Some(name) = name {
                                match app_server
                                    .thread_set_name(forked.session.thread_id, name.clone())
                                    .await
                                {
                                    Ok(()) => {
                                        forked.session.thread_name = Some(name);
                                        None
                                    }
                                    Err(err) => {
                                        Some(format!("Failed to name the forked session: {err}"))
                                    }
                                }
                            } else {
                                None
                            };
                            self.shutdown_current_thread(app_server).await;
                            match self
                                .replace_chat_widget_with_app_server_thread(
                                    tui, forked, /*initial_user_message*/ None,
                                )
                                .await
                            {
                                Ok(()) => {
                                    if let Some(err) = name_error {
                                        self.chat_widget.add_error_message(err);
                                    }
                                    if let Some(summary) = summary {
                                        let mut lines: Vec<Line<'static>> = Vec::new();
                                        if let Some(usage_line) = summary.usage_line {
                                            lines.push(usage_line.into());
                                        }
                                        if let Some(command) = summary.resume_hint {
                                            let spans = vec![
                                                "To continue this session, run ".into(),
                                                command.cyan(),
                                            ];
                                            lines.push(spans.into());
                                        }
                                        self.chat_widget.add_plain_history_lines(lines);
                                    }
                                }
                                Err(err) => {
                                    self.chat_widget.add_error_message(format!(
                                        "Failed to attach to forked app-server thread: {err}"
                                    ));
                                }
                            }
                        }
                        Err(err) => {
                            self.chat_widget.add_error_message(format!(
                                "Failed to fork current session through the app server: {err}"
                            ));
                        }
                    }
                } else {
                    self.chat_widget.add_error_message(
                        "A thread must contain at least one turn before it can be forked."
                            .to_string(),
                    );
                }

                self.chat_widget.maybe_send_next_queued_input();
                tui.frame_requester().schedule_frame();
            }
            AppEvent::OpenRewindPicker => {
                Box::pin(self.handle_open_rewind_picker(tui, app_server)).await?;
            }
            AppEvent::SelectRewindPrompt {
                thread_id,
                nth_user_message,
                before_turn_id,
                prompt,
            } => {
                let selection = crate::app_backtrack::BacktrackSelection {
                    thread_id,
                    nth_user_message,
                    turn_id: Some(before_turn_id.clone()),
                    prompt,
                };
                Box::pin(self.handle_select_rewind_prompt(
                    tui,
                    app_server,
                    selection,
                    before_turn_id,
                ))
                .await?;
            }
            AppEvent::ApplyBacktrackRestore {
                thread_id,
                nth_user_message,
                before_turn_id,
                prompt,
                mode,
                feedback,
            } => {
                Box::pin(self.handle_apply_backtrack_restore(
                    tui,
                    app_server,
                    super::backtrack_events::BacktrackRestoreRequest {
                        thread_id,
                        nth_user_message,
                        before_turn_id,
                        prompt,
                        mode,
                        feedback,
                    },
                ))
                .await?;
            }
            AppEvent::CancelBacktrackRestore => {
                self.handle_backtrack_rollback_failed();
                self.reset_backtrack_state();
            }
            AppEvent::BacktrackRestoreBack => {
                self.handle_backtrack_rollback_failed();
            }
            AppEvent::BeginInitialHistoryReplayBuffer => {
                self.begin_initial_history_replay_buffer();
            }
            AppEvent::BeginThreadSwitchHistoryReplayBuffer => {
                self.begin_thread_switch_history_replay_buffer();
            }
            AppEvent::InsertHistoryCell(cell) => {
                self.insert_history_cell(tui, cell);
            }
            AppEvent::EndInitialHistoryReplayBuffer => {
                let thread_id = self.chat_widget.thread_id();
                self.scrollback_has_older_history =
                    thread_id.is_some_and(|thread_id| app_server.has_older_history(thread_id));
                self.finish_initial_history_replay_buffer(tui);
                if self.has_owned_screen()
                    && self.scrollback_has_older_history
                    && let Some(thread_id) = thread_id
                {
                    self.request_older_history_page(app_server, thread_id);
                }
            }
            AppEvent::ConsolidateAgentMessage {
                source,
                cwd,
                inline_visualization_context,
                scrollback_reflow,
                deferred_history_cell,
            } => {
                self.handle_consolidate_agent_message(
                    tui,
                    source,
                    cwd,
                    inline_visualization_context,
                    scrollback_reflow,
                    deferred_history_cell,
                )?;
                self.chat_widget.note_stream_consolidation_completed();
                self.insert_pending_usage_output_after_stream_shutdown(tui);
            }
            AppEvent::ConsolidateProposedPlan(source) => {
                let end = self.transcript_cells.len();
                let start = trailing_run_start::<history_cell::ProposedPlanStreamCell>(
                    &self.transcript_cells,
                );
                let consolidated: Arc<dyn HistoryCell> =
                    Arc::new(history_cell::new_proposed_plan(source, &self.config.cwd));

                if start < end {
                    self.transcript_cells
                        .splice(start..end, std::iter::once(consolidated.clone()));
                    if let Some(screen) = &mut self.owned_screen {
                        screen
                            .viewport
                            .consolidate_tail(start, consolidated.clone());
                    }

                    self.finish_required_stream_reflow(tui)?;
                } else {
                    self.transcript_cells.push(consolidated.clone());
                    self.owned_screen_push_cell(consolidated.clone());
                    self.insert_history_cell_lines(
                        tui,
                        consolidated.as_ref(),
                        self.chat_widget
                            .history_wrap_width(tui.terminal.last_known_screen_size.width),
                    );

                    self.maybe_finish_stream_reflow(tui)?;
                }
                self.chat_widget.note_stream_consolidation_completed();
                self.insert_pending_usage_output_after_stream_shutdown(tui);
            }
            AppEvent::StartCommitAnimation => {
                self.commit_animation.get_or_insert_with(|| {
                    let mut interval = tokio::time::interval_at(
                        tokio::time::Instant::now() + COMMIT_ANIMATION_TICK,
                        COMMIT_ANIMATION_TICK,
                    );
                    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    interval
                });
            }
            AppEvent::StopCommitAnimation => {
                self.commit_animation = None;
            }
            AppEvent::Exit(mode) => {
                if mode == ExitMode::ShutdownFirst
                    && self.chat_widget.has_running_background_work()
                    && !self.chat_widget.has_background_exit_confirmation_open()
                {
                    let allow_detach =
                        matches!(self.app_server_target, AppServerTarget::LocalDaemon { .. });
                    self.chat_widget
                        .show_background_exit_confirmation(allow_detach);
                    return Ok(AppRunControl::Continue);
                }
                if matches!(
                    mode,
                    ExitMode::ShutdownFirst | ExitMode::ShutdownAfterInterrupt
                ) {
                    self.show_shutdown_feedback(tui)?;
                }
                return Ok(self.handle_exit_mode(app_server, mode).await);
            }
            AppEvent::ConfirmBackgroundExit { detach } => {
                if detach {
                    return Ok(self.handle_exit_mode(app_server, ExitMode::Immediate).await);
                }
                if let Some(thread_id) = self
                    .primary_thread_id
                    .or_else(|| self.current_displayed_thread_id())
                {
                    let request_handle = app_server.request_handle();
                    for agent_id in self.chat_widget.running_background_subagent_ids() {
                        let req = codex_app_server_protocol::ClientRequest::ThreadSubagentStop {
                            request_id: app_server.next_request_id(),
                            params: codex_app_server_protocol::ThreadSubagentStopParams {
                                thread_id: thread_id.to_string(),
                                agent_id,
                            },
                        };
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_millis(/*millis*/ 500),
                            request_handle
                                .request_typed::<codex_app_server_protocol::ThreadSubagentStopResponse>(
                                    req,
                                ),
                        )
                        .await;
                    }
                    let clean_req =
                        codex_app_server_protocol::ClientRequest::ThreadBackgroundTerminalsClean {
                            request_id: app_server.next_request_id(),
                            params:
                                codex_app_server_protocol::ThreadBackgroundTerminalsCleanParams {
                                    thread_id: thread_id.to_string(),
                                },
                        };
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_millis(/*millis*/ 500),
                        request_handle
                            .request_typed::<codex_app_server_protocol::ThreadBackgroundTerminalsCleanResponse>(
                                clean_req,
                            ),
                    )
                    .await;
                }
                self.show_shutdown_feedback(tui)?;
                return Ok(self
                    .handle_exit_mode(app_server, ExitMode::ShutdownFirst)
                    .await);
            }
            AppEvent::RunningTaskExit { action, thread_id } => match action {
                RunningTaskExitAction::RunInBackground => {
                    return Ok(self.handle_exit_mode(app_server, ExitMode::Immediate).await);
                }
                RunningTaskExitAction::CancelTask => {
                    if self.chat_widget.thread_id() == Some(thread_id)
                        && self.chat_widget.is_agent_turn_running()
                        && self.chat_widget.submit_op(AppCommand::interrupt())
                    {
                        self.chat_widget.pause_active_goal_for_interrupt();
                    } else if self.side_threads.contains_key(&thread_id)
                        && let Err(error) = self
                            .try_submit_active_thread_op_via_app_server(
                                app_server,
                                thread_id,
                                &AppCommand::interrupt(),
                            )
                            .await
                    {
                        self.chat_widget
                            .add_error_message(format!("Failed to interrupt task: {error}"));
                    }
                }
                RunningTaskExitAction::Exit => {
                    if self.chat_widget.thread_id() == Some(thread_id)
                        && self.chat_widget.is_active_goal_turn_running()
                        && let Err(error) = app_server
                            .thread_goal_set(
                                thread_id,
                                /*objective*/ None,
                                Some(codex_app_server_protocol::ThreadGoalStatus::Paused),
                                /*token_budget*/ None,
                            )
                            .await
                    {
                        self.chat_widget
                            .add_error_message(format!("Failed to pause task goal: {error}"));
                        return Ok(AppRunControl::Continue);
                    }
                    let turn_id = self
                        .active_turn_id_for_thread(thread_id)
                        .await
                        .unwrap_or_default();
                    match app_server.turn_interrupt(thread_id, turn_id).await {
                        Ok(()) => {
                            self.app_event_tx
                                .send(AppEvent::Exit(ExitMode::ShutdownAfterInterrupt));
                        }
                        Err(error) => {
                            self.chat_widget
                                .add_error_message(format!("Failed to interrupt task: {error}"));
                        }
                    }
                }
            },
            AppEvent::Logout => match app_server.logout_account().await {
                Ok(()) => {
                    self.show_shutdown_feedback(tui)?;
                    return Ok(self
                        .handle_exit_mode(app_server, ExitMode::ShutdownFirst)
                        .await);
                }
                Err(err) => {
                    tracing::error!("failed to logout: {err}");
                    self.chat_widget
                        .add_error_message(format!("Logout failed: {err}"));
                }
            },
            AppEvent::FatalExitRequest(message) => {
                return Ok(AppRunControl::Exit(ExitReason::Fatal(message)));
            }
            AppEvent::CodexOp(op) => {
                if let AppCommand::OverrideTurnContext {
                    cwd,
                    approval_policy,
                    approvals_reviewer,
                    permission_profile,
                    active_permission_profile,
                    windows_sandbox_level,
                    ..
                } = &op
                    && (cwd.is_some()
                        || approval_policy.is_some()
                        || approvals_reviewer.is_some()
                        || permission_profile.is_some()
                        || active_permission_profile.is_some()
                        || windows_sandbox_level.is_some())
                    && self.reject_pending_permission_change()
                {
                    return Ok(AppRunControl::Continue);
                }
                let is_user_turn = matches!(&op, AppCommand::UserTurn { .. });
                if is_user_turn {
                    let screen_size = tui.terminal.last_known_screen_size;
                    self.handle_draw_pre_render(tui, screen_size)?;
                    if self.transcript_reflow.has_pending_reflow() {
                        self.transcript_reflow.schedule_immediate();
                        self.maybe_run_resize_reflow(tui, screen_size)?;
                    }
                    self.chat_widget.pre_draw_tick();
                    self.render_chat_widget_frame(tui, screen_size)?;
                }
                self.chat_widget.prepare_local_op_submission(&op);
                if let Err(err) = self.submit_active_thread_op(app_server, op).await {
                    if self.recover_transport_error(&err) {
                        return Ok(AppRunControl::Continue);
                    }
                    let unsupported_permissions = err
                        .downcast_ref::<UnsupportedLegacyPermissionProfile>()
                        .is_some();
                    if unsupported_permissions {
                        self.chat_widget
                            .set_queue_autosend_suppressed(/*suppressed*/ true);
                    }
                    let handled = is_user_turn
                        && (matches!(
                            err.downcast_ref::<TypedRequestError>(),
                            Some(TypedRequestError::Server { method, .. })
                                if method == "turn/start"
                        ) || unsupported_permissions)
                        && self
                            .chat_widget
                            .handle_turn_start_rejection(format!("Failed to start turn: {err:#}"));
                    if !handled {
                        return Err(err);
                    }
                    tracing::error!(error = ?err, "failed to start turn through app server");
                }
            }
            AppEvent::AppendMessageHistoryEntry { thread_id, text } => {
                self.append_message_history_entry(thread_id, text);
            }
            AppEvent::SyncThreadGitBranch {
                thread_id,
                branch,
                cwd: _cwd,
            } => {
                if let Err(err) = app_server
                    .thread_metadata_update_branch(thread_id, branch)
                    .await
                {
                    tracing::warn!("failed to sync thread git branch from directive: {err}");
                }
            }
            AppEvent::LookupMessageHistoryEntry {
                thread_id,
                offset,
                log_id,
            } => {
                self.lookup_message_history_entry(thread_id, offset, log_id)
                    .await?;
            }
            AppEvent::LookupMessageHistoryBatch {
                thread_id,
                cursor,
                log_id,
            } => {
                self.lookup_message_history_batch(thread_id, cursor, log_id)
                    .await?;
            }
            AppEvent::ApproveRecentAutoReviewDenial { thread_id, id } => {
                self.chat_widget
                    .approve_recent_auto_review_denial(thread_id, id);
            }
            AppEvent::SubmitThreadOp { thread_id, op } => {
                self.submit_thread_op(app_server, thread_id, op).await?;
            }
            AppEvent::ThreadHistoryEntryResponse { thread_id, event } => {
                self.enqueue_thread_history_entry_response(thread_id, event)
                    .await?;
            }
            AppEvent::ToggleDiffPanel => self.toggle_diff_panel(tui),
            AppEvent::RefreshDiffPanel => self.refresh_diff_panel(),
            AppEvent::DiffResult {
                cwd,
                panel_generation,
                result,
            } => self.handle_diff_result(tui, cwd, panel_generation, result),
            AppEvent::OpenUrlInBrowser { url } => {
                self.open_url_in_browser(url);
            }
            AppEvent::FetchHooksList { cwd } => {
                self.fetch_hooks_list(app_server, cwd);
            }
            AppEvent::HooksLoaded { cwd, result } => {
                self.chat_widget.on_hooks_loaded(cwd, result);
            }
            AppEvent::FetchMcpInventory { detail, thread_id } => {
                self.fetch_mcp_inventory(app_server, detail, thread_id);
            }
            AppEvent::McpInventoryLoaded {
                result,
                detail,
                thread_id,
            } => {
                self.handle_mcp_inventory_result(result, detail, thread_id);
            }
            AppEvent::SkillsListLoaded { result, .. } => {
                self.handle_skills_list_result(
                    result.map_err(|err| color_eyre::eyre::eyre!(err)),
                    "failed to load skills on startup",
                );
                self.skill_load_warnings.startup_complete = true;
            }
            AppEvent::StartFileSearch(query) => {
                self.file_search.on_user_query(query.clone());
                if let Some(thread_id) = self.active_thread_id
                    && app_server.task_tools_available(thread_id)
                    && self.config.features.enabled(Feature::MentionsV2)
                {
                    let cwd = self
                        .thread_cwd(thread_id)
                        .await
                        .map(|cwd| cwd.to_path_buf())
                        .or_else(|| {
                            app_server
                                .remote_cwd_override()
                                .map(std::path::Path::to_path_buf)
                        })
                        .unwrap_or_else(|| self.config.cwd.to_path_buf());
                    crate::task_mentions::spawn_search(
                        app_server.request_handle(),
                        query,
                        thread_id,
                        cwd,
                        app_server.task_search_generation(),
                        self.app_event_tx.clone(),
                    );
                }
            }
            AppEvent::FileSearchResult { query, matches } => {
                self.chat_widget.apply_file_search_result(query, matches);
            }
            AppEvent::TaskSearchResult {
                thread_id,
                query,
                matches,
            } => {
                if self.active_thread_id == Some(thread_id)
                    && app_server.task_tools_available(thread_id)
                {
                    self.chat_widget.on_task_search_result(&query, matches);
                }
            }
            AppEvent::RefreshRateLimits { origin } => {
                self.refresh_rate_limits(app_server, origin);
            }
            AppEvent::RefreshTokenActivity { request_id } => {
                self.refresh_token_activity(app_server, request_id);
            }
            AppEvent::RefreshThreadUsage {
                thread_id,
                request_id,
            } => {
                self.refresh_thread_usage(app_server, thread_id, request_id);
            }
            AppEvent::RefreshStatusLineWorkspaceHeadline { request_id } => {
                self.refresh_status_line_workspace_headline(app_server, request_id);
            }
            AppEvent::OpenThreadGoalMenu { thread_id } => {
                self.open_thread_goal_menu(app_server, thread_id).await;
            }
            AppEvent::OpenThreadGoalEditor { thread_id } => {
                self.open_thread_goal_editor(app_server, thread_id).await;
            }
            AppEvent::SetThreadGoalDraft {
                thread_id,
                draft,
                mode,
            } => {
                self.set_thread_goal_draft(app_server, thread_id, draft, mode)
                    .await;
            }
            AppEvent::SetThreadGoalStatus { thread_id, status } => {
                self.set_thread_goal_status(app_server, thread_id, status)
                    .await;
            }
            AppEvent::ClearThreadGoal { thread_id } => {
                self.clear_thread_goal(app_server, thread_id).await;
            }
            AppEvent::SendAddCreditsNudgeEmail { credit_type } => {
                if let Some(request_id) = self
                    .chat_widget
                    .start_add_credits_nudge_email_request(credit_type)
                {
                    self.send_add_credits_nudge_email(app_server, request_id, credit_type);
                }
            }
            AppEvent::AddCreditsNudgeEmailFinished { request_id, result } => {
                self.chat_widget
                    .finish_add_credits_nudge_email_request(request_id, result);
            }
            AppEvent::RateLimitsLoaded {
                request_id,
                origin,
                hard_stop_generation,
                result,
            } => {
                let accepted = match self.rate_limit_refresh_state.finish(
                    request_id,
                    hard_stop_generation,
                    self.rate_limit_hard_stop_generation,
                    if result.is_ok() {
                        RateLimitReadStatus::Succeeded
                    } else {
                        RateLimitReadStatus::Failed
                    },
                ) {
                    RateLimitRefreshOutcome::Apply => true,
                    RateLimitRefreshOutcome::Ignore => false,
                    RateLimitRefreshOutcome::RefreshRecovery => {
                        // Start in this account's event turn; a queued refresh could cross an account change.
                        self.refresh_rate_limits(app_server, RateLimitRefreshOrigin::Recovery);
                        false
                    }
                };
                match result {
                    Ok(response) => {
                        let rate_limit_reset_credits = response.rate_limit_reset_credits.clone();
                        let snapshots = if accepted {
                            app_server_rate_limit_snapshots(response)
                        } else {
                            Vec::new()
                        };
                        match origin {
                            RateLimitRefreshOrigin::Recovery | RateLimitRefreshOrigin::Periodic => {
                                for snapshot in snapshots {
                                    self.chat_widget.on_rate_limit_snapshot(Some(snapshot));
                                }
                            }
                            RateLimitRefreshOrigin::StartupPrefetch {
                                reset_hint_request_id,
                            } => {
                                if self.chat_widget.finish_rate_limit_reset_hint_refresh(
                                reset_hint_request_id,
                                snapshots,
                                rate_limit_reset_credits.ok_or_else(|| {
                                    "account/rateLimits/read response did not include rateLimitResetCredits"
                                        .to_string()
                                }),
                            ) {
                                self.insert_pending_usage_output_if_ready(tui);
                            }
                                tui.frame_requester().schedule_frame();
                            }
                            RateLimitRefreshOrigin::ResetConsume { request_id } => {
                                self.chat_widget.finish_post_consume_reset_credits_refresh(
                                request_id,
                                snapshots,
                                rate_limit_reset_credits.ok_or_else(|| {
                                    "account/rateLimits/read response did not include rateLimitResetCredits"
                                        .to_string()
                                }),
                            );
                                tui.frame_requester().schedule_frame();
                            }
                            RateLimitRefreshOrigin::StatusCommand { request_id } => {
                                self.chat_widget
                                    .finish_status_rate_limit_refresh(request_id, snapshots);
                            }
                            RateLimitRefreshOrigin::UsageMenu { request_id } => {
                                self.chat_widget.finish_usage_menu_rate_limit_refresh(
                                request_id,
                                snapshots,
                                rate_limit_reset_credits.ok_or_else(|| {
                                    "account/rateLimits/read response did not include rateLimitResetCredits"
                                    .to_string()
                                }),
                            );
                            }
                            RateLimitRefreshOrigin::ResetPicker { request_id } => {
                                self.chat_widget.finish_rate_limit_reset_credits_refresh(
                                request_id,
                                snapshots,
                                rate_limit_reset_credits.ok_or_else(|| {
                                    "account/rateLimits/read response did not include rateLimitResetCredits"
                                        .to_string()
                                }),
                            );
                            }
                        }
                    }
                    Err(err) => {
                        // A failed read is not authoritative recovery. Keep the last valid banner.
                        tracing::warn!("account/rateLimits/read failed during TUI refresh: {err}");
                        match origin {
                            RateLimitRefreshOrigin::Recovery | RateLimitRefreshOrigin::Periodic => {
                                // Re-evaluate snapshot age even when the backend cannot refresh it.
                                // This updates display freshness without authorizing model recovery.
                                self.chat_widget.refresh_status_surfaces();
                            }
                            RateLimitRefreshOrigin::StartupPrefetch {
                                reset_hint_request_id,
                            } => {
                                self.chat_widget.finish_rate_limit_reset_hint_refresh(
                                    reset_hint_request_id,
                                    Vec::new(),
                                    Err(err),
                                );
                            }
                            RateLimitRefreshOrigin::ResetConsume { request_id } => {
                                self.chat_widget.finish_post_consume_reset_credits_refresh(
                                    request_id,
                                    Vec::new(),
                                    Err(err),
                                );
                            }
                            RateLimitRefreshOrigin::StatusCommand { request_id } => {
                                self.chat_widget
                                    .finish_status_rate_limit_refresh(request_id, Vec::new());
                            }
                            RateLimitRefreshOrigin::UsageMenu { request_id } => {
                                self.chat_widget.finish_usage_menu_rate_limit_refresh(
                                    request_id,
                                    Vec::new(),
                                    Err(err),
                                );
                            }
                            RateLimitRefreshOrigin::ResetPicker { request_id } => {
                                self.chat_widget.finish_rate_limit_reset_credits_refresh(
                                    request_id,
                                    Vec::new(),
                                    Err(err),
                                );
                            }
                        }
                    }
                }
                if (accepted
                    || matches!(
                        origin,
                        RateLimitRefreshOrigin::Recovery
                            | RateLimitRefreshOrigin::ResetConsume { .. }
                    ))
                    && !self.rate_limit_refresh_state.has_pending_recovery()
                {
                    self.chat_widget.finish_rate_limit_recovery();
                }
            }
            AppEvent::OpenTokenActivity => {
                self.chat_widget
                    .add_token_activity_output(crate::chatwidget::TokenActivityView::Daily);
            }
            AppEvent::OpenRateLimitResetCredits => {
                let request_id = self.chat_widget.show_rate_limit_reset_loading_popup();
                self.refresh_rate_limits(
                    app_server,
                    RateLimitRefreshOrigin::ResetPicker { request_id },
                );
            }
            AppEvent::OpenRateLimitResetConfirmation {
                picker_request_id,
                confirmation_gate,
                credit_id,
                reset_title,
                reset_detail,
                reset_description,
            } => {
                self.chat_widget.show_rate_limit_reset_confirmation(
                    picker_request_id,
                    confirmation_gate,
                    credit_id,
                    reset_title,
                    reset_detail,
                    reset_description,
                );
            }
            AppEvent::ConsumeRateLimitResetCredit {
                idempotency_key,
                credit_id,
            } => {
                if let Some(request_id) = self
                    .chat_widget
                    .start_rate_limit_reset_consumption(&idempotency_key)
                {
                    self.consume_rate_limit_reset_credit(
                        app_server,
                        request_id,
                        idempotency_key,
                        credit_id,
                    );
                }
            }
            AppEvent::RateLimitResetCreditConsumed {
                request_id,
                idempotency_key,
                credit_id,
                result,
            } => {
                if let Err(err) = &result {
                    tracing::warn!(
                        "account/rateLimitResetCredit/consume failed during TUI request: {err}"
                    );
                }
                if self.chat_widget.finish_rate_limit_reset_consume(
                    request_id,
                    idempotency_key,
                    credit_id,
                    result,
                ) {
                    // Reads started before redemption must not restore the pre-reset banner.
                    self.rate_limit_hard_stop_generation =
                        self.rate_limit_hard_stop_generation.wrapping_add(1);
                    self.rate_limit_refresh_state.invalidate_recovery();
                    self.refresh_rate_limits(
                        app_server,
                        RateLimitRefreshOrigin::ResetConsume { request_id },
                    );
                }
            }
            AppEvent::TokenActivityLoaded { request_id, result } => {
                if let Err(err) = &result {
                    tracing::warn!("account/usage/read failed during TUI refresh: {err}");
                }
                if self
                    .chat_widget
                    .finish_token_activity_refresh(request_id, result)
                {
                    // Commit synchronously so an already queued /clear cannot overtake this card.
                    // Do not route through ChatWidget::add_to_history: /usage may complete during
                    // active work, and flushing an in-progress tool cell would corrupt its lifecycle.
                    // If an answer stream is active, keep the settled card transient until its
                    // provisional transcript cells have been consolidated.
                    self.insert_pending_usage_output_if_ready(tui);
                }
            }
            AppEvent::ThreadUsageLoaded {
                thread_id,
                request_id,
                result,
            } => {
                self.finish_thread_usage_refresh(tui, thread_id, request_id, result)?;
            }
            AppEvent::CommitPendingUsageOutput => {
                self.insert_pending_usage_output_if_ready(tui);
            }
            AppEvent::CommitPendingUsageOutputAfterStreamShutdown => {
                self.insert_pending_usage_output_after_stream_shutdown(tui);
            }
            AppEvent::UpdateReasoningEffort(effort) => {
                self.on_update_reasoning_effort(effort.clone());
                self.sync_active_thread_reasoning_setting(app_server, effort)
                    .await;
            }
            AppEvent::PersistReasoningEffort(effort) => {
                self.persist_reasoning_effort(app_server.request_handle(), effort)
                    .await;
            }
            AppEvent::UpdateModel(ref model) | AppEvent::SelectModel(ref model) => {
                if self
                    .active_thread_model_setting_update_params(model.clone())
                    .is_some_and(|params| params.permissions.is_some())
                    && self.reject_pending_permission_change()
                {
                    return Ok(AppRunControl::Continue);
                }
                let model_changed = self.chat_widget.current_model() != model
                    || self.chat_widget.current_collaboration_mode().model() != model;
                if model_changed {
                    self.chat_widget.set_model(model);
                    self.sync_active_thread_model_setting(app_server, model.clone())
                        .await;
                    self.sync_active_thread_service_tier_to_cached_session()
                        .await;
                }
                if matches!(event, AppEvent::SelectModel(_))
                    && let Err(err) = self
                        .persist_model_defaults(
                            app_server.request_handle(),
                            vec![crate::config_update::replace_config_value(
                                "model",
                                serde_json::json!(model),
                            )],
                            "default model",
                        )
                        .await
                {
                    let error = format_config_error(&err);
                    tracing::error!(error = %error, "failed to persist model selection");
                    self.chat_widget
                        .add_error_message(format!("Failed to save default model: {error}"));
                }
            }
            AppEvent::UpdateModelProvider(model_provider) => {
                self.sync_active_thread_provider_setting(app_server, model_provider)
                    .await;
            }
            AppEvent::UpdatePersonality(personality) => {
                self.on_update_personality(personality);
                self.sync_active_thread_personality_setting(app_server, personality)
                    .await;
            }
            AppEvent::SettingsSelectionClosed => {
                self.app_event_tx.send(AppEvent::SettingsSelectionSettled);
            }
            AppEvent::SettingsSelectionSettled => {
                if self.chat_widget.no_modal_or_popup_active()
                    && !self.chat_widget.thread_id().is_some_and(|thread_id| {
                        self.pending_server_profiles.contains_key(&thread_id)
                    })
                {
                    let config = self.chat_widget.config_ref();
                    let permissions_override = Self::turn_permissions_override_from_config(
                        config,
                        config.permissions.active_permission_profile().as_ref(),
                        self.runtime_permission_profile_override
                            .as_ref()
                            .and_then(RuntimePermissionProfileOverride::turn_permission_profile),
                    );
                    if turn_permissions_overrides(permissions_override, config.cwd.as_path())
                        .is_ok()
                    {
                        self.chat_widget
                            .set_queue_autosend_suppressed(/*suppressed*/ false);
                        self.chat_widget.maybe_send_next_queued_input();
                    }
                }
            }
            AppEvent::FetchPermissionProfiles {
                request_id,
                thread_cwd,
            } => {
                if self
                    .chat_widget
                    .permission_popup_request_is_current(request_id)
                {
                    crate::permission_discovery::fetch(
                        app_server,
                        request_id,
                        self.chat_widget.config_ref(),
                        thread_cwd.as_deref(),
                        self.app_event_tx.clone(),
                    );
                }
            }
            AppEvent::PermissionProfilesLoaded { request_id, result } => {
                self.chat_widget
                    .on_permission_profiles_loaded(request_id, result);
            }
            AppEvent::FetchModels { request_id } => {
                if self.chat_widget.model_popup_request_is_current(request_id) {
                    app_server.fetch_models(request_id, self.app_event_tx.clone());
                }
            }
            AppEvent::ModelsLoaded { request_id, result } => {
                if self.chat_widget.on_models_loaded(request_id, result) {
                    self.model_catalog = self.chat_widget.model_catalog();
                    app_server.set_available_models(self.model_catalog.try_list_models()?);
                    self.sync_active_thread_service_tier_to_cached_session()
                        .await;
                }
            }
            AppEvent::ApplyAdvancedReasoning { model, effort } => {
                if self
                    .active_thread_model_setting_update_params(model.clone())
                    .is_some_and(|params| params.permissions.is_some())
                    && self.reject_pending_permission_change()
                {
                    return Ok(AppRunControl::Continue);
                }
                let model_changed = self.chat_widget.current_model() != model
                    || self.chat_widget.current_collaboration_mode().model() != model;
                let default_effort =
                    self.on_apply_advanced_reasoning(model.as_str(), effort.clone());
                if model_changed {
                    self.sync_active_thread_model_setting(app_server, model.clone())
                        .await;
                } else if let Some(mut params) =
                    self.active_thread_reasoning_setting_update_params(Some(effort.clone()))
                {
                    params.collaboration_mode =
                        Some(self.chat_widget.effective_collaboration_mode());
                    self.send_thread_settings_update(app_server, params).await;
                }
                self.sync_active_thread_service_tier_to_cached_session()
                    .await;

                if default_effort.is_some() {
                    self.persist_reasoning_effort(app_server.request_handle(), default_effort)
                        .await;
                }
            }
            AppEvent::OpenPlanReasoningScopePrompt { model, effort } => {
                if self.chat_widget.current_model() == model {
                    self.chat_widget.open_plan_reasoning_scope_prompt(effort);
                }
            }
            AppEvent::OpenAllModelsPopup => {
                self.chat_widget.open_all_models_popup();
            }
            AppEvent::OpenWorldWritableWarningConfirmation {
                preset,
                profile_selection,
                sample_paths,
                extra_count,
                failed_scan,
            } => {
                self.chat_widget.open_world_writable_warning_confirmation(
                    preset,
                    profile_selection,
                    sample_paths,
                    extra_count,
                    failed_scan,
                );
            }
            AppEvent::StartupWorldWritableScanCompleted => {
                self.windows_sandbox.startup_world_writable_scan_pending = false;
            }
            AppEvent::LaunchExternalEditor => {
                if self.chat_widget.external_editor_state() == ExternalEditorState::Active {
                    self.launch_external_editor(tui).await;
                }
            }
            AppEvent::OpenWindowsSandboxEnablePrompt {
                preset,
                profile_selection,
            } => {
                self.chat_widget
                    .open_windows_sandbox_enable_prompt(preset, profile_selection);
            }
            AppEvent::OpenWindowsSandboxFallbackPrompt {
                preset,
                profile_selection,
            } => {
                self.session_telemetry.counter(
                    "codex.windows_sandbox.fallback_prompt_shown",
                    /*inc*/ 1,
                    &[],
                );
                self.chat_widget.clear_windows_sandbox_setup_status();
                if let Some(started_at) = self.windows_sandbox.setup_started_at.take() {
                    self.session_telemetry.record_duration(
                        "codex.windows_sandbox.elevated_setup_duration_ms",
                        started_at.elapsed(),
                        &[("result", "failure")],
                    );
                }
                self.chat_widget
                    .open_windows_sandbox_fallback_prompt(preset, profile_selection);
            }
            AppEvent::BeginWindowsSandboxElevatedSetup {
                preset,
                profile_selection,
            } => {
                #[cfg(any(target_os = "windows", test))]
                if !self.chat_widget.windows_sandbox_mode_allowed(
                    codex_config::types::WindowsSandboxModeToml::Elevated,
                ) {
                    tracing::warn!(
                        "refusing to set up elevated Windows sandbox mode disallowed by requirements"
                    );
                    self.chat_widget.add_info_message(
                        "That Windows sandbox option is disallowed by requirements.".to_string(),
                        /*hint*/ None,
                    );
                    return Ok(AppRunControl::Continue);
                }
                #[cfg(target_os = "windows")]
                {
                    let setup_permissions = match self
                        .windows_setup_permissions(&preset, profile_selection.as_ref())
                        .await
                    {
                        Ok(setup_permissions) => setup_permissions,
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                "failed to resolve permission profile for elevated Windows sandbox setup"
                            );
                            self.chat_widget.add_error_message(format!(
                                "Failed to prepare Windows sandbox for the selected permission profile: {err}"
                            ));
                            return Ok(AppRunControl::Continue);
                        }
                    };
                    let permission_profile = setup_permissions.permission_profile;
                    let workspace_roots = setup_permissions.workspace_roots;
                    let command_cwd = self.config.cwd.clone();
                    let env_map: std::collections::HashMap<String, String> =
                        std::env::vars().collect();
                    let codex_home = self.config.codex_home.clone();
                    let tx = self.app_event_tx.clone();

                    self.chat_widget.show_windows_sandbox_setup_status();
                    self.windows_sandbox.setup_started_at = Some(Instant::now());
                    let session_telemetry = self.session_telemetry.clone();
                    tokio::task::spawn_blocking(move || {
                        let result = crate::windows_sandbox::prepare_elevated_sandbox(
                            &permission_profile,
                            workspace_roots.as_slice(),
                            command_cwd.as_path(),
                            &env_map,
                            codex_home.as_path(),
                        );
                        let event = match result {
                            Ok(()) => {
                                session_telemetry.counter(
                                    "codex.windows_sandbox.elevated_setup_success",
                                    /*inc*/ 1,
                                    &[],
                                );
                                AppEvent::EnableWindowsSandboxForAgentMode {
                                    preset: preset.clone(),
                                    mode: WindowsSandboxEnableMode::Elevated,
                                    profile_selection: profile_selection.clone(),
                                }
                            }
                            Err(err) => {
                                let mut code_tag: Option<String> = None;
                                let mut message_tag: Option<String> = None;
                                if let Some((code, message)) =
                                    crate::windows_sandbox::elevated_setup_failure_details(&err)
                                {
                                    code_tag = Some(code);
                                    message_tag = Some(message);
                                }
                                let mut tags: Vec<(&str, &str)> = Vec::new();
                                if let Some(code) = code_tag.as_deref() {
                                    tags.push(("code", code));
                                }
                                if let Some(message) = message_tag.as_deref() {
                                    tags.push(("message", message));
                                }
                                session_telemetry.counter(
                                    crate::windows_sandbox::elevated_setup_failure_metric_name(
                                        &err,
                                    ),
                                    /*inc*/ 1,
                                    &tags,
                                );
                                tracing::error!(
                                    error = %err,
                                    "failed to run elevated Windows sandbox setup"
                                );
                                AppEvent::OpenWindowsSandboxFallbackPrompt {
                                    preset,
                                    profile_selection,
                                }
                            }
                        };
                        tx.send(event);
                    });
                }
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = (preset, profile_selection);
                }
            }
            AppEvent::BeginWindowsSandboxLegacySetup {
                preset,
                profile_selection,
            } => {
                #[cfg(any(target_os = "windows", test))]
                if !self.chat_widget.windows_sandbox_mode_allowed(
                    codex_config::types::WindowsSandboxModeToml::Unelevated,
                ) {
                    tracing::warn!(
                        "refusing to set up unelevated Windows sandbox mode disallowed by requirements"
                    );
                    self.chat_widget.add_info_message(
                        "That Windows sandbox option is disallowed by requirements.".to_string(),
                        /*hint*/ None,
                    );
                    return Ok(AppRunControl::Continue);
                }
                #[cfg(target_os = "windows")]
                {
                    let setup_permissions = match self
                        .windows_setup_permissions(&preset, profile_selection.as_ref())
                        .await
                    {
                        Ok(setup_permissions) => setup_permissions,
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                "failed to resolve permission profile for legacy Windows sandbox setup"
                            );
                            self.chat_widget.add_error_message(format!(
                                "Failed to prepare Windows sandbox for the selected permission profile: {err}"
                            ));
                            return Ok(AppRunControl::Continue);
                        }
                    };
                    let permission_profile = setup_permissions.permission_profile;
                    let workspace_roots = setup_permissions.workspace_roots;
                    let command_cwd = self.config.cwd.clone();
                    let env_map: std::collections::HashMap<String, String> =
                        std::env::vars().collect();
                    let codex_home = self.config.codex_home.clone();
                    let tx = self.app_event_tx.clone();
                    let session_telemetry = self.session_telemetry.clone();

                    self.chat_widget.show_windows_sandbox_setup_status();
                    tokio::task::spawn_blocking(move || {
                        if let Err(err) =
                            codex_windows_sandbox::run_windows_sandbox_legacy_preflight(
                                &permission_profile,
                                workspace_roots.as_slice(),
                                codex_home.as_path(),
                                command_cwd.as_path(),
                                &env_map,
                            )
                        {
                            session_telemetry.counter(
                                "codex.windows_sandbox.legacy_setup_preflight_failed",
                                /*inc*/ 1,
                                &[],
                            );
                            tracing::warn!(
                                error = %err,
                                "failed to preflight non-admin Windows sandbox setup"
                            );
                        }
                        tx.send(AppEvent::EnableWindowsSandboxForAgentMode {
                            preset,
                            mode: WindowsSandboxEnableMode::Legacy,
                            profile_selection,
                        });
                    });
                }
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = (preset, profile_selection);
                }
            }
            AppEvent::BeginWindowsSandboxGrantReadRoot { path } => {
                #[cfg(target_os = "windows")]
                {
                    self.chat_widget
                        .add_to_history(history_cell::new_info_event(
                            format!("Granting sandbox read access to {path} ..."),
                            /*hint*/ None,
                        ));

                    let permission_profile = self.config.permissions.effective_permission_profile();
                    let workspace_roots = self.config.effective_workspace_roots();
                    let command_cwd = self.config.cwd.clone();
                    let env_map: std::collections::HashMap<String, String> =
                        std::env::vars().collect();
                    let codex_home = self.config.codex_home.clone();
                    let tx = self.app_event_tx.clone();

                    tokio::task::spawn_blocking(move || {
                        let requested_path = PathBuf::from(path);
                        let event = match crate::windows_sandbox::grant_read_root_non_elevated(
                            &permission_profile,
                            workspace_roots.as_slice(),
                            command_cwd.as_path(),
                            &env_map,
                            codex_home.as_path(),
                            requested_path.as_path(),
                        ) {
                            Ok(canonical_path) => AppEvent::WindowsSandboxGrantReadRootCompleted {
                                path: canonical_path,
                                error: None,
                            },
                            Err(err) => AppEvent::WindowsSandboxGrantReadRootCompleted {
                                path: requested_path,
                                error: Some(err.to_string()),
                            },
                        };
                        tx.send(event);
                    });
                }
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = path;
                }
            }
            AppEvent::WindowsSandboxGrantReadRootCompleted { path, error } => match error {
                Some(err) => {
                    self.chat_widget
                        .add_to_history(history_cell::new_error_event(format!("Error: {err}")));
                }
                None => {
                    self.chat_widget
                        .add_to_history(history_cell::new_info_event(
                            format!("Sandbox read access granted for {}", path.display()),
                            /*hint*/ None,
                        ));
                }
            },
            AppEvent::EnableWindowsSandboxForAgentMode {
                preset,
                mode,
                profile_selection,
            } => {
                #[cfg(target_os = "windows")]
                {
                    self.chat_widget.clear_windows_sandbox_setup_status();
                    if let Some(started_at) = self.windows_sandbox.setup_started_at.take() {
                        self.session_telemetry.record_duration(
                            "codex.windows_sandbox.elevated_setup_duration_ms",
                            started_at.elapsed(),
                            &[("result", "success")],
                        );
                    }
                    let selected_mode = match mode {
                        WindowsSandboxEnableMode::Elevated => WindowsSandboxModeToml::Elevated,
                        WindowsSandboxEnableMode::Legacy => WindowsSandboxModeToml::Unelevated,
                    };
                    let elevated_enabled = selected_mode == WindowsSandboxModeToml::Elevated;
                    if !self.chat_widget.windows_sandbox_mode_allowed(selected_mode) {
                        tracing::warn!(
                            ?selected_mode,
                            "refusing to persist Windows sandbox mode disallowed by requirements"
                        );
                        self.chat_widget.add_info_message(
                            "That Windows sandbox option is disallowed by requirements."
                                .to_string(),
                            /*hint*/ None,
                        );
                        return Ok(AppRunControl::Continue);
                    }
                    let edits =
                        crate::config_update::build_windows_sandbox_mode_edits(elevated_enabled);
                    match crate::config_update::write_config_batch(
                        app_server.request_handle(),
                        edits,
                    )
                    .await
                    {
                        Ok(response) if response.status == WriteStatus::OkOverridden => {
                            self.sync_windows_sandbox_after_overridden_write(app_server, &response)
                                .await;
                        }
                        Ok(_) => {
                            if elevated_enabled {
                                self.config.set_windows_sandbox_enabled(/*value*/ false);
                                self.config
                                    .set_windows_elevated_sandbox_enabled(/*value*/ true);
                            } else {
                                self.config.set_windows_sandbox_enabled(/*value*/ true);
                                self.config
                                    .set_windows_elevated_sandbox_enabled(/*value*/ false);
                            }
                            self.chat_widget.set_windows_sandbox_mode(
                                self.config.permissions.windows_sandbox_mode,
                            );
                            let windows_sandbox_level =
                                crate::windows_sandbox::level_from_config(&self.config);
                            if let Some((sample_paths, extra_count, failed_scan)) =
                                self.chat_widget.world_writable_warning_details()
                            {
                                self.app_event_tx.send(AppEvent::CodexOp(
                                    AppCommand::override_turn_context(
                                        /*cwd*/ None,
                                        /*approval_policy*/ None,
                                        /*approvals_reviewer*/ None,
                                        /*permission_profile*/ None,
                                        /*active_permission_profile*/ None,
                                        #[cfg(target_os = "windows")]
                                        Some(windows_sandbox_level),
                                        /*model*/ None,
                                        /*effort*/ None,
                                        /*summary*/ None,
                                        /*service_tier*/ None,
                                        /*collaboration_mode*/ None,
                                        /*personality*/ None,
                                    ),
                                ));
                                self.app_event_tx.send(
                                    AppEvent::OpenWorldWritableWarningConfirmation {
                                        preset: Some(preset.clone()),
                                        profile_selection: profile_selection.clone(),
                                        sample_paths,
                                        extra_count,
                                        failed_scan,
                                    },
                                );
                            } else if let Some(selection) = profile_selection {
                                self.app_event_tx.send(AppEvent::CodexOp(
                                    AppCommand::override_turn_context(
                                        /*cwd*/ None,
                                        /*approval_policy*/ None,
                                        /*approvals_reviewer*/ None,
                                        /*permission_profile*/ None,
                                        /*active_permission_profile*/ None,
                                        #[cfg(target_os = "windows")]
                                        Some(windows_sandbox_level),
                                        /*model*/ None,
                                        /*effort*/ None,
                                        /*summary*/ None,
                                        /*service_tier*/ None,
                                        /*collaboration_mode*/ None,
                                        /*personality*/ None,
                                    ),
                                ));
                                if self.apply_permission_profile_selection(selection).await {
                                    self.chat_widget.submit_initial_user_message_if_pending();
                                }
                                self.chat_widget.add_plain_history_lines(vec![
                                    Line::from(vec!["• ".dim(), "Sandbox ready".into()]),
                                    Line::from(vec![
                                        "  ".into(),
                                        "Codex can now safely edit files and execute commands in your computer"
                                            .dark_gray(),
                                    ]),
                                ]);
                            } else {
                                self.app_event_tx.send(AppEvent::CodexOp(
                                    AppCommand::override_turn_context(
                                        /*cwd*/ None,
                                        Some(AskForApproval::from(preset.approval)),
                                        Some(self.config.approvals_reviewer),
                                        Some(preset.permission_profile.clone()),
                                        Some(preset.active_permission_profile.clone()),
                                        #[cfg(target_os = "windows")]
                                        Some(windows_sandbox_level),
                                        /*model*/ None,
                                        /*effort*/ None,
                                        /*summary*/ None,
                                        /*service_tier*/ None,
                                        /*collaboration_mode*/ None,
                                        /*personality*/ None,
                                    ),
                                ));
                                self.app_event_tx.send(AppEvent::UpdateAskForApprovalPolicy(
                                    AskForApproval::from(preset.approval),
                                ));
                                self.app_event_tx
                                    .send(AppEvent::UpdateActivePermissionProfile(
                                        preset.active_permission_profile.clone(),
                                    ));
                                self.chat_widget.add_plain_history_lines(vec![
                                    Line::from(vec!["• ".dim(), "Sandbox ready".into()]),
                                    Line::from(vec![
                                        "  ".into(),
                                        "Codex can now safely edit files and execute commands in your computer"
                                            .dark_gray(),
                                    ]),
                                ]);
                            }
                        }
                        Err(err) => {
                            tracing::error!(
                                error = %err,
                                "failed to enable Windows sandbox feature"
                            );
                            self.chat_widget.add_error_message(format!(
                                "Failed to enable the Windows sandbox feature: {err}"
                            ));
                        }
                    }
                }
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = (preset, mode, profile_selection);
                }
            }
            AppEvent::PersistModelSelection { model, effort } => {
                match self
                    .persist_model_defaults(
                        app_server.request_handle(),
                        crate::config_update::build_model_selection_edits(
                            model.as_str(),
                            effort.as_ref(),
                        ),
                        "default model and reasoning effort",
                    )
                    .await
                {
                    Ok(()) => {
                        let effort_label = effort
                            .as_ref()
                            .map(std::string::ToString::to_string)
                            .unwrap_or_else(|| "default".to_string());
                        tracing::info!("Selected model: {model}, Selected effort: {effort_label}");
                    }
                    Err(err) => {
                        let error = format_config_error(&err);
                        tracing::error!(
                            error = %error,
                            "failed to persist model selection"
                        );
                        self.chat_widget
                            .add_error_message(format!("Failed to save default model: {error}"));
                    }
                }
            }
            AppEvent::PersistPersonalitySelection { personality } => {
                match crate::config_update::write_config_batch(
                    app_server.request_handle(),
                    vec![crate::config_update::replace_config_value(
                        "personality",
                        serde_json::json!(personality.to_string()),
                    )],
                )
                .await
                {
                    Ok(_) => {
                        let label = Self::personality_label(personality);
                        let message = format!("Personality set to {label}");
                        self.chat_widget.add_info_message(message, /*hint*/ None);
                    }
                    Err(err) => {
                        tracing::error!(
                            error = %err,
                            "failed to persist personality selection"
                        );
                        self.chat_widget.add_error_message(format!(
                            "Failed to save default personality: {err}"
                        ));
                    }
                }
            }
            AppEvent::OpenConfigSubmenu(id) => {
                self.chat_widget.handle_config_submenu_selected(id);
            }
            AppEvent::PersistConfigSetting(update) => {
                use crate::bottom_pane::ConfigSettingUpdate;
                let edit = match &update {
                    ConfigSettingUpdate::Animations(enabled) => {
                        crate::config_update::replace_config_value(
                            "tui.animations",
                            serde_json::json!(enabled),
                        )
                    }
                    ConfigSettingUpdate::VimModeDefault(enabled) => {
                        crate::config_update::replace_config_value(
                            "tui.vim_mode_default",
                            serde_json::json!(enabled),
                        )
                    }
                    ConfigSettingUpdate::ShowTooltips(enabled) => {
                        crate::config_update::replace_config_value(
                            "tui.show_tooltips",
                            serde_json::json!(enabled),
                        )
                    }
                    ConfigSettingUpdate::ApprovalBell(enabled) => {
                        crate::config_update::replace_config_value(
                            "tui.approval_bell",
                            serde_json::json!(enabled),
                        )
                    }
                    ConfigSettingUpdate::ApprovalNativeNotifications(enabled) => {
                        crate::config_update::replace_config_value(
                            "tui.approval_native_notifications",
                            serde_json::json!(enabled),
                        )
                    }
                    ConfigSettingUpdate::AutoRecap(enabled) => {
                        crate::config_update::replace_config_value(
                            "tui.auto_recap",
                            serde_json::json!(enabled),
                        )
                    }
                    ConfigSettingUpdate::AutoResumeOnUsageLimit(enabled) => {
                        crate::config_update::replace_config_value(
                            "tui.auto_resume_on_usage_limit",
                            serde_json::json!(enabled),
                        )
                    }
                    ConfigSettingUpdate::StatusLineColors(enabled) => {
                        crate::config_update::replace_config_value(
                            "tui.status_line_use_colors",
                            serde_json::json!(enabled),
                        )
                    }
                    ConfigSettingUpdate::AlternateScreen(mode) => {
                        let mode_str = match mode {
                            codex_config::types::AltScreenMode::Auto => "auto",
                            codex_config::types::AltScreenMode::Always => "always",
                            codex_config::types::AltScreenMode::Never => "never",
                        };
                        crate::config_update::replace_config_value(
                            "tui.alternate_screen",
                            serde_json::json!(mode_str),
                        )
                    }
                };
                match crate::config_update::write_config_batch(
                    app_server.request_handle(),
                    vec![edit],
                )
                .await
                {
                    Ok(_) => {
                        match &update {
                            ConfigSettingUpdate::Animations(enabled) => {
                                self.local_settings.tui.animations = *enabled;
                                self.config.animations = *enabled;
                            }
                            ConfigSettingUpdate::VimModeDefault(enabled) => {
                                self.local_settings.tui.vim_mode_default = *enabled;
                                self.config.tui_vim_mode_default = *enabled;
                            }
                            ConfigSettingUpdate::ShowTooltips(enabled) => {
                                self.local_settings.tui.show_tooltips = *enabled;
                                self.config.show_tooltips = *enabled;
                            }
                            ConfigSettingUpdate::ApprovalBell(enabled) => {
                                self.local_settings.tui.notification_settings.approval_bell =
                                    *enabled;
                                self.config.tui_notifications.approval_bell = *enabled;
                            }
                            ConfigSettingUpdate::ApprovalNativeNotifications(enabled) => {
                                self.local_settings
                                    .tui
                                    .notification_settings
                                    .approval_native_notifications = *enabled;
                                self.config.tui_notifications.approval_native_notifications =
                                    *enabled;
                            }
                            ConfigSettingUpdate::AutoRecap(enabled) => {
                                self.local_settings.tui.auto_recap = *enabled;
                                self.config.tui_auto_recap = *enabled;
                            }
                            ConfigSettingUpdate::AutoResumeOnUsageLimit(enabled) => {
                                self.local_settings.tui.auto_resume_on_usage_limit = *enabled;
                                self.config.tui_auto_resume_on_usage_limit = *enabled;
                            }
                            ConfigSettingUpdate::StatusLineColors(enabled) => {
                                self.local_settings.tui.status_line_use_colors = *enabled;
                                self.config.tui_status_line_use_colors = *enabled;
                            }
                            ConfigSettingUpdate::AlternateScreen(mode) => {
                                self.local_settings.tui.alternate_screen = *mode;
                                self.config.tui_alternate_screen = *mode;
                                if let Err(err) = self.apply_screen_mode(tui, *mode) {
                                    self.chat_widget.add_error_message(format!(
                                        "Saved display mode, but could not switch the terminal: {err}"
                                    ));
                                }
                            }
                        }
                        self.chat_widget.apply_config_setting_update(&update);
                        self.refresh_status_line();
                        tui.frame_requester().schedule_frame();
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "failed to persist config setting");
                        self.chat_widget.restore_config_items();
                        self.chat_widget
                            .add_error_message(format!("Failed to save setting: {err}"));
                    }
                }
            }
            AppEvent::PersistModelAutoCompactLimit { model, limit } => {
                let quoted_model = serde_json::Value::String(model.clone()).to_string();
                let key_path = format!("model_auto_compact_token_limits.{quoted_model}");
                let edit = match limit {
                    Some(value) => crate::config_update::replace_config_value(
                        key_path,
                        serde_json::json!(value),
                    ),
                    None => crate::config_update::clear_config_value(key_path),
                };
                match crate::config_update::write_config_batch(
                    app_server.request_handle(),
                    vec![edit],
                )
                .await
                {
                    Ok(_) => {
                        match limit {
                            Some(value) => {
                                self.config
                                    .model_auto_compact_token_limits
                                    .insert(model.clone(), value);
                            }
                            None => {
                                self.config.model_auto_compact_token_limits.remove(&model);
                            }
                        }
                        self.chat_widget
                            .apply_model_auto_compact_limit(&model, limit);
                        let summary = match limit {
                            Some(value) if value <= 0 => {
                                format!("Auto-compact disabled for {model} (saved to config.toml).")
                            }
                            Some(value) => format!(
                                "Auto-compact for {model} set to {} tokens (saved to config.toml).",
                                crate::status::format_tokens_compact(value)
                            ),
                            None => format!(
                                "Auto-compact for {model} reset to default (saved to config.toml)."
                            ),
                        };
                        self.chat_widget.add_info_message(summary, /*hint*/ None);
                    }
                    Err(err) => {
                        tracing::error!(
                            error = %err,
                            model = %model,
                            "failed to persist model auto-compact limit"
                        );
                        self.chat_widget.add_error_message(format!(
                            "Failed to save auto-compact limit for {model}: {err}"
                        ));
                    }
                }
            }
            AppEvent::PersistServiceTierSelection { service_tier } => {
                self.refresh_status_line();
                self.config.service_tier = service_tier.clone();
                self.sync_active_thread_service_tier_to_cached_session()
                    .await;
                let edits = crate::config_update::build_service_tier_selection_edits(
                    service_tier.as_deref(),
                );
                match self
                    .persist_model_defaults(
                        app_server.request_handle(),
                        edits,
                        "default service tier",
                    )
                    .await
                {
                    Ok(()) => {
                        let message = if let Some(service_tier) = service_tier {
                            format!("Service tier set to {service_tier}")
                        } else {
                            "Service tier cleared".to_string()
                        };
                        self.chat_widget.add_info_message(message, /*hint*/ None);
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "failed to persist service tier selection");
                        self.chat_widget.add_error_message(format!(
                            "Failed to save default service tier: {err}"
                        ));
                    }
                }
            }
            AppEvent::UpdateAskForApprovalPolicy(policy) => {
                if self.reject_pending_permission_change() {
                    return Ok(AppRunControl::Continue);
                }
                let mut config = self.config.clone();
                if !self.try_set_approval_policy_on_config(
                    &mut config,
                    policy,
                    "Failed to set approval policy",
                    "failed to set approval policy on app config",
                ) {
                    return Ok(AppRunControl::Continue);
                }
                self.config = config;
                let approval_policy =
                    AskForApproval::from(self.config.permissions.approval_policy.value());
                self.runtime_approval_policy_override =
                    Some(RuntimeApprovalPolicyOverride::Explicit(approval_policy));
                self.chat_widget.set_approval_policy(approval_policy);
                self.sync_active_thread_permission_settings_to_cached_session()
                    .await;
            }
            AppEvent::UpdateActivePermissionProfile(active_permission_profile) => {
                if self.reject_pending_permission_change() {
                    return Ok(AppRunControl::Continue);
                }
                let mut config = self.config.clone();
                let Some(permission_profile) = self
                    .try_set_builtin_active_permission_profile_on_config(
                        &mut config,
                        active_permission_profile.clone(),
                        "Failed to set permission profile",
                        "failed to set active permission profile on app config",
                    )
                else {
                    return Ok(AppRunControl::Continue);
                };
                #[cfg(target_os = "windows")]
                let permission_profile_is_managed_restricted =
                    managed_filesystem_sandbox_is_restricted(&permission_profile);
                let permission_profile_for_chat = permission_profile.clone();

                self.config = config;
                if let Err(err) = self
                    .chat_widget
                    .set_permission_profile_from_session_snapshot(
                        PermissionProfileSnapshot::active(
                            permission_profile_for_chat,
                            active_permission_profile,
                        ),
                    )
                {
                    tracing::warn!(%err, "failed to set permission profile on chat config");
                    self.chat_widget
                        .add_error_message(format!("Failed to set permission profile: {err}"));
                    return Ok(AppRunControl::Continue);
                }
                self.runtime_permission_profile_override =
                    Some(RuntimePermissionProfileOverride::from_config(&self.config));
                self.sync_active_thread_permission_settings_to_cached_session()
                    .await;
                self.chat_widget.submit_initial_user_message_if_pending();

                // If a managed filesystem sandbox is active, run the Windows
                // world-writable scan.
                #[cfg(target_os = "windows")]
                {
                    // One-shot suppression if the user just confirmed continue.
                    if self.windows_sandbox.skip_world_writable_scan_once {
                        self.windows_sandbox.skip_world_writable_scan_once = false;
                        return Ok(AppRunControl::Continue);
                    }

                    let should_check = !crate::windows_sandbox::is_mxc_active(&self.config)
                        && crate::windows_sandbox::level_from_config(&self.config)
                            != WindowsSandboxLevel::Disabled
                        && permission_profile_is_managed_restricted
                        && !self.chat_widget.world_writable_warning_hidden();
                    if should_check {
                        let cwd = self.config.cwd.clone();
                        let workspace_roots = self.config.effective_workspace_roots();
                        let env_map: std::collections::HashMap<String, String> =
                            std::env::vars().collect();
                        let tx = self.app_event_tx.clone();
                        let logs_base_dir = self.config.codex_home.clone();
                        let permission_profile =
                            self.config.permissions.effective_permission_profile();
                        Self::spawn_world_writable_scan(
                            cwd,
                            workspace_roots,
                            env_map,
                            logs_base_dir,
                            permission_profile,
                            self.session_telemetry.clone(),
                            tx,
                            /*startup_scan*/ false,
                        );
                    }
                }
            }
            AppEvent::SelectPermissionProfile(selection) => {
                self.select_permission_profile(app_server, selection).await;
            }
            AppEvent::UpdateApprovalsReviewer(policy) => {
                if self.reject_pending_permission_change() {
                    return Ok(AppRunControl::Continue);
                }
                self.config.approvals_reviewer = policy;
                self.chat_widget.set_approvals_reviewer(policy);
                // Permission mode changes are session-scoped. Writing config.toml here would
                // reload every thread's user config and rebuild MCP for a local mode switch.
                self.runtime_permission_profile_override =
                    Some(RuntimePermissionProfileOverride::from_config(&self.config));
                self.sync_active_thread_permission_settings_to_cached_session()
                    .await;
            }
            AppEvent::FetchExperimentalFeatures {
                thread_id,
                response_tx,
            } => {
                self.fetch_experimental_features(app_server, thread_id, response_tx);
            }
            AppEvent::SaveExperimentalFeatures {
                thread_id,
                updates,
                response_tx,
            } => {
                self.save_experimental_features(app_server, thread_id, updates, response_tx);
            }
            AppEvent::UpdateFeatureFlags { updates } => {
                self.update_feature_flags(app_server, updates).await;
            }
            AppEvent::SkipNextWorldWritableScan => {
                self.windows_sandbox.skip_world_writable_scan_once = true;
            }
            AppEvent::UpdateWorldWritableWarningAcknowledged(ack) => {
                self.chat_widget
                    .set_world_writable_warning_acknowledged(ack);
            }
            AppEvent::UpdateRateLimitSwitchPromptHidden(hidden) => {
                self.chat_widget.set_rate_limit_switch_prompt_hidden(hidden);
            }
            AppEvent::UpdatePlanModeReasoningEffort(ref effort)
            | AppEvent::UpdateAllModesReasoningEffort(ref effort) => {
                if matches!(event, AppEvent::UpdateAllModesReasoningEffort(_)) {
                    self.on_update_reasoning_effort(effort.clone());
                }
                self.on_update_plan_mode_reasoning_effort(effort.clone());
                self.sync_active_thread_plan_mode_reasoning_setting(app_server)
                    .await;
            }
            AppEvent::PersistWorldWritableWarningAcknowledged => {
                self.local_settings.notices.hide_world_writable_warning = Some(true);
                if let Err(err) = ConfigEditsBuilder::for_config_path(
                    self.local_settings.user_config_path.as_path(),
                )
                .set_hide_world_writable_warning(/*acknowledged*/ true)
                .apply()
                .await
                {
                    tracing::error!(
                        error = %err,
                        "failed to persist world-writable warning acknowledgement"
                    );
                    self.chat_widget.add_error_message(format!(
                        "Failed to save Agent mode warning preference: {err}"
                    ));
                }
            }
            AppEvent::PersistRateLimitSwitchPromptHidden => {
                self.local_settings.notices.hide_rate_limit_model_nudge = Some(true);
                if let Err(err) = ConfigEditsBuilder::for_config_path(
                    self.local_settings.user_config_path.as_path(),
                )
                .set_hide_rate_limit_model_nudge(/*acknowledged*/ true)
                .apply()
                .await
                {
                    tracing::error!(
                        error = %err,
                        "failed to persist rate limit switch prompt preference"
                    );
                    self.chat_widget.add_error_message(format!(
                        "Failed to save rate limit reminder preference: {err}"
                    ));
                }
            }
            AppEvent::PersistPlanModeReasoningEffort(effort) => {
                let key_path = "plan_mode_reasoning_effort";
                let edit = if let Some(effort) = effort {
                    crate::config_update::replace_config_value(
                        key_path,
                        serde_json::json!(effort.to_string()),
                    )
                } else {
                    crate::config_update::clear_config_value(key_path)
                };
                if let Err(err) = self
                    .persist_model_defaults(
                        app_server.request_handle(),
                        vec![edit],
                        "Plan mode reasoning effort",
                    )
                    .await
                {
                    tracing::error!(
                        error = %err,
                        "failed to persist plan mode reasoning effort"
                    );
                    self.chat_widget.add_error_message(format!(
                        "Failed to save Plan mode reasoning effort: {err}"
                    ));
                }
            }
            AppEvent::PersistModelMigrationPromptAcknowledged {
                from_model,
                to_model,
            } => {
                if let Err(err) = ConfigEditsBuilder::for_config_path(
                    self.local_settings.user_config_path.as_path(),
                )
                .record_model_migration_seen(from_model.as_str(), to_model.as_str())
                .apply()
                .await
                {
                    tracing::error!(
                        error = %err,
                        "failed to persist model migration prompt acknowledgement"
                    );
                    self.chat_widget.add_error_message(format!(
                        "Failed to save model migration prompt preference: {err}"
                    ));
                }
            }
            AppEvent::OpenAgentsView => {
                let cached = self.chat_widget.cached_subagent_tasks();
                self.chat_widget.show_agents_view(cached, Vec::new());
                self.app_event_tx.send(AppEvent::RefreshSubagents);
            }
            AppEvent::SetUltracode { enabled } => {
                if let Some(thread_id) = self
                    .current_displayed_thread_id()
                    .or(self.primary_thread_id)
                {
                    let default = self.chat_widget.config_ref().workflows.ultracode;
                    let current = app_server
                        .ultracode_overrides
                        .entry(thread_id)
                        .or_insert(default);
                    let enabled = enabled.unwrap_or(!*current);
                    *current = enabled;
                    self.chat_widget.sync_ultracode(Some(enabled));
                    let state = if enabled { "on" } else { "off" };
                    self.chat_widget.add_info_message(
                        format!("Ultracode is {state} for this session starting next turn."),
                        /*hint*/ None,
                    );
                } else {
                    self.chat_widget.add_error_message(
                        "Wait for the thread to start before switching Ultracode.".into(),
                    );
                }
            }
            AppEvent::OpenWorkflow { id } => {
                self.chat_widget.show_workflow(id);
            }
            AppEvent::OpenTasksView { initial_tab } => {
                self.chat_widget.show_tasks_view(initial_tab);
                self.app_event_tx.send(AppEvent::RefreshBackgroundTasks);
            }
            AppEvent::ReadWorkflow { .. }
            | AppEvent::ControlWorkflow { .. }
            | AppEvent::WorkflowRead { .. }
            | AppEvent::WorkflowControlled { .. }
            | AppEvent::WorkflowsLoaded { .. } => self.handle_workflow_event(app_server, event),
            AppEvent::RefreshBackgroundTasks | AppEvent::RefreshBackgroundTerminals => {
                let terminals_only = matches!(event, AppEvent::RefreshBackgroundTerminals);
                if !terminals_only {
                    self.app_event_tx.send(AppEvent::RefreshSubagents);
                }
                if let Some(thread_id) = self
                    .current_displayed_thread_id()
                    .or(self.primary_thread_id)
                {
                    let request_handle = app_server.request_handle();
                    let shells_req_id = app_server.next_request_id();
                    let tx_shells = self.app_event_tx.clone();
                    let handle_shells = request_handle.clone();
                    tokio::spawn(async move {
                        let req =
                            codex_app_server_protocol::ClientRequest::ThreadBackgroundTerminalsList {
                                request_id: shells_req_id,
                                params: codex_app_server_protocol::ThreadBackgroundTerminalsListParams {
                                    thread_id: thread_id.to_string(),
                                    cursor: None,
                                    limit: None,
                                    include_history: Some(true),
                                },
                            };
                        let result = match tokio::time::timeout(
                            std::time::Duration::from_secs(/*secs*/ 10),
                            handle_shells.request_typed::<codex_app_server_protocol::ThreadBackgroundTerminalsListResponse>(req),
                        )
                        .await
                        {
                            Ok(Ok(resp)) => Ok(resp.data),
                            Ok(Err(err)) => Err(err.to_string()),
                            Err(_) => Err("Timed out listing background terminals".to_string()),
                        };
                        tx_shells.send(AppEvent::BackgroundTerminalsLoaded { thread_id, result });
                    });

                    if terminals_only {
                        return Ok(AppRunControl::Continue);
                    }
                    self.list_workflows(app_server, thread_id);
                    let mcp_req_id = app_server.next_request_id();
                    let tx_mcp = self.app_event_tx.clone();
                    tokio::spawn(async move {
                        let req = codex_app_server_protocol::ClientRequest::ThreadMcpTaskList {
                            request_id: mcp_req_id,
                            params: codex_app_server_protocol::ThreadMcpTaskListParams {
                                thread_id: thread_id.to_string(),
                            },
                        };
                        let result = match tokio::time::timeout(
                            std::time::Duration::from_secs(/*secs*/ 10),
                            request_handle.request_typed::<codex_app_server_protocol::ThreadMcpTaskListResponse>(req),
                        )
                        .await
                        {
                            Ok(Ok(resp)) => Ok(resp.tasks),
                            Ok(Err(err)) => Err(err.to_string()),
                            Err(_) => Err("Timed out listing background tasks".to_string()),
                        };
                        tx_mcp.send(AppEvent::McpTasksLoaded { thread_id, result });
                    });
                }
            }
            AppEvent::BackgroundTerminalsLoaded { thread_id, result } => {
                if self
                    .current_displayed_thread_id()
                    .or(self.primary_thread_id)
                    != Some(thread_id)
                {
                    return Ok(AppRunControl::Continue);
                }
                if let Ok(shells) = result {
                    self.chat_widget.update_tasks_view_shells(shells);
                }
            }
            AppEvent::ReadBackgroundTerminal { process_id } => {
                let Some(thread_id) = self
                    .current_displayed_thread_id()
                    .or(self.primary_thread_id)
                else {
                    self.chat_widget.update_tasks_view_shell_detail_error(
                        &process_id,
                        "No active session attached.".to_string(),
                    );
                    return Ok(AppRunControl::Continue);
                };
                let request_handle = app_server.request_handle();
                let request_id = app_server.next_request_id();
                let app_event_tx = self.app_event_tx.clone();
                tokio::spawn(async move {
                    let req =
                        codex_app_server_protocol::ClientRequest::ThreadBackgroundTerminalsRead {
                            request_id,
                            params:
                                codex_app_server_protocol::ThreadBackgroundTerminalsReadParams {
                                    thread_id: thread_id.to_string(),
                                    process_id: process_id.clone(),
                                    max_bytes: Some(16_384),
                                },
                        };
                    let result = match tokio::time::timeout(
                        std::time::Duration::from_secs(/*secs*/ 10),
                        request_handle.request_typed(req),
                    )
                    .await
                    {
                        Ok(Ok(resp)) => Ok(resp),
                        Ok(Err(err)) => Err(err.to_string()),
                        Err(_) => Err("Timed out reading background terminal output".to_string()),
                    };
                    app_event_tx.send(AppEvent::BackgroundTerminalDetailLoaded {
                        thread_id,
                        process_id,
                        result,
                    });
                });
            }
            AppEvent::BackgroundTerminalDetailLoaded {
                thread_id,
                process_id,
                result,
            } => {
                if self
                    .current_displayed_thread_id()
                    .or(self.primary_thread_id)
                    != Some(thread_id)
                {
                    return Ok(AppRunControl::Continue);
                }
                match result {
                    Ok(resp) => {
                        self.chat_widget.update_tasks_view_shell_detail(
                            resp.terminal,
                            resp.output,
                            resp.total_bytes,
                            resp.truncated,
                        );
                    }
                    Err(err) => {
                        self.chat_widget
                            .update_tasks_view_shell_detail_error(&process_id, err);
                    }
                }
            }
            AppEvent::TerminateBackgroundTerminal { process_id } => {
                if let Some(thread_id) = self
                    .current_displayed_thread_id()
                    .or(self.primary_thread_id)
                {
                    let request_handle = app_server.request_handle();
                    let request_id = app_server.next_request_id();
                    let app_event_tx = self.app_event_tx.clone();
                    tokio::spawn(async move {
                        let req =
                            codex_app_server_protocol::ClientRequest::ThreadBackgroundTerminalsTerminate {
                                request_id,
                                params: codex_app_server_protocol::ThreadBackgroundTerminalsTerminateParams {
                                    thread_id: thread_id.to_string(),
                                    process_id: process_id.clone(),
                                },
                            };
                        let result = match tokio::time::timeout(
                            std::time::Duration::from_secs(/*secs*/ 10),
                            request_handle.request_typed::<codex_app_server_protocol::ThreadBackgroundTerminalsTerminateResponse>(req),
                        )
                        .await
                        {
                            Ok(Ok(resp)) => Ok(resp.terminated),
                            Ok(Err(err)) => Err(err.to_string()),
                            Err(_) => Err("Timed out stopping background terminal".to_string()),
                        };
                        app_event_tx.send(AppEvent::BackgroundTerminalTerminated {
                            thread_id,
                            process_id,
                            result,
                        });
                    });
                }
            }
            AppEvent::BackgroundTerminalTerminated {
                thread_id,
                process_id,
                result,
            } => {
                if self
                    .current_displayed_thread_id()
                    .or(self.primary_thread_id)
                    != Some(thread_id)
                {
                    return Ok(AppRunControl::Continue);
                }
                match result {
                    Ok(true) => {
                        self.app_event_tx.send(AppEvent::RefreshBackgroundTasks);
                    }
                    Ok(false) => {
                        self.chat_widget.add_info_message(
                            format!("Background terminal {process_id} is no longer running."),
                            /*hint*/ None,
                        );
                        self.app_event_tx.send(AppEvent::RefreshBackgroundTasks);
                    }
                    Err(err) => {
                        self.chat_widget.add_error_message(format!(
                            "Failed to stop background terminal {process_id}: {err}"
                        ));
                    }
                }
            }
            AppEvent::McpTasksLoaded { thread_id, result } => {
                if self
                    .current_displayed_thread_id()
                    .or(self.primary_thread_id)
                    != Some(thread_id)
                {
                    return Ok(AppRunControl::Continue);
                }
                if let Ok(tasks) = result {
                    self.chat_widget.update_tasks_view_mcp_tasks(tasks);
                }
            }
            AppEvent::ReadMcpTaskDetail { task_id } => {
                let Some(thread_id) = self
                    .current_displayed_thread_id()
                    .or(self.primary_thread_id)
                else {
                    self.chat_widget.update_tasks_view_mcp_detail_error(
                        &task_id,
                        "No active session attached.".to_string(),
                    );
                    return Ok(AppRunControl::Continue);
                };
                let request_handle = app_server.request_handle();
                let request_id = app_server.next_request_id();
                let app_event_tx = self.app_event_tx.clone();
                tokio::spawn(async move {
                    let req = codex_app_server_protocol::ClientRequest::ThreadMcpTaskRead {
                        request_id,
                        params: codex_app_server_protocol::ThreadMcpTaskReadParams {
                            thread_id: thread_id.to_string(),
                            task_id: task_id.clone(),
                            max_bytes: Some(16_384),
                        },
                    };
                    let result = match tokio::time::timeout(
                        std::time::Duration::from_secs(/*secs*/ 10),
                        request_handle.request_typed(req),
                    )
                    .await
                    {
                        Ok(Ok(resp)) => Ok(resp),
                        Ok(Err(err)) => Err(err.to_string()),
                        Err(_) => Err("Timed out reading task detail".to_string()),
                    };
                    app_event_tx.send(AppEvent::McpTaskDetailLoaded {
                        thread_id,
                        task_id,
                        result,
                    });
                });
            }
            AppEvent::McpTaskDetailLoaded {
                thread_id,
                task_id,
                result,
            } => {
                if self
                    .current_displayed_thread_id()
                    .or(self.primary_thread_id)
                    != Some(thread_id)
                {
                    return Ok(AppRunControl::Continue);
                }
                match result {
                    Ok(resp) => {
                        self.chat_widget.update_tasks_view_mcp_detail(
                            resp.task,
                            resp.output,
                            resp.total_bytes,
                            resp.truncated,
                        );
                    }
                    Err(err) => {
                        self.chat_widget
                            .update_tasks_view_mcp_detail_error(&task_id, err);
                    }
                }
            }
            AppEvent::StopMcpTask { task_id } => {
                if let Some(thread_id) = self
                    .current_displayed_thread_id()
                    .or(self.primary_thread_id)
                {
                    let request_handle = app_server.request_handle();
                    let request_id = app_server.next_request_id();
                    let app_event_tx = self.app_event_tx.clone();
                    tokio::spawn(async move {
                        let req = codex_app_server_protocol::ClientRequest::ThreadMcpTaskStop {
                            request_id,
                            params: codex_app_server_protocol::ThreadMcpTaskStopParams {
                                thread_id: thread_id.to_string(),
                                task_id: task_id.clone(),
                            },
                        };
                        let result = match tokio::time::timeout(
                            std::time::Duration::from_secs(/*secs*/ 10),
                            request_handle.request_typed::<codex_app_server_protocol::ThreadMcpTaskStopResponse>(req),
                        )
                        .await
                        {
                            Ok(Ok(resp)) => Ok(resp.stopped),
                            Ok(Err(err)) => Err(err.to_string()),
                            Err(_) => Err("Timed out stopping task".to_string()),
                        };
                        app_event_tx.send(AppEvent::McpTaskStopped {
                            thread_id,
                            task_id,
                            result,
                        });
                    });
                }
            }
            AppEvent::McpTaskStopped {
                thread_id,
                task_id,
                result,
            } => {
                if self
                    .current_displayed_thread_id()
                    .or(self.primary_thread_id)
                    != Some(thread_id)
                {
                    return Ok(AppRunControl::Continue);
                }
                match result {
                    Ok(true) => {
                        self.app_event_tx.send(AppEvent::RefreshBackgroundTasks);
                    }
                    Ok(false) => {
                        self.chat_widget.add_info_message(
                            format!("Task {task_id} is no longer running."),
                            /*hint*/ None,
                        );
                        self.app_event_tx.send(AppEvent::RefreshBackgroundTasks);
                    }
                    Err(err) => {
                        self.chat_widget
                            .add_error_message(format!("Failed to stop task {task_id}: {err}"));
                    }
                }
            }
            AppEvent::RefreshSubagents => {
                if let Some(thread_id) = self
                    .primary_thread_id
                    .or_else(|| self.current_displayed_thread_id())
                {
                    let request_handle = app_server.request_handle();
                    let request_id = app_server.next_request_id();
                    let app_event_tx = self.app_event_tx.clone();
                    tokio::spawn(async move {
                        let req = codex_app_server_protocol::ClientRequest::ThreadSubagentList {
                            request_id,
                            params: codex_app_server_protocol::ThreadSubagentListParams {
                                thread_id: thread_id.to_string(),
                            },
                        };
                        let result = match tokio::time::timeout(
                            std::time::Duration::from_secs(/*secs*/ 10),
                            request_handle.request_typed(req),
                        )
                        .await
                        {
                            Ok(Ok(resp)) => Ok(resp),
                            Ok(Err(err)) => Err(err.to_string()),
                            Err(_) => Err("Timed out listing subagents".to_string()),
                        };
                        app_event_tx.send(AppEvent::SubagentsListLoaded { thread_id, result });
                    });
                }
            }
            AppEvent::SubagentsListLoaded { thread_id, result } => {
                if self
                    .primary_thread_id
                    .or_else(|| self.current_displayed_thread_id())
                    != Some(thread_id)
                {
                    return Ok(AppRunControl::Continue);
                }
                match result {
                    Ok(response) => {
                        self.chat_widget
                            .update_agents_view_list(response.tasks, response.available_agents);
                    }
                    Err(err) => {
                        if self.chat_widget.has_active_agents_view() {
                            self.chat_widget
                                .add_error_message(format!("Failed to list subagents: {err}"));
                        }
                    }
                }
            }
            AppEvent::ReadSubagentDetail { agent_id } => {
                let Some(thread_id) = self
                    .current_displayed_thread_id()
                    .or(self.primary_thread_id)
                else {
                    self.chat_widget.update_agents_view_detail_error(
                        &agent_id,
                        "No active session attached.".to_string(),
                    );
                    return Ok(AppRunControl::Continue);
                };
                let request_handle = app_server.request_handle();
                let request_id = app_server.next_request_id();
                let app_event_tx = self.app_event_tx.clone();
                tokio::spawn(async move {
                    let req = codex_app_server_protocol::ClientRequest::ThreadSubagentRead {
                        request_id,
                        params: codex_app_server_protocol::ThreadSubagentReadParams {
                            thread_id: thread_id.to_string(),
                            agent_id: agent_id.clone(),
                        },
                    };
                    let result = match tokio::time::timeout(
                        std::time::Duration::from_secs(/*secs*/ 10),
                        request_handle.request_typed(req),
                    )
                    .await
                    {
                        Ok(Ok(resp)) => Ok(resp),
                        Ok(Err(err)) => Err(err.to_string()),
                        Err(_) => Err("Timed out reading subagent transcript".to_string()),
                    };
                    app_event_tx.send(AppEvent::SubagentDetailLoaded {
                        thread_id,
                        agent_id,
                        result,
                    });
                });
            }
            AppEvent::SubagentDetailLoaded {
                thread_id,
                agent_id,
                result,
            } => {
                if self
                    .current_displayed_thread_id()
                    .or(self.primary_thread_id)
                    != Some(thread_id)
                {
                    return Ok(AppRunControl::Continue);
                }
                match result {
                    Ok(response) => {
                        self.chat_widget
                            .update_agents_view_detail(response.task, response.transcript);
                    }
                    Err(err) => {
                        self.chat_widget
                            .update_agents_view_detail_error(&agent_id, err);
                    }
                }
            }
            AppEvent::StopSubagent { agent_id } => {
                if let Some(thread_id) = self
                    .primary_thread_id
                    .or_else(|| self.current_displayed_thread_id())
                {
                    let request_handle = app_server.request_handle();
                    let request_id = app_server.next_request_id();
                    let app_event_tx = self.app_event_tx.clone();
                    tokio::spawn(async move {
                        let req = codex_app_server_protocol::ClientRequest::ThreadSubagentStop {
                            request_id,
                            params: codex_app_server_protocol::ThreadSubagentStopParams {
                                thread_id: thread_id.to_string(),
                                agent_id: agent_id.clone(),
                            },
                        };
                        let result = match tokio::time::timeout(
                            std::time::Duration::from_secs(/*secs*/ 10),
                            request_handle.request_typed::<codex_app_server_protocol::ThreadSubagentStopResponse>(req),
                        )
                        .await
                        {
                            Ok(Ok(resp)) => Ok(resp.stopped),
                            Ok(Err(err)) => Err(err.to_string()),
                            Err(_) => Err("Timed out stopping subagent".to_string()),
                        };
                        app_event_tx.send(AppEvent::SubagentStopped {
                            thread_id,
                            agent_id,
                            result,
                        });
                    });
                }
            }
            AppEvent::SubagentStopped {
                thread_id,
                agent_id,
                result,
            } => {
                if self
                    .primary_thread_id
                    .or_else(|| self.current_displayed_thread_id())
                    != Some(thread_id)
                {
                    return Ok(AppRunControl::Continue);
                }
                match result {
                    Ok(true) => {
                        self.app_event_tx.send(AppEvent::RefreshSubagents);
                    }
                    Ok(false) => {
                        self.chat_widget.add_info_message(
                            format!("Subagent {agent_id} is no longer running."),
                            /*hint*/ None,
                        );
                        self.app_event_tx.send(AppEvent::RefreshSubagents);
                    }
                    Err(err) => {
                        self.chat_widget.add_error_message(format!(
                            "Failed to stop subagent {agent_id}: {err}"
                        ));
                    }
                }
            }
            AppEvent::SelectAgentPanelTarget { agent_id } => {
                let target_thread_id = match agent_id {
                    None => self.primary_thread_id,
                    Some(id) => match ThreadId::from_string(&id) {
                        Ok(thread_id) => Some(thread_id),
                        Err(err) => {
                            self.chat_widget
                                .add_error_message(format!("Failed to open subagent {id}: {err}"));
                            None
                        }
                    },
                };
                if let Some(target_thread_id) = target_thread_id
                    && let Err(err) = self
                        .show_agent_view(tui, app_server, target_thread_id)
                        .await
                {
                    self.chat_widget
                        .add_error_message(format!("Failed to view agent: {err}"));
                }
            }
            AppEvent::SuggestThreadName {
                thread_id,
                request_id,
            } => {
                self.suggest_thread_name(app_server, thread_id, request_id)
                    .await;
            }
            AppEvent::ThreadTitleStarted {
                thread_id,
                destination,
                prompt,
                effort,
                result,
            } => {
                self.on_thread_title_started(
                    app_server,
                    thread_id,
                    destination,
                    prompt,
                    effort,
                    result,
                );
            }
            AppEvent::GeneratedThreadTitle {
                thread_id,
                temporary_thread_id,
                destination,
                result,
            } => {
                self.temporary_structured_requests
                    .remove(&temporary_thread_id);

                self.finish_thread_title_generation(thread_id, destination);
                match destination {
                    ThreadTitleDestination::Automatic => {
                        if let Ok(response) = result
                            && let Some(title) = super::thread_title::parse_thread_title(&response)
                            && let Ok(thread) = app_server
                                .thread_read(thread_id, /*include_turns*/ false)
                                .await
                            && thread.name.is_none()
                        {
                            match app_server.thread_set_name(thread_id, title.clone()).await {
                                Ok(()) => {
                                    if self.primary_thread_id == Some(thread_id)
                                        && let Some(primary) =
                                            self.primary_session_configured.as_mut()
                                    {
                                        primary.thread_name = Some(title.clone());
                                    }
                                    self.chat_widget
                                        .on_thread_name_updated(thread_id, Some(title));
                                }
                                Err(error) => {
                                    tracing::debug!(%error, "failed to apply generated thread title");
                                }
                            }
                        }
                    }
                    ThreadTitleDestination::RenameSuggestion { request_id } => {
                        let suggestion = result.ok().and_then(|response| {
                            super::thread_title::parse_thread_title(&response)
                        });

                        self.chat_widget.apply_thread_name_suggestion(
                            thread_id,
                            request_id,
                            suggestion.as_deref(),
                        );
                    }
                }
            }
            AppEvent::StartSide {
                parent_thread_id,
                user_message,
            } => {
                return self
                    .handle_start_side(tui, app_server, parent_thread_id, user_message)
                    .await;
            }
            AppEvent::OpenSkillsList => {
                self.chat_widget.open_skills_list();
            }
            AppEvent::OpenManageSkillsPopup => {
                self.chat_widget.open_manage_skills_popup();
            }
            AppEvent::SetSkillEnabled { path, enabled } => {
                match crate::config_update::write_skill_enabled(
                    app_server.request_handle(),
                    path.clone(),
                    enabled,
                )
                .await
                {
                    Ok(()) => {
                        self.chat_widget.update_skill_enabled(path, enabled);
                    }
                    Err(err) => {
                        let path_display = path.display();
                        self.chat_widget.add_error_message(format!(
                            "Failed to update skill config for {path_display}: {err}"
                        ));
                    }
                }
            }
            AppEvent::SetAppEnabled { id, enabled } => {
                let edits = if enabled {
                    vec![
                        crate::config_update::clear_config_value(
                            crate::config_update::app_scoped_key_path(&id, "enabled"),
                        ),
                        crate::config_update::clear_config_value(
                            crate::config_update::app_scoped_key_path(&id, "disabled_reason"),
                        ),
                    ]
                } else {
                    vec![
                        crate::config_update::replace_config_value(
                            crate::config_update::app_scoped_key_path(&id, "enabled"),
                            serde_json::json!(false),
                        ),
                        crate::config_update::replace_config_value(
                            crate::config_update::app_scoped_key_path(&id, "disabled_reason"),
                            serde_json::json!("user"),
                        ),
                    ]
                };
                match crate::config_update::write_config_batch(app_server.request_handle(), edits)
                    .await
                {
                    Ok(_) => {}
                    Err(err) => {
                        self.chat_widget.add_error_message(format!(
                            "Failed to update app config for {id}: {err}"
                        ));
                    }
                }
            }
            AppEvent::SetHookEnabled { key, enabled } => {
                self.set_hook_enabled(app_server, key, enabled);
            }
            AppEvent::TrustHook { key, current_hash } => {
                self.trust_hook(app_server, key, current_hash);
            }
            AppEvent::TrustHooks { updates } => {
                self.trust_hooks(app_server, updates);
            }
            AppEvent::HookEnabledSet {
                key,
                enabled,
                result,
            } => {
                let queued_enabled = self
                    .pending_hook_enabled_writes
                    .get_mut(&key)
                    .and_then(Option::take);
                let should_apply_result = if let Some(queued_enabled) = queued_enabled
                    && (result.is_err() || queued_enabled != enabled)
                {
                    self.spawn_hook_enabled_write(app_server, key.clone(), queued_enabled);
                    false
                } else {
                    true
                };
                if should_apply_result {
                    self.pending_hook_enabled_writes.remove(&key);
                    if let Err(err) = result {
                        self.chat_widget.add_error_message(err);
                    }
                }
            }
            AppEvent::HookTrusted { result } => {
                if let Err(err) = result {
                    self.chat_widget.add_error_message(err);
                }
            }
            AppEvent::OpenPermissionsPopup | AppEvent::OpenApprovalsPopup => {
                if self.reject_pending_permission_change() {
                    return Ok(AppRunControl::Continue);
                }
                if app_server.uses_remote_workspace() {
                    self.chat_widget.request_permission_profiles();
                } else {
                    self.chat_widget.open_approvals_popup();
                }
            }
            AppEvent::OpenReviewBranchPicker(cwd) => {
                self.chat_widget.show_review_branch_picker(&cwd).await;
            }
            AppEvent::OpenReviewCommitPicker(cwd) => {
                self.chat_widget.show_review_commit_picker(&cwd).await;
            }
            AppEvent::OpenReviewCustomPrompt => {
                self.chat_widget.show_review_custom_prompt();
            }
            AppEvent::SubmitUserMessageWithMode {
                text,
                collaboration_mode,
            } => {
                self.chat_widget
                    .submit_user_message_with_mode(text, collaboration_mode);
            }
            AppEvent::ManageSkillsClosed => {
                self.chat_widget.handle_manage_skills_closed();
            }
            AppEvent::FullScreenApprovalRequest(request) => match request {
                ApprovalRequest::ApplyPatch(request) => {
                    let _ = tui.enter_alt_screen();
                    let diff_summary = DiffSummary::new(request.changes, request.cwd);
                    self.overlay = Some(Overlay::new_static_with_renderables(
                        vec![diff_summary.into()],
                        "P A T C H".to_string(),
                        self.keymap.pager.clone(),
                    ));
                }
                ApprovalRequest::Exec(request) => {
                    let _ = tui.enter_alt_screen();
                    let full_cmd = strip_bash_lc_and_escape(&request.command);
                    let full_cmd_lines = highlight_bash_to_lines(&full_cmd);
                    self.overlay = Some(Overlay::new_static_with_lines(
                        full_cmd_lines,
                        "E X E C".to_string(),
                        self.keymap.pager.clone(),
                    ));
                }
                ApprovalRequest::Permissions(request) => {
                    let _ = tui.enter_alt_screen();
                    let mut lines = Vec::new();
                    if let Some(environment_id) = request.environment_id {
                        lines.push(Line::from(vec![
                            "Environment: ".into(),
                            environment_id.bold(),
                        ]));
                        lines.push(Line::from(""));
                    }
                    if let Some(reason) = request.reason {
                        lines.push(Line::from(vec!["Reason: ".into(), reason.italic()]));
                        lines.push(Line::from(""));
                    }
                    if let Some(rule_line) =
                        crate::bottom_pane::format_requested_permissions_rule(&request.permissions)
                    {
                        lines.push(Line::from(vec![
                            "Permission rule: ".into(),
                            rule_line.cyan(),
                        ]));
                    }
                    self.overlay = Some(Overlay::new_static_with_renderables(
                        vec![Box::new(Paragraph::new(lines).wrap(Wrap { trim: false }))],
                        "P E R M I S S I O N S".to_string(),
                        self.keymap.pager.clone(),
                    ));
                }
                ApprovalRequest::McpElicitation(request) => {
                    let _ = tui.enter_alt_screen();
                    let paragraph = Paragraph::new(vec![
                        Line::from(vec!["Server: ".into(), request.server_name.bold()]),
                        Line::from(""),
                        Line::from(request.message),
                    ])
                    .wrap(Wrap { trim: false });
                    self.overlay = Some(Overlay::new_static_with_renderables(
                        vec![Box::new(paragraph)],
                        "E L I C I T A T I O N".to_string(),
                        self.keymap.pager.clone(),
                    ));
                }
            },
            AppEvent::StatusLineSetup {
                items,
                use_theme_colors,
            } => {
                let ids = items.iter().map(ToString::to_string).collect::<Vec<_>>();
                let items_edit = crate::legacy_core::config::edit::status_line_items_edit(&ids);
                let colors_edit =
                    crate::legacy_core::config::edit::status_line_use_colors_edit(use_theme_colors);
                let apply_result = ConfigEditsBuilder::for_config_path(
                    self.local_settings.user_config_path.as_path(),
                )
                .with_edits([items_edit, colors_edit])
                .apply()
                .await;
                match apply_result {
                    Ok(()) => {
                        self.local_settings.tui.status_line = Some(ids.clone());
                        self.local_settings.tui.status_line_use_colors = use_theme_colors;
                        self.chat_widget.setup_status_line(items, use_theme_colors);
                    }
                    Err(err) => {
                        let error = format_config_error(&err);
                        tracing::error!(error = %error, "failed to persist status line settings; keeping previous selection");
                        self.chat_widget.add_error_message(format!(
                            "Failed to save status line settings: {error}"
                        ));
                    }
                }
            }
            AppEvent::StatusLineBranchUpdated { cwd, branch } => {
                self.chat_widget.set_status_line_branch(cwd, branch);
                self.refresh_status_line();
            }
            AppEvent::StatusLineGitSummaryUpdated { cwd, summary } => {
                self.chat_widget.set_status_line_git_summary(cwd, summary);
                self.refresh_status_line();
            }
            AppEvent::StatusLineWorkspaceHeadlineUpdated { request_id, result } => {
                if self
                    .chat_widget
                    .set_status_line_workspace_headline(request_id, result)
                {
                    tui.frame_requester().schedule_frame();
                }
            }
            AppEvent::StatusLineSetupCancelled => {
                self.chat_widget.cancel_status_line_setup();
            }
            AppEvent::TerminalTitleSetup { items } => {
                let ids = items.iter().map(ToString::to_string).collect::<Vec<_>>();
                let edit = crate::legacy_core::config::edit::terminal_title_items_edit(&ids);
                let apply_result = ConfigEditsBuilder::for_config_path(
                    self.local_settings.user_config_path.as_path(),
                )
                .with_edits([edit])
                .apply()
                .await;
                match apply_result {
                    Ok(()) => {
                        self.local_settings.tui.terminal_title = Some(ids.clone());
                        self.chat_widget.setup_terminal_title(items);
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "failed to persist terminal title items; keeping previous selection");
                        self.chat_widget.revert_terminal_title_setup_preview();
                        self.chat_widget.add_error_message(format!(
                            "Failed to save terminal title items: {err}"
                        ));
                    }
                }
            }
            AppEvent::TerminalTitleSetupPreview { items } => {
                self.chat_widget.preview_terminal_title(items);
            }
            AppEvent::TerminalTitleSetupCancelled => {
                self.chat_widget.cancel_terminal_title_setup();
            }
            AppEvent::SyntaxThemeSelected { name } => {
                let edit = crate::legacy_core::config::edit::syntax_theme_edit(&name);
                let apply_result = ConfigEditsBuilder::for_config_path(
                    self.local_settings.user_config_path.as_path(),
                )
                .with_edits([edit])
                .apply()
                .await;
                match apply_result {
                    Ok(()) => {
                        // Ensure the selected theme is active in the current
                        // session.  The preview callback covers arrow-key
                        // navigation, but if the user presses Enter without
                        // navigating, the runtime theme must still be applied.
                        if let Some(theme) = crate::render::highlight::resolve_theme_by_name(
                            &name,
                            Some(&self.local_settings.codex_home),
                        ) {
                            crate::render::highlight::set_syntax_theme(theme);
                        }
                        self.sync_tui_theme_selection(name);
                        self.refresh_status_line();
                        tui.frame_requester().schedule_frame();
                    }
                    Err(err) => {
                        self.restore_runtime_theme_from_config();
                        self.refresh_status_line();
                        tracing::error!(error = %err, "failed to persist theme selection");
                        self.chat_widget
                            .add_error_message(format!("Failed to save theme: {err}"));
                    }
                }
            }
            AppEvent::SyntaxThemePreviewed => {
                self.refresh_status_line();
                tui.frame_requester().schedule_frame();
            }
            AppEvent::OpenKeymapActionMenu { context, action } => {
                self.chat_widget
                    .open_keymap_action_menu(context, action, &self.keymap);
            }
            AppEvent::OpenKeymapReplaceBindingMenu { context, action } => {
                self.chat_widget
                    .open_keymap_replace_binding_menu(context, action, &self.keymap);
            }
            AppEvent::OpenKeymapCapture {
                context,
                action,
                intent,
                capture_mode,
            } => {
                self.chat_widget.open_keymap_capture(
                    context,
                    action,
                    intent,
                    capture_mode,
                    &self.keymap,
                );
            }
            AppEvent::OpenKeymapDebug => {
                self.chat_widget.open_keymap_debug(&self.keymap);
            }
            AppEvent::KeymapCaptured {
                context,
                action,
                key,
                intent,
            } => {
                self.apply_keymap_capture(context, action, key, intent)
                    .await;
                self.merge_startup_warnings(tui, &history_cell::StartupWarningsCell::default());
            }
            AppEvent::KeymapCleared { context, action } => {
                self.apply_keymap_clear(context, action).await;
                self.merge_startup_warnings(tui, &history_cell::StartupWarningsCell::default());
            }
            AppEvent::GenerateRecap { thread_id } => {
                if self.current_displayed_thread_id() == Some(thread_id) {
                    if self.chat_widget.is_user_turn_pending_or_running() {
                        self.chat_widget.add_error_message(
                            "Wait for the current task to finish before running /recap."
                                .to_string(),
                        );
                    } else {
                        self.request_recap(app_server, thread_id, RecapTrigger::Manual);
                    }
                }
            }
            AppEvent::CheckRecap { thread_id } => {
                if self.current_displayed_thread_id() == Some(thread_id)
                    && !self.chat_widget.is_user_turn_pending_or_running()
                    && self.recap.should_generate(std::time::Instant::now())
                {
                    self.request_recap(app_server, thread_id, RecapTrigger::Automatic);
                }
            }
            AppEvent::RecapStarted {
                thread_id,
                request_id,
                trigger,
                completed_turn_count,
                turn_revision,
                history,
                result,
            } => {
                self.handle_recap_started(
                    app_server,
                    recap::RecapRequest {
                        thread_id,
                        request_id,
                        trigger,
                        completed_turn_count,
                        turn_revision,
                    },
                    history,
                    result,
                );
            }
            AppEvent::RecapGenerated {
                thread_id,
                request_id,
                trigger,
                temporary_thread_id,
                completed_turn_count,
                turn_revision,
                result,
            } => {
                self.temporary_structured_requests
                    .remove(&temporary_thread_id);
                if let Some(cell) = self.handle_generated_recap(
                    recap::RecapRequest {
                        thread_id,
                        request_id,
                        trigger,
                        completed_turn_count,
                        turn_revision,
                    },
                    temporary_thread_id,
                    result,
                ) {
                    self.insert_history_cell(tui, Box::new(cell));
                }
            }
        }
        Ok(AppRunControl::Continue)
    }

    async fn apply_keymap_capture(
        &mut self,
        context: String,
        action: String,
        key: String,
        intent: crate::app_event::KeymapEditIntent,
    ) {
        let outcome = match crate::keymap_setup::keymap_with_edit(
            &self.local_settings.tui.keymap,
            &self.keymap,
            &context,
            &action,
            &key,
            &intent,
        ) {
            Ok(outcome) => outcome,
            Err(err) => {
                self.chat_widget.add_error_message(err);
                return;
            }
        };
        let (keymap_config, bindings, message) = match outcome {
            crate::keymap_setup::KeymapEditOutcome::Updated {
                keymap_config,
                bindings,
                message,
            } => (*keymap_config, bindings, message),
            crate::keymap_setup::KeymapEditOutcome::Unchanged { message } => {
                self.chat_widget.add_info_message(message, /*hint*/ None);
                return;
            }
        };

        let runtime_keymap = match RuntimeKeymap::from_config(&keymap_config) {
            Ok(runtime_keymap) => runtime_keymap,
            Err(err) => {
                let params = crate::keymap_setup::build_keymap_conflict_params(
                    context, action, key, intent, err,
                );
                self.chat_widget.show_selection_view(params);
                return;
            }
        };

        let edit =
            crate::legacy_core::config::edit::keymap_bindings_edit(&context, &action, &bindings);
        match ConfigEditsBuilder::for_config_path(self.local_settings.user_config_path.as_path())
            .with_edits([edit])
            .apply()
            .await
        {
            Ok(()) => {
                self.cancel_pending_key_chord();
                self.local_settings.tui.keymap = keymap_config.clone();
                self.keymap = runtime_keymap.clone();
                self.chat_widget
                    .apply_keymap_update(keymap_config, &runtime_keymap);
                self.sync_side_thread_ui();
                self.chat_widget
                    .return_to_keymap_picker(&context, &action, &runtime_keymap);
                self.chat_widget.add_info_message(message, /*hint*/ None);
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to persist keymap binding");
                self.chat_widget
                    .add_error_message(format!("Failed to save shortcut: {err}"));
            }
        }
    }

    async fn apply_keymap_clear(&mut self, context: String, action: String) {
        let keymap_config = match crate::keymap_setup::keymap_without_custom_binding(
            &self.local_settings.tui.keymap,
            &context,
            &action,
        ) {
            Ok(keymap_config) => keymap_config,
            Err(err) => {
                self.chat_widget.add_error_message(err);
                return;
            }
        };

        let runtime_keymap = match RuntimeKeymap::from_config(&keymap_config) {
            Ok(runtime_keymap) => runtime_keymap,
            Err(err) => {
                self.chat_widget
                    .add_error_message(format!("Failed to refresh shortcuts: {err}"));
                return;
            }
        };

        let edit = crate::legacy_core::config::edit::keymap_binding_clear_edit(&context, &action);
        match ConfigEditsBuilder::for_config_path(self.local_settings.user_config_path.as_path())
            .with_edits([edit])
            .apply()
            .await
        {
            Ok(()) => {
                self.cancel_pending_key_chord();
                self.local_settings.tui.keymap = keymap_config.clone();
                self.keymap = runtime_keymap.clone();
                self.chat_widget
                    .apply_keymap_update(keymap_config, &runtime_keymap);
                self.sync_side_thread_ui();
                self.chat_widget
                    .return_to_keymap_picker(&context, &action, &runtime_keymap);
                self.chat_widget.add_info_message(
                    format!("Removed custom shortcut for `{context}.{action}`."),
                    /*hint*/ None,
                );
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to clear keymap binding");
                self.chat_widget
                    .add_error_message(format!("Failed to remove shortcut: {err}"));
            }
        }
    }

    pub(super) async fn handle_exit_mode(
        &mut self,
        app_server: &mut AppServerSession,
        mode: ExitMode,
    ) -> AppRunControl {
        for (request_id, (_, task)) in self.dynamic_tool_tasks.drain() {
            task.abort();
            let response = crate::dynamic_tools::failure_response(
                "TUI disconnected while handling a dynamic tool call",
            );
            match serde_json::to_value(response) {
                Ok(result) => {
                    if let Err(error) = app_server
                        .resolve_server_request(request_id.clone(), result)
                        .await
                    {
                        tracing::warn!(?request_id, %error, "failed to cancel dynamic tool call");
                    }
                }
                Err(error) => {
                    tracing::warn!(?request_id, %error, "failed to serialize dynamic tool response")
                }
            }
        }
        match mode {
            ExitMode::ShutdownFirst | ExitMode::ShutdownAfterInterrupt => {
                // Mark the thread we are explicitly shutting down for exit so
                // its shutdown completion does not trigger agent failover.
                self.pending_shutdown_exit_thread_id =
                    self.active_thread_id.or(self.chat_widget.thread_id());
                if self.pending_shutdown_exit_thread_id.is_some() {
                    // This is a UI escape-hatch budget, not a protocol
                    // deadline. A healthy local thread/unsubscribe round trip
                    // should finish comfortably inside two seconds, while a
                    // longer wait makes Ctrl+C feel broken when the app-server
                    // is already wedged.
                    if tokio::time::timeout(
                        SHUTDOWN_FIRST_EXIT_TIMEOUT,
                        self.shutdown_current_thread(app_server),
                    )
                    .await
                    .is_err()
                    {
                        tracing::warn!("timed out waiting for app-server thread shutdown");
                    }
                }
                self.pending_shutdown_exit_thread_id = None;
                AppRunControl::Exit(if mode == ExitMode::ShutdownAfterInterrupt {
                    ExitReason::TurnInterrupted
                } else {
                    ExitReason::UserRequested
                })
            }
            ExitMode::Immediate => {
                self.pending_shutdown_exit_thread_id = None;
                AppRunControl::Exit(ExitReason::UserRequested)
            }
        }
    }

    pub(super) async fn archive_current_thread(
        &mut self,
        app_server: &mut AppServerSession,
    ) -> AppRunControl {
        let Some(thread_id) = self.active_thread_id.or(self.chat_widget.thread_id()) else {
            self.chat_widget
                .add_error_message("A thread must start before it can be archived.".to_string());
            return AppRunControl::Continue;
        };
        if self.side_threads.contains_key(&thread_id) {
            self.chat_widget.add_error_message(
                "'/archive' is unavailable in side conversations. Press Ctrl+C to return to the main thread first."
                    .to_string(),
            );
            return AppRunControl::Continue;
        }

        match app_server.thread_archive(thread_id).await {
            Ok(()) => AppRunControl::Exit(ExitReason::Archived(thread_id)),
            Err(err) => {
                self.chat_widget
                    .add_error_message(format!("Failed to archive current thread: {err}"));
                AppRunControl::Continue
            }
        }
    }

    pub(super) async fn delete_current_thread(
        &mut self,
        app_server: &mut AppServerSession,
    ) -> AppRunControl {
        let Some(thread_id) = self.active_thread_id.or(self.chat_widget.thread_id()) else {
            self.chat_widget
                .add_error_message("A thread must start before it can be deleted.".to_string());
            return AppRunControl::Continue;
        };
        if self.side_threads.contains_key(&thread_id) {
            self.chat_widget.add_error_message(
                "'/delete' is unavailable in side conversations. Press Ctrl+C to return to the main thread first."
                    .to_string(),
            );
            return AppRunControl::Continue;
        }

        match app_server.thread_delete(thread_id).await {
            Ok(()) => AppRunControl::Exit(ExitReason::ThreadRemoved),
            Err(err) => {
                self.chat_widget
                    .add_error_message(format!("Failed to delete current thread: {err}"));
                AppRunControl::Continue
            }
        }
    }
}
