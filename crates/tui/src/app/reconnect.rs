//! TUI-only out-of-process reconnection. Each attempt initializes a fresh client and rejoins existing
//! threads using ordinary resume/history semantics; no user operation is retried.
//! Offline input and old async completions are quarantined.

use super::*;
use crate::app_server_session::ResumeModelSettings;
use crate::dynamic_tools_mcp::ThreadToolTransport;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ReconnectPresentation {
    #[default]
    Conversation,
    Overview,
}

#[derive(Default)]
pub(super) struct ReconnectState {
    pub(super) offline: bool,
    pub(super) failed: bool,
    pub(super) presentation: ReconnectPresentation,
}

pub(super) struct Reconnected {
    session: AppServerSession,
    bootstrap: AppServerBootstrap,
    thread: Option<AppServerStartedThread>,
}

pub(super) async fn reconnect(
    target: AppServerTarget,
    config: Config,
    local_settings: crate::local_settings::LocalSettings,
    thread_id: Option<ThreadId>,
    remote_cwd: Option<PathBuf>,
    task_tools: ThreadToolTransport,
    presentation: ReconnectPresentation,
) -> Result<Reconnected> {
    let mode = target.thread_params_mode();
    if matches!(target, AppServerTarget::Embedded) {
        color_eyre::eyre::bail!("in-process sessions have no connection to restore");
    }
    if let ThreadToolTransport::Mcp(server) = &task_tools {
        server.suspend();
    }
    if presentation == ReconnectPresentation::Conversation && thread_id.is_none() {
        color_eyre::eyre::bail!(
            "The initial thread may have been created, but its ID was not received. Nothing was retried. Your prompt is editable; inspect your tasks before relaunching."
        );
    }
    // Connecting already has transport deadlines. Give healthy history/inventory hydration one
    // shared budget instead of repeatedly discarding its progress on a short per-attempt timer.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(/*secs*/ 120);
    for delay in [0, 1, 2, 4, 8] {
        let attempt = async {
            tokio::time::sleep(Duration::from_secs(delay)).await;
            let client = crate::app_server_connection::connect(&target).await?;
            let mut session = AppServerSession::new(client, mode)
                .with_local_codex_home(&config.codex_home)
                .with_remote_cwd_override(remote_cwd.clone())
                .with_thread_tool_transport(task_tools.clone());
            let bootstrap = session.bootstrap(&config).await?;
            let thread = if let Some(thread_id) = thread_id {
                match session
                    .resume_thread(
                        &local_settings,
                        config.clone(),
                        thread_id,
                        ResumeModelSettings::PreserveExistingThread,
                    )
                    .await
                {
                    Ok(thread) => Some(thread),
                    Err(error)
                        if matches!(
                            error.downcast_ref::<TypedRequestError>(),
                            Some(TypedRequestError::Transport { .. })
                        ) =>
                    {
                        return Err(error);
                    }
                    // Unloading threads use the same code as unavailable conversations, but
                    // ordinary resume can reattach once the unload finishes.
                    Err(error)
                        if matches!(
                            error.downcast_ref::<TypedRequestError>(),
                            Some(TypedRequestError::Server { method, source })
                                if method == "thread/resume" && source.code == -32600
                                    && source.message.starts_with(&format!("thread {thread_id} is closing;"))
                        ) =>
                    {
                        return Err(error);
                    }
                    Err(error)
                        if matches!(
                            error.downcast_ref::<TypedRequestError>(),
                            Some(TypedRequestError::Server { source, .. }) if source.code == -32600
                        ) || presentation == ReconnectPresentation::Overview =>
                    {
                        None
                    }
                    Err(error) => return Err(error),
                }
            } else {
                None
            };
            Ok::<_, color_eyre::Report>(Reconnected {
                session,
                bootstrap,
                thread,
            })
        };
        let result = tokio::time::timeout_at(deadline, attempt).await;
        match result {
            Ok(Ok(connected)) => return Ok(connected),
            Ok(Err(_)) => {}
            Err(_) => break,
        }
        // Transport errors can contain endpoint credentials. Do not render or log them.
    }
    color_eyre::eyre::bail!("app-server session could not be restored");
}

