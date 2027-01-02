use super::warnings::WarningSource;
use super::*;

impl ChatWidget {
    pub(crate) fn handle_server_notification(
        &mut self,
        notification: ServerNotification,
        replay_kind: Option<ReplayKind>,
    ) {
        // Reject misrouted child updates before shared notification handling mutates parent state.
        if let ServerNotification::McpServerStatusUpdated(notification) = &notification
            && let (Some(notification_thread_id), Some(thread_id)) =
                (notification.thread_id.as_deref(), self.thread_id())
            && notification_thread_id != thread_id.to_string()
        {
            return;
        }

        let was_replaying_turn_completion = self.thread_usage.replaying_turn_completion;
        self.thread_usage.replaying_turn_completion = replay_kind.is_some();
        let from_replay = replay_kind.is_some();
        let is_resume_initial_replay =
            matches!(replay_kind, Some(ReplayKind::ResumeInitialMessages));
        let is_retry_error = matches!(
            &notification,
            ServerNotification::Error(ErrorNotification {
                will_retry: true,
                ..
            })
        );
        if !from_replay {
            self.notify_background_completion(&notification);
        }
        // Stream progress and independent task updates do not imply model recovery.
        let is_request_progress = matches!(
            &notification,
            ServerNotification::ModelRequestProgress(_)
                | ServerNotification::TerminalInteraction(_)
                | ServerNotification::SubagentTaskUpdated(_)
                | ServerNotification::SubagentToolCallProgress(_)
                | ServerNotification::McpTaskUpdated(_)
                | ServerNotification::WorkflowUpdated(_)
                | ServerNotification::McpToolCallProgress(_)
        );
        if !is_resume_initial_replay && !is_retry_error && !is_request_progress {
            self.restore_retry_status_header_if_present();
        }
        match notification {
            ServerNotification::ThreadTokenUsageUpdated(notification) => {
                let info = token_usage_info_from_app_server(notification.token_usage);
                if !from_replay && self.bottom_pane.is_task_running() {
                    let snapshot = self.status_state.on_banner_token_usage_updated(
                        info.total_token_usage.output_tokens,
                        info.last_token_usage.output_tokens,
                    );
                    self.bottom_pane.update_banner_metrics(snapshot);
                }
                self.set_token_info(Some(info));
            }
            ServerNotification::ThreadNameUpdated(notification) => {
                match ThreadId::from_string(&notification.thread_id) {
                    Ok(thread_id) => {
                        self.on_thread_name_updated(thread_id, notification.thread_name)
                    }
                    Err(err) => {
                        tracing::warn!(
                            thread_id = notification.thread_id,
                            error = %err,
                            "ignoring app-server ThreadNameUpdated with invalid thread_id"
                        );
                    }
                }
            }
            ServerNotification::ThreadGoalUpdated(notification) => {
                self.on_thread_goal_updated(notification.goal, notification.turn_id);
            }
            ServerNotification::ThreadGoalCleared(notification) => {
                self.on_thread_goal_cleared(notification.thread_id.as_str());
            }
            ServerNotification::ThreadSettingsUpdated(notification) => {
                self.on_thread_settings_updated(notification);
            }
            ServerNotification::TurnStarted(notification) => {
                self.turn_lifecycle.last_turn_id = Some(notification.turn.id);
                self.last_non_retry_error = None;
                if !matches!(replay_kind, Some(ReplayKind::ResumeInitialMessages)) {
                    self.warning_display_state.startup_complete = true;
                    self.on_task_started();
                }
            }
            ServerNotification::ModelRequestProgress(notification) => {
                use codex_app_server_protocol::ModelRequestProgressPhase;
                let current_turn = self.turn_lifecycle.last_turn_id.as_deref()
                    == Some(notification.turn_id.as_str());
                // A new request means the previous tool call returned. A text
                // delta can still belong to the stream that started the shell.
                if current_turn && notification.phase == ModelRequestProgressPhase::Sending {
                    self.clear_foreground_unified_exec_calls();
                }
                if !from_replay && current_turn && self.turn_lifecycle.agent_turn_running {
                    if notification.phase == ModelRequestProgressPhase::YieldStarted {
                        // The preceding streamed message may have hidden the working row.
                        self.restore_status_indicator_after_modal();
                    }
                    let was_yielding = self.status_state.is_yielding();
                    let snapshot = self.status_state.on_model_request_progress(
                        notification.phase,
                        notification.received_bytes,
                        Instant::now(),
                    );
                    self.bottom_pane.update_banner_metrics(snapshot);
                    if was_yielding != snapshot.yielding {
                        self.refresh_status_line();
                    }
                }
            }
            ServerNotification::TurnCompleted(notification) => {
                self.handle_turn_completed_notification(notification, replay_kind);
            }
            ServerNotification::ItemStarted(notification) => {
                self.handle_item_started_notification(notification, replay_kind);
            }
            ServerNotification::ItemCompleted(notification) => {
                self.handle_item_completed_notification(notification, replay_kind);
            }
            ServerNotification::AgentMessageDelta(notification) => {
                if !from_replay && self.bottom_pane.is_task_running() {
                    let snapshot = self
                        .status_state
                        .on_banner_text_delta(notification.delta.len(), Instant::now());
                    self.bottom_pane.update_banner_metrics(snapshot);
                }
                self.on_agent_message_delta(notification.delta);
            }
            ServerNotification::PlanDelta(notification) => {
                if !from_replay && self.bottom_pane.is_task_running() {
                    let snapshot = self
                        .status_state
                        .on_banner_text_delta(notification.delta.len(), Instant::now());
                    self.bottom_pane.update_banner_metrics(snapshot);
                }
                self.on_plan_delta(notification.delta);
            }
            ServerNotification::ReasoningSummaryTextDelta(notification) => {
                self.transcript
                    .reasoning
                    .for_item(&notification.item_id)
                    .summary
                    .push_str(&notification.delta);
                self.bump_active_cell_revision();
                if !from_replay && self.bottom_pane.is_task_running() {
                    let snapshot = self.status_state.on_banner_reasoning_summary_delta(
                        &notification.item_id,
                        notification.delta.len(),
                        Instant::now(),
                    );
                    self.bottom_pane.update_banner_metrics(snapshot);
                }
            }
            ServerNotification::ReasoningTextDelta(notification) => {
                self.transcript
                    .reasoning
                    .for_item(&notification.item_id)
                    .content
                    .push_str(&notification.delta);
                self.bump_active_cell_revision();
                if !from_replay && self.bottom_pane.is_task_running() {
                    let snapshot = self.status_state.on_banner_reasoning_raw_delta(
                        &notification.item_id,
                        notification.delta.len(),
                        Instant::now(),
                    );
                    self.bottom_pane.update_banner_metrics(snapshot);
                }
            }
            ServerNotification::ReasoningSummaryPartAdded(notification) => {
                let summary = &mut self
                    .transcript
                    .reasoning
                    .for_item(&notification.item_id)
                    .summary;
                if !summary.is_empty() {
                    summary.push_str("\n\n");
                }
            }
            ServerNotification::CommandExecutionOutputDelta(notification) => {
                self.on_exec_command_output_delta(&notification.item_id, &notification.delta);
            }
            ServerNotification::FileChangeOutputDelta(notification) => {
                self.on_patch_apply_output_delta(notification.item_id, notification.delta);
            }
            ServerNotification::TurnDiffUpdated(notification) => {
                self.on_turn_diff(notification.diff)
            }
            ServerNotification::TurnPlanUpdated(notification) => {
                self.on_plan_update(UpdatePlanArgs {
                    explanation: notification.explanation,
                    plan: notification
                        .plan
                        .into_iter()
                        .map(|step| UpdatePlanItemArg {
                            step: step.step,
                            status: match step.status {
                                TurnPlanStepStatus::Pending => UpdatePlanItemStatus::Pending,
                                TurnPlanStepStatus::InProgress => UpdatePlanItemStatus::InProgress,
                                TurnPlanStepStatus::Completed => UpdatePlanItemStatus::Completed,
                            },
                        })
                        .collect(),
                })
            }
            ServerNotification::HookStarted(notification) => {
                self.on_hook_started(notification.run);
            }
            ServerNotification::HookCompleted(notification) => {
                self.on_hook_completed(notification.run);
            }
            ServerNotification::Error(notification) => {
                if notification.will_retry {
                    if !from_replay {
                        self.on_stream_error(
                            notification.error.message,
                            notification.error.additional_details,
                            notification
                                .retry_after_ms
                                .map_or(Duration::ZERO, Duration::from_millis),
                        );
                    }
                } else {
                    self.last_non_retry_error = Some((
                        notification.turn_id.clone(),
                        notification.error.message.clone(),
                    ));
                    self.handle_non_retry_error(
                        notification.error.message,
                        notification.error.codex_error_info,
                    );
                }
            }
            ServerNotification::SkillsChanged(_) => {
                self.refresh_skills_for_current_cwd(/*force_reload*/ true);
            }
            ServerNotification::ModelRerouted(_)
            | ServerNotification::ModelVerification(_)
            | ServerNotification::ModelSafetyBufferingUpdated(_) => {}
            ServerNotification::AuthRecoveryStarted(notification) => {
                self.add_info_message(notification.message, /*hint*/ None)
            }
            ServerNotification::AuthRecoveryCompleted(notification) => {
                self.add_plain_history_lines(vec![
                    vec!["✓ ".green(), notification.message.into()].into(),
                ]);
            }
            ServerNotification::Warning(notification) => {
                self.on_server_warning(notification.message, WarningSource::Session);
            }
            ServerNotification::GuardianWarning(notification) => {
                if !notification
                    .message
                    .starts_with("Automatic approval review approved (")
                {
                    self.on_warning(notification.message);
                }
            }
            ServerNotification::StrictReviewRequired(_) => {
                self.app_event_tx.send(AppEvent::InsertHistoryCell(Box::new(
                    history_cell::new_warning_event(
                        "This request requires additional safety checks, some tool calls might take extra time"
                            .to_string(),
                    ),
                )));
                self.request_redraw();
            }
            ServerNotification::DeprecationNotice(notification) => {
                self.on_deprecation_notice(notification.summary, notification.details)
            }
            ServerNotification::ConfigWarning(notification) => {
                let message = notification
                    .details
                    .map(|details| format!("{}: {details}", notification.summary))
                    .unwrap_or(notification.summary);
                self.on_server_warning(message, WarningSource::Config);
            }
            ServerNotification::McpServerStatusUpdated(notification) => {
                self.on_mcp_server_status_updated(notification)
            }
            ServerNotification::McpToolCallProgress(notification) => {
                self.on_mcp_tool_call_progress(notification);
            }
            ServerNotification::McpTaskUpdated(notification) => {
                self.on_mcp_task_updated(notification);
            }
            ServerNotification::WorkflowUpdated(notification) => {
                self.on_workflow_updated(notification.task);
            }
            ServerNotification::SubagentToolCallProgress(notification) => {
                self.on_subagent_tool_call_progress(notification);
            }
            ServerNotification::SubagentTaskUpdated(notification) => {
                self.on_subagent_task_updated(notification);
            }
            ServerNotification::ItemGuardianApprovalReviewStarted(notification) => {
                self.on_guardian_review_notification(
                    notification.review_id,
                    notification.turn_id,
                    notification.started_at_ms,
                    notification.review,
                    /*completion*/ None,
                    notification.action,
                );
            }
            ServerNotification::ItemGuardianApprovalReviewCompleted(notification) => {
                self.on_guardian_review_notification(
                    notification.review_id,
                    notification.turn_id,
                    notification.started_at_ms,
                    notification.review,
                    Some((notification.completed_at_ms, notification.decision_source)),
                    notification.action,
                );
            }
            ServerNotification::ThreadClosed(_) => {
                if !from_replay {
                    self.on_shutdown_complete();
                }
            }
            ServerNotification::FileChangePatchUpdated(notification) => {
                if !from_replay && self.bottom_pane.is_task_running() {
                    let total_diff_bytes: usize = notification
                        .changes
                        .iter()
                        .map(|change| change.diff.len())
                        .sum();
                    let snapshot = self.status_state.on_banner_file_change_patch_updated(
                        &notification.item_id,
                        total_diff_bytes,
                        Instant::now(),
                    );
                    self.bottom_pane.update_banner_metrics(snapshot);
                }
            }
            // The executor emits empty stdin both at startup and during polls.
            // Neither event changes the foreground task or its banner.
            ServerNotification::TerminalInteraction(_)
            | ServerNotification::ServerRequestResolved(_)
            | ServerNotification::AccountUpdated(_)
            | ServerNotification::AccountRateLimitsUpdated(_)
            | ServerNotification::ThreadStarted(_)
            | ServerNotification::ThreadStatusChanged(_)
            | ServerNotification::ThreadRewound(_)
            | ServerNotification::ThreadQueueChanged(_)
            | ServerNotification::ThreadArchived(_)
            | ServerNotification::ThreadDeleted(_)
            | ServerNotification::ThreadUnarchived(_)
            | ServerNotification::RawResponseItemCompleted(_)
            | ServerNotification::RawResponseCompleted(_)
            | ServerNotification::CommandExecOutputDelta(_)
            | ServerNotification::ProcessOutputDelta(_)
            | ServerNotification::ProcessExited(_)
            | ServerNotification::McpServerEventStream(_)
            | ServerNotification::McpServerOauthLoginCompleted(_)
            | ServerNotification::EnvironmentConnected(_)
            | ServerNotification::EnvironmentDisconnected(_)
            | ServerNotification::FsChanged(_)
            | ServerNotification::TurnModerationMetadata(_)
            | ServerNotification::FuzzyFileSearchSessionUpdated(_)
            | ServerNotification::FuzzyFileSearchSessionCompleted(_)
            | ServerNotification::WindowsWorldWritableWarning(_)
            | ServerNotification::WindowsSandboxSetupCompleted(_)
            | ServerNotification::AccountLoginCompleted(_)
            | ServerNotification::ProjectChanged(_)
            | ServerNotification::ThreadProjectUpdated(_) => {}
            ServerNotification::ContextCompacted(_) => {}
        }
        self.thread_usage.replaying_turn_completion = was_replaying_turn_completion;
    }

