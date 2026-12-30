//! Session, resume, and fork lifecycle for the TUI app.
//!
//! This module owns the high-level transitions between app-server threads: starting fresh sessions,
//! resuming/forking saved sessions, and replacing `ChatWidget` instances.

use std::io;

use super::app_server_event_targets::ServerNotificationThreadTarget;
use super::app_server_event_targets::server_notification_thread_target;
use super::app_server_event_targets::server_request_thread_id;
use super::*;
use crate::chatwidget::ThreadInputStateRestoreMode;

#[derive(Clone, Copy)]
pub(super) enum ThreadAttachPresentation {
    SessionLineage,
}

impl App {
    pub(super) fn can_fallback_from_include_turns_error(err: &color_eyre::Report) -> bool {
        err.chain().any(|cause| {
            let message = cause.to_string();
            message.contains("includeTurns is unavailable before first user message")
                || message.contains("thread/turns/list is unavailable before first user message")
                || message.contains("ephemeral threads do not support includeTurns")
        })
    }

    /// Marks the active composer as parent-owned when the server reports that direct input is
    /// blocked on this thread.
    pub(super) fn mark_primary_thread_parent_owned(&mut self, _thread_id: ThreadId) {
        self.chat_widget.set_parent_owned_thread();
    }

    /// Materializes a live thread into local replay state when the TUI does not yet have a live
    /// event channel cached for it.
    pub(super) async fn attach_live_thread_for_selection(
        &mut self,
        app_server: &mut AppServerSession,
        thread_id: ThreadId,
    ) -> Result<bool> {
        let was_external_writer = self
            .thread_event_channels
            .get(&thread_id)
            .is_some_and(|channel| channel.attachment() == ThreadEventAttachment::ExternalWriter);
        if self
            .thread_event_channels
            .get(&thread_id)
            .is_some_and(|channel| channel.attachment() == ThreadEventAttachment::Live)
        {
            return Ok(true);
        }

        let (session, turns, live_attached) = match app_server
            .resume_thread(
                &self.local_settings,
                self.config.clone(),
                thread_id,
                crate::app_server_session::ResumeModelSettings::PreserveExistingThread,
            )
            .await
        {
            Ok(started) => (started.session, started.turns, true),
            Err(resume_err) => {
                tracing::warn!(
                    thread_id = %thread_id,
                    error = %resume_err,
                    "failed to resume live thread for selection; falling back to thread/read"
                );
                let mut thread = app_server
                    .thread_read(thread_id, /*include_turns*/ false)
                    .await?;
                match app_server
                    .hydrate_initial_thread_history(
                        &mut thread,
                        /*turn_cursor*/ None,
                        /*item_cursor*/ None,
                        Some(&self.config),
                        Some(&self.local_settings),
                        crate::app_server_session::HistoryHydrationScope::Initial,
                    )
                    .await
                {
                    Ok(()) => {}
                    Err(err) if Self::can_fallback_from_include_turns_error(&err) => {}
                    Err(err) => return Err(err),
                }
                let turns = thread.turns.clone();
                if turns.is_empty() {
                    return Err(color_eyre::eyre::eyre!(
                        "Thread {thread_id} is not yet available for replay or live attach."
                    ));
                }
                let mut session = self.session_state_for_thread_read(thread_id, &thread).await;
                if let Some(channel) = self.thread_event_channels.get(&thread_id)
                    && let Some(cached) = channel.store.lock().await.session.as_ref()
                {
                    session.approval_policy = cached.approval_policy;
                    session.permission_profile = cached.permission_profile.clone();
                    session.active_permission_profile = cached.active_permission_profile.clone();
                    session.approvals_reviewer = cached.approvals_reviewer;
                }
                session.model.clear();
                (session, turns, false)
            }
        };
        let (recap_progress, pending_tools) =
            if live_attached && let Some(channel) = self.thread_event_channels.remove(&thread_id) {
                let mut store = channel.store.lock().await;
                let mut pending = std::mem::take(&mut store.buffer);
                pending.retain(replay_filter::missing_tool_events(&turns));
                (store.recap_progress(), pending)
            } else {
                Default::default()
            };
        let channel = self.ensure_thread_channel(thread_id);
        if !live_attached {
            if was_external_writer {
                channel.mark_external_writer();
            } else {
                channel.mark_replay_only();
            }
        }
        let mut store = channel.store.lock().await;
        store.set_session(session, turns);
        store.merge_recap_progress(recap_progress);
        store.rebase_buffer_after_session_refresh();
        store.buffer.extend(pending_tools);
        Ok(live_attached)
    }