impl App {
    // Preserve local choices for future input, without replaying failed settings writes or
    // changing the server's authorization for work that was already admitted.
    pub(super) fn restore_runtime_permissions(
        &self,
        session: &mut ThreadSessionState,
        cached: &ThreadSessionState,
    ) {
        if self.current_displayed_thread_id() != Some(session.thread_id)
            && self.primary_thread_id != Some(session.thread_id)
        {
            return;
        }
        // Side conversations can replace the app-wide overrides. Only copy choices
        // that still match this conversation's own cached settings.
        if let Some(policy) = self
            .runtime_approval_policy_override
            .map(RuntimeApprovalPolicyOverride::policy)
            && policy == cached.approval_policy
        {
            session.approval_policy = policy;
        }
        if let Some(profile) = &self.runtime_permission_profile_override
            && profile.permission_profile == cached.permission_profile
            && profile.active_permission_profile == cached.active_permission_profile
            && self.config.approvals_reviewer == cached.approvals_reviewer
        {
            session.permission_profile = profile.permission_profile.clone();
            session.active_permission_profile = profile.active_permission_profile.clone();
            session.approvals_reviewer = self.config.approvals_reviewer;
        }
    }

    pub(super) fn thread_unavailable(&self, id: ThreadId) -> bool {
        !matches!(self.app_server_target, AppServerTarget::Embedded)
            && self
                .thread_event_channels
                .get(&id)
                .is_some_and(|channel| channel.attachment() != ThreadEventAttachment::Live)
    }

    pub(super) fn recover_transport_error(&mut self, error: &color_eyre::Report) -> bool {
        let disconnected = matches!(
            error.downcast_ref::<TypedRequestError>(),
            Some(TypedRequestError::Transport { .. })
        );
        disconnected && self.begin_reconnect()
    }

    pub(super) fn begin_reconnect(&mut self) -> bool {
        if matches!(self.app_server_target, AppServerTarget::Embedded) {
            return false;
        }
        self.agent_views = Default::default();
        self.chat_widget.set_viewed_agent_id(/*agent_id*/ None);
        self.chat_widget
            .set_active_agent_label(/*active_agent_label*/ None);
        if !self.reconnect.offline {
            self.reconnect.offline = true;
            self.reconnect.failed = false;
            self.cancel_pending_key_chord();
            self.overlay = None;
            self.commit_animation = None;
            self.clear_recap_request(crate::app_event::RecapTrigger::Manual);
            self.chat_widget
                .handle_disconnected_key(KeyEvent::new(KeyCode::Null, KeyModifiers::NONE));
            self.reconnect.presentation = ReconnectPresentation::Conversation;
            self.chat_widget.pause_for_disconnect();
            self.startup_pending_protected_request = false;
            self.abort_all_thread_event_listeners();
            for (_, (_, task)) in self.dynamic_tool_tasks.drain() {
                task.abort();
            }
        }
        true
    }