    pub(super) fn handle_turn_completed_notification(
        &mut self,
        notification: TurnCompletedNotification,
        replay_kind: Option<ReplayKind>,
    ) {
        if replay_kind.is_none()
            && self.turn_lifecycle.last_turn_id.as_deref() != Some(notification.turn.id.as_str())
        {
            // Completion from a discarded runtime can arrive after rewind or a newer turn.
            // It must not finish the new turn or restore its prompt under the old turn's id.
            return;
        }
        // User-message dedupe only suppresses the app-server echo of a prompt
        // this TUI already rendered locally. Once that turn ends, another
        // client can submit the same text and it still needs its own user cell.
        self.last_rendered_user_message_display = None;
        let was_replaying_turn_completion = self.thread_usage.replaying_turn_completion;
        self.thread_usage.replaying_turn_completion = replay_kind.is_some();
        match notification.turn.status {
            TurnStatus::Completed => {
                let last_agent_message =
                    notification
                        .turn
                        .items
                        .iter()
                        .rev()
                        .find_map(|item| match item {
                            ThreadItem::AgentMessage {
                                id,
                                text,
                                phase: Some(MessagePhase::FinalAnswer) | None,
                                ..
                            } => Some((item.clone(), id.clone(), text.clone())),
                            _ => None,
                        });
                if let Some((item, id, _)) = &last_agent_message
                    && self
                        .transcript
                        .last_completed_agent_message
                        .as_ref()
                        .is_none_or(|(turn_id, item_id)| {
                            turn_id != &notification.turn.id || item_id != id
                        })
                {
                    self.handle_thread_item(
                        item.clone(),
                        notification.turn.id.clone(),
                        replay_kind
                            .map_or(ThreadItemRenderSource::Live, ThreadItemRenderSource::Replay),
                    );
                }
                self.last_non_retry_error = None;
                self.on_task_complete(
                    last_agent_message.map(|(_, _, text)| text),
                    notification.turn.duration_ms,
                    replay_kind.is_some(),
                );
            }
            TurnStatus::Interrupted => {
                self.last_non_retry_error = None;
                let reason = if self
                    .turn_lifecycle
                    .take_budget_limited(notification.turn.id.as_str())
                {
                    TurnAbortReason::BudgetLimited
                } else {
                    TurnAbortReason::Interrupted
                };
                self.on_interrupted_turn(reason);
            }
            TurnStatus::Failed => {
                if let Some(error) = notification.turn.error {
                    if self.last_non_retry_error.as_ref()
                        == Some(&(notification.turn.id.clone(), error.message.clone()))
                    {
                        self.last_non_retry_error = None;
                    } else {
                        self.handle_non_retry_error(error.message, error.codex_error_info);
                    }
                } else {
                    self.last_non_retry_error = None;
                    self.finalize_turn();
                    self.request_redraw();
                    self.maybe_send_next_queued_input();
                }
            }
            TurnStatus::InProgress => {}
        }
        self.thread_usage.replaying_turn_completion = was_replaying_turn_completion;
    }