    /// Replaces the chat widget while carrying forward cross-thread UI state.
    pub(super) fn replace_chat_widget(&mut self, mut chat_widget: ChatWidget) {
        self.agent_views.select(/*next*/ None);
        self.commit_animation = None;
        let previous_terminal_title = self.chat_widget.last_terminal_title.take();
        if chat_widget.last_terminal_title.is_none() {
            chat_widget.last_terminal_title = previous_terminal_title;
        }
        chat_widget.remote_connection = self.chat_widget.remote_connection.clone();
        chat_widget.set_local_worktree_operations(self.chat_widget.local_worktree_operations);
        chat_widget.set_agents_navigation_enabled(/*enabled*/ true);
        self.chat_widget = chat_widget;
        self.sync_active_agent_label();
        self.app_event_tx.send(AppEvent::RefreshSubagents);
    }

    pub(super) async fn select_agent_thread(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        thread_id: ThreadId,
    ) -> Result<()> {
        let pending_profile_on_unavailable_thread = self.thread_unavailable(thread_id)
            && self.pending_server_profiles.contains_key(&thread_id);
        let cached_session = if self.thread_unavailable(thread_id) {
            self.thread_event_channels[&thread_id]
                .store
                .lock()
                .await
                .session
                .clone()
        } else {
            None
        };
        if self.active_thread_id == Some(thread_id) {
            if !self.thread_unavailable(thread_id) {
                return Ok(());
            }
            self.store_active_thread_receiver().await;
        }

        let mut is_replay_only = false;
        let mut attached_replay_only = false;
        if self.should_attach_live_thread_for_selection(thread_id) {
            match self
                .attach_live_thread_for_selection(app_server, thread_id)
                .await
            {
                Ok(live_attached) => {
                    attached_replay_only = !live_attached;
                    is_replay_only = attached_replay_only;
                }
                Err(_) if self.thread_event_channels.contains_key(&thread_id) => {
                    is_replay_only = true;
                    attached_replay_only = true;
                }
                Err(err) => {
                    self.chat_widget.add_error_message(format!(
                        "Failed to attach to thread {thread_id}: {err}"
                    ));
                    return Ok(());
                }
            }
        }
        let previous_thread_id = self.active_thread_id;
        self.store_active_thread_receiver().await;
        self.active_thread_id = None;
        let Some((receiver, mut snapshot)) = self.activate_thread_for_replay(thread_id).await
        else {
            self.chat_widget
                .add_error_message(format!("Thread {thread_id} is already active."));
            if let Some(previous_thread_id) = previous_thread_id {
                self.activate_thread_channel(previous_thread_id).await;
            }
            return Ok(());
        };

        let session_verified = self
            .refresh_snapshot_session_if_needed(
                app_server,
                thread_id,
                is_replay_only,
                &mut snapshot,
            )
            .await;
        if !is_replay_only
            && !self.side_threads.contains_key(&thread_id)
            && snapshot.session.as_ref().is_some_and(|session| {
                session
                    .active_permission_profile
                    .as_ref()
                    .is_some_and(|profile| !profile.id.starts_with(':'))
            })
            && !session_verified
        {
            is_replay_only = true;
            attached_replay_only = true;
        }
        if pending_profile_on_unavailable_thread && !is_replay_only && session_verified {
            self.pending_server_profiles.remove(&thread_id);
        }
        let Some(channel) = self.thread_event_channels.get(&thread_id) else {
            self.chat_widget
                .add_error_message(format!("Thread {thread_id} is no longer available."));
            return Ok(());
        };
        let recap_progress = {
            let mut store = channel.store.lock().await;
            if let (Some(cached), Some(session)) =
                (cached_session.as_ref(), snapshot.session.as_mut())
            {
                if !pending_profile_on_unavailable_thread {
                    self.restore_runtime_permissions(session, cached);
                }
                store.session = Some(session.clone());
                if !is_replay_only && self.primary_thread_id == Some(thread_id) {
                    self.primary_session_configured = Some(session.clone());
                }
            }
            store.recap_progress()
        };

        self.active_thread_id = Some(thread_id);
        self.active_thread_rx = Some(receiver);

        self.recap.note_focus_gained();
        self.recap = recap::RecapState::default();

        if !tui.is_terminal_focused() {
            self.recap.note_focus_lost(Instant::now());
        }
        let now = Instant::now();
        self.recap.seed_from_progress(recap_progress, now);
        self.schedule_recap_check(thread_id, now);

        self.render_thread_snapshot(tui, app_server, thread_id, snapshot, !is_replay_only)?;
        if is_replay_only
            && self
                .thread_event_channels
                .get(&thread_id)
                .is_none_or(|channel| channel.attachment() != ThreadEventAttachment::ExternalWriter)
        {
            self.chat_widget.pause_unavailable_thread();
            let message = if attached_replay_only {
                format!("Thread {thread_id} could not be resumed live. Replaying saved transcript.")
            } else {
                format!("Thread {thread_id} is closed. Replaying saved transcript.")
            };
            self.chat_widget.add_info_message(message, /*hint*/ None);
        }
        self.refresh_pending_thread_approvals().await;
        let viewed_agent_id =
            (self.primary_thread_id != Some(thread_id)).then(|| thread_id.to_string());
        self.chat_widget.set_viewed_agent_id(viewed_agent_id);
        self.app_event_tx.send(AppEvent::RefreshSubagents);

        Ok(())
    }