    pub(super) async fn finish_reconnect(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        app_event_rx: &mut mpsc::UnboundedReceiver<AppEvent>,
        connected: Reconnected,
    ) -> Result<()> {
        let Reconnected {
            mut session,
            bootstrap,
            thread,
        } = connected;
        let displayed = self.current_displayed_thread_id();
        let mut input = self.chat_widget.capture_thread_input_state();
        if let Some(input) = input.as_mut() {
            input.recovered_queue = true;
        }
        self.store_active_thread_receiver().await;
        // Old request handles stay attached to the dead connection. Rotating the event channel
        // prevents their late completions from submitting follow-up operations on the new one.
        let (tx, rx) = mpsc::unbounded_channel();
        self.app_event_tx = AppEventSender::new(tx);
        *app_event_rx = rx;
        self.rate_limit_refresh_state.invalidate_recovery();
        session.inherit_task_tool_capabilities(app_server);
        *app_server = session;
        self.chat_widget.set_local_worktree_operations(
            !crate::uses_remote_workspace_or_environment(
                &self.app_server_target,
                self.environment_manager.as_ref(),
            ),
        );
        self.chat_widget.requires_openai_auth = bootstrap.requires_openai_auth;
        self.chat_widget.remote_connection =
            crate::status::remote_connection::remote_connection_status_value(
                &self.app_server_target,
                app_server.server_version(),
            );
        self.workspace_command_runner = Some(Arc::new(AppServerWorkspaceCommandRunner::new(
            app_server.request_handle(),
            app_server.app_server_platform_os(),
        )));
        self.file_search =
            FileSearchManager::new(self.config.cwd.to_path_buf(), self.app_event_tx.clone());
        self.model_catalog = Arc::new(
            ModelCatalog::new(bootstrap.available_models)
                .with_collaboration_modes(bootstrap.collaboration_modes),
        );
        self.pending_app_server_requests.clear();
        let pending_displayed_profile =
            displayed.is_some_and(|id| self.pending_server_profiles.contains_key(&id));
        if pending_displayed_profile {
            self.runtime_approval_policy_override = None;
            self.runtime_permission_profile_override = None;
        }
        // The displayed task was resumed above. Keep offscreen selections pending until those
        // tasks can be resumed from the server too; their old confirmations cannot arrive.
        if let Some(id) = displayed {
            self.pending_server_profiles.remove(&id);
        }
        self.pending_primary_events.clear();
        self.pending_hook_enabled_writes.clear();
        self.temporary_structured_requests.clear();
        self.pending_thread_titles.clear();
        self.sync_thread_title_progress();
        self.pending_startup_thread_start = false;
        // Move cached UI state into fresh channels. Old producers retain the old sender/store,
        // so their late requests cannot leak into recovery. Background threads attach on selection.
        for channel in self.thread_event_channels.values_mut() {
            let mut replacement = ThreadEventChannel::new(THREAD_EVENT_CHANNEL_CAPACITY);
            if channel.attachment() == ThreadEventAttachment::ExternalWriter {
                replacement.mark_external_writer();
            } else {
                replacement.mark_replay_only();
            }
            let mut store = std::mem::replace(
                &mut *channel.store.lock().await,
                ThreadEventStore::new(THREAD_EVENT_CHANNEL_CAPACITY),
            );
            store.pending_interactive_replay = Default::default();
            store.pending_interrupt_turn_id = None;
            store.active = false;
            store
                .buffer
                .retain(|event| matches!(event, ThreadBufferedEvent::Notification(_)));
            if let Some(input) = store.input_state.as_mut() {
                input.recovered_queue = true;
            }
            *replacement.store.lock().await = store;
            *channel = replacement;
        }
        if let Some(mut started) = thread {
            let id = started.session.thread_id;
            if !pending_displayed_profile
                && let Some(channel) = self.thread_event_channels.get(&id)
                && let Some(cached) = channel.store.lock().await.session.as_ref()
            {
                self.restore_runtime_permissions(&mut started.session, cached);
            }
            if self.primary_thread_id == Some(id) {
                self.primary_session_configured = Some(started.session.clone());
            }
            let channel = ThreadEventChannel::new(THREAD_EVENT_CHANNEL_CAPACITY);
            {
                let mut store = channel.store.lock().await;
                store.set_session(started.session, started.turns);
                store.input_state = input.clone();
            }
            self.thread_event_channels.insert(id, channel);
        }
        if let Some(id) = displayed
            && let Some((receiver, snapshot)) = self.activate_thread_for_replay(id).await
        {
            self.active_thread_id = Some(id);
            self.active_thread_rx = Some(receiver);
            self.recap.seed_from_turns(&snapshot.turns, Instant::now());
            self.render_thread_snapshot(
                tui, app_server, id, snapshot, /*resume_restored_queue*/ false,
            )?;
            self.config = self.chat_widget.config_ref().clone();
            self.refresh_pending_thread_approvals().await;
            if self.thread_unavailable(id) && !self.chat_widget.is_external_writer_view() {
                self.chat_widget.pause_unavailable_thread();
                self.chat_widget.add_info_message("This conversation is unavailable. Its cached transcript and draft remain here; input is paused.".into(), /*hint*/ None);
            } else {
                self.schedule_recap_check(id, Instant::now());
            }
        } else {
            self.active_thread_id = None;
            self.active_thread_rx = None;
            self.primary_thread_id = None;
            self.primary_session_configured = None;
            let init = self.chatwidget_init_for_forked_or_resumed_thread(
                self.config.clone(),
                /*initial_user_message*/ None,
            );
            self.replace_chat_widget(ChatWidget::new_with_app_event(init));
            self.chat_widget.restore_reconnected_input(input);
        }
        // Only accept fresh task-tool calls once this connection and its event queue are adopted.
        if let ThreadToolTransport::Mcp(server) = app_server.thread_tool_transport() {
            server.reconnect(app_server.request_handle(), self.app_event_tx.clone());
        }
        self.reconnect.offline = false;
        self.chat_widget.update_account_state(
            bootstrap.status_account_display,
            bootstrap.plan_type,
            bootstrap.has_chatgpt_account,
            matches!(bootstrap.auth_mode, Some(TelemetryAuthMode::Chatgpt)),
        );
        self.chat_widget.add_info_message(
            "Reconnected. No input was resent. Review uncertain submissions before retrying; recovered queues remain paused.".into(), /*hint*/ None,
        );
        Ok(())
    }
}