    fn handle_item_started_notification(
        &mut self,
        notification: ItemStartedNotification,
        replay_kind: Option<ReplayKind>,
    ) {
        if replay_kind.is_none()
            && self.turn_lifecycle.last_turn_id.as_deref() == Some(notification.turn_id.as_str())
            && thread_item_has_effective_model_output(&notification.item)
        {
            self.transcript.saw_effective_model_output_this_turn = true;
        }
        if replay_kind.is_none() && self.bottom_pane.is_task_running() {
            match &notification.item {
                ThreadItem::Reasoning { id, .. } => {
                    self.transcript
                        .reasoning
                        .for_item(id)
                        .started_at
                        .get_or_insert_with(Instant::now);
                    let snapshot = self
                        .status_state
                        .on_banner_reasoning_started(Instant::now());
                    self.bottom_pane.update_banner_metrics(snapshot);
                }
                ThreadItem::CommandExecution {
                    source: ExecCommandSource::UnifiedExecInteraction,
                    ..
                } => {}
                ThreadItem::CommandExecution { .. }
                | ThreadItem::FileChange { .. }
                | ThreadItem::McpToolCall { .. }
                | ThreadItem::DynamicToolCall { .. }
                | ThreadItem::WebSearch(_)
                | ThreadItem::Sleep(_)
                | ThreadItem::ImageView { .. }
                | ThreadItem::ImageGeneration(_)
                | ThreadItem::SubagentToolCall { .. } => {
                    let snapshot = self
                        .status_state
                        .on_banner_tool_activity_started(notification.item.id(), Instant::now());
                    self.bottom_pane.update_banner_metrics(snapshot);
                }
                _ => {}
            }
        }
        match notification.item {
            ThreadItem::ContextCompaction { id }
                if !matches!(replay_kind, Some(ReplayKind::ResumeInitialMessages)) =>
            {
                // Buffered starts reconstruct an in-flight compaction when switching tasks.
                let elapsed = if replay_kind == Some(ReplayKind::ThreadSnapshot) {
                    let elapsed_ms = chrono::Utc::now()
                        .timestamp_millis()
                        .saturating_sub(notification.started_at_ms)
                        .max(0);
                    Duration::from_millis(elapsed_ms as u64)
                } else {
                    Duration::ZERO
                };
                if replay_kind.is_none() {
                    self.start_compaction_status();
                }
                self.on_context_compaction_started(id, elapsed);
            }
            item @ ThreadItem::CommandExecution { .. } => self.on_command_execution_started(item),
            ThreadItem::FileChange { changes, .. } => {
                self.on_patch_apply_begin(file_update_changes_to_display(changes));
                if replay_kind.is_none() && self.bottom_pane.is_task_running() {
                    self.restore_status_indicator_after_modal();
                }
            }
            item @ ThreadItem::McpToolCall { .. } => self.on_mcp_tool_call_started(item),
            ThreadItem::WebSearch(item) => {
                self.on_web_search_begin(item.id);
            }
            ThreadItem::ImageGeneration(item) => {
                self.on_image_generation_begin(item.id);
            }
            ThreadItem::Sleep(_) if replay_kind.is_none() && self.bottom_pane.is_task_running() => {
                self.restore_status_indicator_after_modal();
            }
            item @ ThreadItem::SubagentToolCall { .. } => self.on_subagent_tool_call_started(item),
            ThreadItem::EnteredReviewMode { review, .. } if replay_kind.is_none() => {
                self.enter_review_mode_with_hint(review, /*from_replay*/ false);
            }
            _ => {}
        }
    }