    pub(super) fn render_thread_snapshot(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &AppServerSession,
        thread_id: ThreadId,
        snapshot: ThreadEventSnapshot,
        resume_restored_queue: bool,
    ) -> Result<()> {
        let init = self.chatwidget_init_for_forked_or_resumed_thread(
            self.config.clone(),
            /*initial_user_message*/ None,
        );
        self.replace_chat_widget(ChatWidget::new_with_app_event(init));
        self.chat_widget
            .set_task_mentions_enabled(app_server.task_tools_available(thread_id));
        self.chat_widget
            .note_rendered_width(tui.terminal.last_known_screen_size.width);
        let external_writer = self
            .thread_event_channels
            .get(&thread_id)
            .is_some_and(|channel| channel.attachment() == ThreadEventAttachment::ExternalWriter);
        if external_writer {
            self.chat_widget.show_external_writer_thread();
        }
        let will_buffer_thread_switch_replay = (!snapshot.turns.is_empty()
            || !snapshot.events.is_empty())
            && self.resize_reflow_max_rows().is_some()
            && self.overlay.is_none();
        self.reset_for_thread_switch(tui, /*defer_clear*/ will_buffer_thread_switch_replay)?;
        self.replay_thread_snapshot(snapshot, resume_restored_queue);
        if external_writer {
            self.chat_widget.show_external_writer_thread();
        }
        Ok(())
    }

    pub(super) fn should_attach_live_thread_for_selection(&self, thread_id: ThreadId) -> bool {
        self.thread_event_channels
            .get(&thread_id)
            .is_none_or(|channel| channel.attachment() != ThreadEventAttachment::Live)
    }

    pub(super) fn reset_for_thread_switch(
        &mut self,
        tui: &mut tui::Tui,
        defer_clear: bool,
    ) -> Result<()> {
        self.reset_app_ui_state_after_clear(tui);
        tui.clear_pending_history_lines();
        if !self.has_owned_screen() {
            if defer_clear {
                tui.schedule_clear_for_replay();
            } else {
                Self::clear_terminal_for_thread_switch(&mut tui.terminal)?;
            }
        }
        Ok(())
    }

    pub(super) fn clear_terminal_for_thread_switch<B>(
        terminal: &mut crate::custom_terminal::Terminal<B>,
    ) -> Result<()>
    where
        B: Backend<Error = io::Error> + Write,
    {
        terminal.clear_scrollback_and_visible_screen_ansi()?;
        let mut area = terminal.viewport_area;
        if area.y > 0 {
            area.y = 0;
            terminal.set_viewport_area(area);
        }
        Ok(())
    }

    pub(super) fn reset_thread_event_state(&mut self) {
        self.agent_views = Default::default();
        self.abort_all_thread_event_listeners();
        self.thread_event_channels.clear();
        self.pending_server_profiles.clear();
        self.side_threads.clear();
        self.active_thread_id = None;
        self.active_thread_rx = None;
        self.primary_thread_id = None;
        self.primary_session_configured = None;
        self.pending_primary_events.clear();
        self.pending_app_server_requests.clear();
        self.pending_startup_thread_start = false;
        self.chat_widget.set_pending_thread_approvals(Vec::new());
        self.sync_active_agent_label();
    }