    fn handle_item_completed_notification(
        &mut self,
        notification: ItemCompletedNotification,
        replay_kind: Option<ReplayKind>,
    ) {
        if replay_kind.is_none()
            && self.turn_lifecycle.last_turn_id.as_deref() == Some(notification.turn_id.as_str())
            && thread_item_has_effective_model_output(&notification.item)
        {
            self.transcript.saw_effective_model_output_this_turn = true;
        }
        let is_context_compaction =
            matches!(&notification.item, ThreadItem::ContextCompaction { .. });
        if replay_kind.is_none() && self.bottom_pane.is_task_running() {
            if matches!(&notification.item, ThreadItem::Reasoning { .. }) {
                let snapshot = self
                    .status_state
                    .on_banner_reasoning_completed(Instant::now());
                self.bottom_pane.update_banner_metrics(snapshot);
            } else if let Some(snapshot) = self
                .status_state
                .on_banner_tool_completed(notification.item.id())
            {
                self.bottom_pane.update_banner_metrics(snapshot);
            }
        }
        match notification.item {
            item @ ThreadItem::CommandExecution { .. } => self.on_command_execution_completed(item),
            item => self.handle_thread_item(
                item,
                notification.turn_id,
                replay_kind.map_or(ThreadItemRenderSource::Live, ThreadItemRenderSource::Replay),
            ),
        }
        if is_context_compaction && replay_kind.is_none() {
            self.finish_compaction_status();
        }
    }
}