    pub(super) async fn handle_startup_thread_started(
        &mut self,
        app_server: &mut AppServerSession,
        result: Result<AppServerStartedThread>,
    ) -> Result<()> {
        if !self.pending_startup_thread_start {
            if let Ok(started) = result {
                let thread_id = started.session.thread_id;
                if let Err(err) = app_server.thread_unsubscribe(thread_id).await {
                    tracing::warn!(
                        thread_id = %thread_id,
                        "failed to unsubscribe stale startup thread: {err}"
                    );
                }
                self.discard_thread_local_state(thread_id).await;
            }
            return Ok(());
        }

        self.pending_startup_thread_start = false;
        self.chat_widget
            .set_queue_submissions_until_session_configured(/*queue*/ false);
        match result {
            Ok(started) => {
                let thread_id = started.session.thread_id;
                if started.task_tools_available {
                    app_server.remember_task_tool_thread(thread_id);
                    self.chat_widget.set_task_mentions_enabled(/*enabled*/ true);
                }
                self.pending_primary_events.retain(|event| match event {
                    ThreadBufferedEvent::Notification(notification) => matches!(
                        server_notification_thread_target(notification),
                        ServerNotificationThreadTarget::Thread(event_thread_id)
                            if event_thread_id == thread_id
                    ),
                    ThreadBufferedEvent::Request(request) => {
                        server_request_thread_id(request) == Some(thread_id)
                    }
                    ThreadBufferedEvent::HistoryEntryResponse(_) => true,
                });
                self.pending_app_server_requests.clear();
                let mut unsupported_requests = Vec::new();
                for event in &self.pending_primary_events {
                    if let ThreadBufferedEvent::Request(request) = event
                        && let Some(unsupported) = self
                            .pending_app_server_requests
                            .note_server_request(request)
                    {
                        unsupported_requests.push(unsupported);
                    }
                }
                for unsupported in unsupported_requests {
                    self.pending_primary_events.retain(|event| {
                        !matches!(event, ThreadBufferedEvent::Request(request)
                            if request.id() == &unsupported.request_id)
                    });
                    if let Err(error) = self
                        .reject_app_server_request(
                            app_server,
                            unsupported.request_id,
                            unsupported.message,
                        )
                        .await
                    {
                        tracing::warn!("{error}");
                    }
                }
                if started.blocks_direct_input {
                    self.mark_primary_thread_parent_owned(thread_id);
                }
                // A full usage read can finish before thread/start. Apply its cached fallback
                // after attachment but before the initial prompt or queued draft is submitted.
                let recovery_was_pending = self.chat_widget.hold_rate_limit_recovery();
                self.enqueue_primary_thread_session(started.session, started.turns)
                    .await?;
                if !recovery_was_pending {
                    self.chat_widget.finish_rate_limit_recovery();
                }
                self.chat_widget.maybe_send_next_queued_input();
            }
            Err(err) if self.recover_transport_error(&err) => {}
            Err(err) => {
                let warnings = self
                    .transcript_cells
                    .iter()
                    .find_map(|cell| {
                        cell.as_any()
                            .downcast_ref::<history_cell::StartupWarningsCell>()
                    })
                    .filter(|cell| cell.pending_header)
                    .map(|cell| format!("\n\nStartup warnings:\n{}", cell.messages.join("\n")))
                    .unwrap_or_default();
                return Err(color_eyre::eyre::eyre!(
                    "Failed to start a fresh session through the app server: {err}{warnings}"
                ));
            }
        }
        Ok(())
    }