fn thread_item_has_effective_model_output(item: &ThreadItem) -> bool {
    match item {
        ThreadItem::UserMessage { .. }
        | ThreadItem::HookPrompt { .. }
        | ThreadItem::Reasoning { .. }
        | ThreadItem::ContextCompaction { .. } => false,
        ThreadItem::AgentMessage { text, .. } | ThreadItem::Plan { text, .. } => {
            !text.trim().is_empty()
        }
        ThreadItem::CommandExecution { source, .. } => match source {
            ExecCommandSource::Agent
            | ExecCommandSource::UnifiedExecStartup
            | ExecCommandSource::UnifiedExecInteraction => true,
            ExecCommandSource::UserShell => false,
        },
        ThreadItem::FunctionCallOutput { .. }
        | ThreadItem::FileChange { .. }
        | ThreadItem::McpToolCall { .. }
        | ThreadItem::DynamicToolCall { .. }
        | ThreadItem::SubagentToolCall { .. }
        | ThreadItem::WebSearch(_)
        | ThreadItem::ImageView { .. }
        | ThreadItem::Sleep(_)
        | ThreadItem::ImageGeneration(_)
        | ThreadItem::EnteredReviewMode { .. }
        | ThreadItem::ExitedReviewMode { .. } => true,
    }
}