    pub(super) async fn start_fresh_session_with_summary_hint(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        session_start_source: Option<ThreadStartSource>,
        initial_user_message: Option<crate::chatwidget::UserMessage>,
        new_thread_name: Option<String>,
    ) {
        // Start a fresh in-memory session while preserving resumability via persisted rollout
        // history. If an initial message is provided, `enqueue_primary_thread_session` suppresses it
        // until the new session is configured and any replayed turns have been rendered.
        let mut config = match self.load_new_session_config(app_server).await {
            Ok(config) => config,
            Err(err) => {
                if let Some(message) = initial_user_message {
                    self.chat_widget.restore_user_message_to_composer(message);
                }
                self.chat_widget
                    .add_error_message(format!("Failed to read new session defaults: {err}"));
                tui.frame_requester().schedule_frame();
                return;
            }
        };
        apply_managed_new_thread_defaults(
            &mut config,
            app_server.managed_new_thread_defaults(),
            &self.cli_kv_overrides,
            &self.harness_overrides,
        );
        let summary = session_summary(
            self.chat_widget.token_usage(),
            self.chat_widget.thread_id(),
            self.chat_widget.thread_name(),
            self.chat_widget.rollout_path().as_deref(),
        );
        match app_server
            .start_thread_with_session_start_source(
                &self.local_settings,
                &config,
                session_start_source,
                /*remote_cwd_override*/ None,
                /*selected_profile*/ None,
            )
            .await
        {
            Ok(mut started) => {
                self.shutdown_current_thread(app_server).await;
                let tracked_thread_ids: Vec<ThreadId> =
                    self.thread_event_channels.keys().copied().collect();
                for thread_id in tracked_thread_ids {
                    if let Err(err) = app_server.thread_unsubscribe(thread_id).await {
                        tracing::warn!("failed to unsubscribe tracked thread {thread_id}: {err}");
                    }
                }
                self.local_settings = crate::local_settings::LocalSettings::from(&config);
                self.config = config;

                let name_error = if let Some(name) = new_thread_name {
                    match app_server
                        .thread_set_name(started.session.thread_id, name.clone())
                        .await
                    {
                        Ok(()) => {
                            started.session.thread_name = Some(name);
                            None
                        }
                        Err(err) => Some(format!("Failed to name the new session: {err}")),
                    }
                } else {
                    None
                };
                if let Err(err) = self
                    .replace_chat_widget_with_app_server_thread(
                        tui,
                        started,
                        ThreadAttachPresentation::SessionLineage,
                        initial_user_message,
                    )
                    .await
                {
                    self.chat_widget.add_error_message(format!(
                        "Failed to attach to fresh app-server thread: {err}"
                    ));
                } else {
                    if let Some(err) = name_error {
                        self.chat_widget.add_error_message(err);
                    }
                    if let Some(summary) = summary {
                        let mut lines: Vec<Line<'static>> = Vec::new();
                        if let Some(usage_line) = summary.usage_line {
                            lines.push(usage_line.into());
                        }
                        if let Some(command) = summary.resume_hint {
                            let spans =
                                vec!["To continue this session, run ".into(), command.cyan()];
                            lines.push(spans.into());
                        }
                        self.chat_widget.add_plain_history_lines(lines);
                    }
                }
            }
            Err(err) => {
                self.chat_widget.add_error_message(format!(
                    "Failed to start a fresh session through the app server: {err}"
                ));
                if let Some(message) = initial_user_message {
                    self.chat_widget.restore_user_message_to_composer(message);
                }
            }
        }
        tui.frame_requester().schedule_frame();
    }

    pub(super) async fn replace_chat_widget_with_app_server_thread(
        &mut self,
        tui: &mut tui::Tui,
        started: AppServerStartedThread,
        presentation: ThreadAttachPresentation,
        initial_user_message: Option<crate::chatwidget::UserMessage>,
    ) -> Result<()> {
        // Initial messages are for freshly attached primary threads only. Thread switches and
        // resume/fork flows pass `None` so they cannot replay old history and then auto-submit a new
        // user turn by accident.
        self.reset_thread_event_state();
        let init = self.chatwidget_init_for_forked_or_resumed_thread(
            self.config.clone(),
            initial_user_message,
        );
        self.replace_chat_widget(ChatWidget::new_with_app_event(init));
        self.chat_widget
            .set_task_mentions_enabled(started.task_tools_available);
        self.chat_widget
            .note_rendered_width(tui.terminal.last_known_screen_size.width);
        if started.blocks_direct_input {
            self.mark_primary_thread_parent_owned(started.session.thread_id);
        }
        self.enqueue_primary_thread_session_with_presentation(
            started.session,
            started.turns,
            presentation,
        )
        .await?;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn fresh_session_config(&self) -> Config {
        let mut config = self.config.clone();
        config.service_tier = self.chat_widget.configured_service_tier();
        config
    }
    pub(super) async fn resume_target_session(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        target_session: SessionTarget,
    ) -> Result<AppRunControl> {
        if self.ignore_same_thread_resume(&target_session) {
            tui.frame_requester().schedule_frame();
            return Ok(AppRunControl::Continue);
        }

        let (mut resume_config, local_settings) = match self
            .resume_config_for_target(tui, app_server, &target_session)
            .await
        {
            Ok(config) => config,
            Err(control) => return Ok(control),
        };
        if self.reject_remote_resume_permission_override(&resume_config) {
            return Ok(AppRunControl::Continue);
        }
        let baseline_approval = resume_config.permissions.approval_policy.value();
        let baseline_permissions = RuntimePermissionProfileOverride::from_config(&resume_config);
        self.apply_runtime_policy_overrides(&mut resume_config);

        let summary = session_summary(
            self.chat_widget.token_usage(),
            self.chat_widget.thread_id(),
            self.chat_widget.thread_name(),
            self.chat_widget.rollout_path().as_deref(),
        );
        if let Some(history_mode) = target_session.history_mode {
            app_server.remember_thread_history_mode(target_session.thread_id, history_mode);
        }
        let resumed = app_server
            .resume_thread(
                &local_settings,
                resume_config.clone(),
                target_session.thread_id,
                self.resume_model_settings(),
            )
            .await;
        let (resumed, read_only) = match resumed {
            Ok(resumed) => (resumed, false),
            Err(err) if crate::app_server_session::is_active_writer_error(&err) => match app_server
                .read_thread_for_viewing(&resume_config, &local_settings, target_session.thread_id)
                .await
            {
                Ok(thread) => (thread, true),
                Err(read_err) => {
                    self.add_session_picker_error(format!(
                        "Failed to view thread open elsewhere: {read_err}"
                    ));
                    return Ok(AppRunControl::Continue);
                }
            },
            Err(err) => {
                let path_display = target_session.display_label();
                self.add_session_picker_error(format!(
                    "Failed to resume session from {path_display}: {err}"
                ));
                return Ok(AppRunControl::Continue);
            }
        };
        let resumed_thread_id = resumed.session.thread_id;
        let retained_input = (self.chat_widget.is_external_writer_view()
            && self.chat_widget.thread_id() == Some(resumed_thread_id))
        .then(|| self.chat_widget.capture_thread_input_state())
        .flatten();
        if self.chat_widget.thread_id() == Some(resumed_thread_id) {
            // The successful resume has already subscribed this connection to the same thread.
            self.shutdown_side_threads(app_server).await;
        } else {
            self.shutdown_current_thread(app_server).await;
        }
        self.local_settings = local_settings;
        self.config = resume_config;
        tui.set_notification_settings(
            self.local_settings.tui.notification_settings.method,
            self.local_settings.tui.notification_settings.condition,
        );
        self.file_search
            .update_search_dir(self.config.cwd.to_path_buf());
        match self
            .replace_chat_widget_with_app_server_thread(
                tui,
                resumed,
                ThreadAttachPresentation::SessionLineage,
                /*initial_user_message*/ None,
            )
            .await
        {
            Ok(()) => {
                if let Some(input) = retained_input {
                    self.chat_widget.restore_thread_input_state(
                        Some(input),
                        ThreadInputStateRestoreMode {
                            preserve_in_flight_turn: false,
                        },
                    );
                }
                if read_only {
                    self.ensure_thread_channel(resumed_thread_id)
                        .mark_external_writer();
                    self.chat_widget.show_external_writer_thread();
                }
                if self.app_server_target.uses_remote_workspace() {
                    let config = self.chat_widget.config_ref();
                    let approval = config.permissions.approval_policy.value();
                    self.runtime_approval_policy_override = (approval != baseline_approval)
                        .then_some(RuntimeApprovalPolicyOverride::Restored(approval.into()));
                    self.runtime_permission_profile_override = (!baseline_permissions
                        .matches_config(config))
                    .then(|| RuntimePermissionProfileOverride::from_restored_config(config));
                }
                if let Some(summary) = summary {
                    let mut lines: Vec<Line<'static>> = Vec::new();
                    if let Some(usage_line) = summary.usage_line {
                        lines.push(usage_line.into());
                    }
                    if let Some(command) = summary.resume_hint {
                        let spans = vec!["To continue this session, run ".into(), command.cyan()];
                        lines.push(spans.into());
                    }
                    self.chat_widget.add_plain_history_lines(lines);
                }
                if !read_only {
                    self.maybe_prompt_resume_paused_goal_after_resume(
                        app_server,
                        resumed_thread_id,
                    )
                    .await;
                }
            }
            Err(err) => {
                self.add_session_picker_error(format!(
                    "Failed to attach to resumed app-server thread: {err}"
                ));
            }
        }

        Ok(AppRunControl::Continue)
    }
}

#[cfg(test)]
#[path = "../../test/app/session_lifecycle_tests.rs"]
mod tests;
