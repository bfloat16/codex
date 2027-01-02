//! Panel navigation changes what is painted. The primary widget, receiver, composer,
//! approval routing and turn queue keep running even while a child is visible.

use super::resize_reflow::trailing_run_start;
use super::*;
use codex_app_server_protocol::SubagentTaskStatus;

#[derive(Default)]
pub(super) struct AgentViews {
    selected: Option<ThreadId>,
    views: HashMap<ThreadId, Box<AgentView>>,
}

pub(super) struct AgentView {
    pub(super) widget: ChatWidget,
    pub(super) screen: OwnedScreen,
    events: mpsc::UnboundedReceiver<AppEvent>,
    animating: bool,
    needs_thread_metadata: bool,
    finished: Option<Instant>,
}

impl AgentViews {
    pub(super) fn selected_mut(&mut self) -> Option<&mut AgentView> {
        self.views.get_mut(&self.selected?).map(Box::as_mut)
    }

    pub(super) fn viewing(&self) -> bool {
        self.selected.is_some()
    }

    pub(super) fn select(&mut self, next: Option<ThreadId>) {
        if let Some(view) = self.selected_mut()
            && view.finished.is_some()
        {
            view.finished = Some(Instant::now());
        }
        self.selected = next;
    }

    pub(super) fn tick(&mut self) {
        self.views.retain(|id, view| {
            Some(*id) == self.selected
                || view
                    .finished
                    .is_none_or(|at| at.elapsed() < crate::bottom_pane::AGENT_RETENTION)
        });
        for view in self.views.values_mut().filter(|view| view.animating) {
            view.widget.on_commit_tick();
            view.drain();
            if view.animating {
                view.widget
                    .frame_requester
                    .schedule_frame_in(COMMIT_ANIMATION_TICK);
            }
        }
    }
}

impl AgentView {
    // The parent and child have independent event streams. A stop or disconnect
    // can leave only the parent's terminal task update. Keep late output routable.
    fn note_finished(&mut self) {
        self.finished = Some(Instant::now());
        if self.widget.is_agent_turn_running() {
            self.widget.pause_unavailable_thread();
        }
    }

    fn notify(&mut self, notification: &ServerNotification) {
        // Child activity drives its own banner counters. End-of-turn effects (desktop
        // notifications, queued inputs and usage refreshes) belong to the parent.
        let replay = match notification {
            ServerNotification::TurnStarted(_) => {
                self.finished = None;
                None
            }
            ServerNotification::TurnCompleted(_) => {
                self.finished = Some(Instant::now());
                self.animating = false;
                Some(ReplayKind::ThreadSnapshot)
            }
            ServerNotification::ThreadClosed(_) => {
                self.note_finished();
                return;
            }
            ServerNotification::ThreadSettingsUpdated(_) => {
                self.needs_thread_metadata = false;
                None
            }
            ServerNotification::ThreadNameUpdated(_)
            | ServerNotification::ItemStarted(_)
            | ServerNotification::ItemCompleted(_)
            | ServerNotification::AgentMessageDelta(_)
            | ServerNotification::PlanDelta(_)
            | ServerNotification::ModelRequestProgress(_)
            | ServerNotification::ThreadTokenUsageUpdated(_)
            | ServerNotification::ReasoningSummaryTextDelta(_)
            | ServerNotification::ReasoningTextDelta(_)
            | ServerNotification::ReasoningSummaryPartAdded(_)
            | ServerNotification::CommandExecutionOutputDelta(_)
            | ServerNotification::McpToolCallProgress(_)
            | ServerNotification::TurnPlanUpdated(_)
            | ServerNotification::SubagentToolCallProgress(_)
            | ServerNotification::FileChangePatchUpdated(_) => None,
            ServerNotification::Error(_) | ServerNotification::Warning(_) => {
                Some(ReplayKind::ThreadSnapshot)
            }
            _ => return,
        };
        self.widget
            .handle_server_notification(notification.clone(), replay);
        self.drain();
    }

    // This private receiver prevents delayed child cells, operations or animation
    // stops from ever landing in the main conversation's event queue.
    fn drain(&mut self) {
        let viewport = &mut self.screen.viewport;
        while let Ok(event) = self.events.try_recv() {
            match event {
                AppEvent::InsertHistoryCell(cell) => viewport.push_cell(cell.into()),
                AppEvent::StartCommitAnimation => self.animating = true,
                AppEvent::StopCommitAnimation => self.animating = false,
                AppEvent::ConsolidateAgentMessage {
                    source,
                    cwd,
                    inline_visualization_context,
                    ..
                } => {
                    let start =
                        trailing_run_start::<history_cell::AgentMessageCell>(viewport.cells());
                    viewport.consolidate_tail(
                        start,
                        Arc::new(
                            history_cell::AgentMarkdownCell::new_with_inline_visualizations(
                                source,
                                &cwd,
                                inline_visualization_context,
                            ),
                        ),
                    );
                    self.widget.note_stream_consolidation_completed();
                }
                AppEvent::ConsolidateProposedPlan(source) => {
                    let start = trailing_run_start::<history_cell::ProposedPlanStreamCell>(
                        viewport.cells(),
                    );
                    viewport.consolidate_tail(
                        start,
                        Arc::new(history_cell::new_proposed_plan(
                            source,
                            self.widget.current_working_directory(),
                        )),
                    );
                    self.widget.note_stream_consolidation_completed();
                }
                _ => {}
            }
        }
    }
}

impl App {
    fn create_agent_view(&self, session: ThreadSessionState) -> Box<AgentView> {
        let init = self.chatwidget_init_for_forked_or_resumed_thread(
            self.config.clone(),
            /*initial_user_message*/ None,
        );
        let (widget, events) = ChatWidget::new_agent_view(init, session);
        let screen = OwnedScreen::new(&widget, self.keymap.pager.clone());
        Box::new(AgentView {
            widget,
            screen,
            events,
            animating: false,
            needs_thread_metadata: false,
            finished: None,
        })
    }

    pub(super) fn observe_agent_event(&mut self, id: ThreadId, notification: &ServerNotification) {
        if self.primary_thread_id != Some(id) {
            if let Some(view) = self.agent_views.views.get_mut(&id) {
                view.notify(notification);
            }
            return;
        }
        let ServerNotification::SubagentTaskUpdated(update) = notification else {
            return;
        };
        let task = &update.task;
        let Ok(child) = ThreadId::from_string(&task.agent_id) else {
            return;
        };
        if task.status != SubagentTaskStatus::Running {
            if let Some(view) = self.agent_views.views.get_mut(&child) {
                view.note_finished();
            }
            return;
        }
        if let Some(view) = self.agent_views.views.get_mut(&child) {
            view.finished = None;
            return;
        }
        let Some(mut session) = self.primary_session_configured.clone() else {
            return;
        };
        session.thread_id = child;
        session.thread_name = task.name.clone().or_else(|| Some(task.agent_type.clone()));
        session.reasoning_effort = None;
        session.forked_from_id = None;
        session.fork_parent_title = None;
        session.message_history = None;
        session.collaboration_mode = None;
        session.rollout_path = task.output_file.as_ref().map(PathBuf::from);
        if let Some(model) = &task.model {
            session.model.clone_from(model);
        }
        if let Some(path) = &task.worktree_path
            && let Ok(cwd) = AbsolutePathBuf::from_absolute_path(path)
        {
            session.set_cwd_retargeting_implicit_runtime_workspace_root(cwd);
        }
        let mut view = self.create_agent_view(session);
        view.needs_thread_metadata = true;
        self.agent_views.views.insert(child, view);
    }

    pub(super) async fn show_agent_view(
        &mut self,
        tui: &mut tui::Tui,
        server: &mut AppServerSession,
        id: ThreadId,
    ) -> Result<()> {
        if Some(id) == self.primary_thread_id {
            self.leave_agent_view(tui);
            return Ok(());
        }
        if self.agent_views.views.get(&id).is_none_or(|view| {
            view.finished.is_some()
                && view.screen.viewport.cells().is_empty()
                && view.widget.active_cell_render_key().is_none()
        }) {
            // A task discovered after reconnect may predate this client's live feed.
            // Load it without taking the writer lease or resuming its conversation.
            let started = server
                .read_thread_for_viewing(&self.config, &self.local_settings, id)
                .await?;
            let mut view = self.create_agent_view(started.session);
            view.widget
                .replay_thread_turns(started.turns, ReplayKind::ThreadSnapshot);
            view.drain();
            if !view.widget.is_agent_turn_running() {
                view.finished = Some(Instant::now());
            }
            self.agent_views.views.insert(id, view);
        } else if let Some(view) = self.agent_views.views.get_mut(&id)
            && view.needs_thread_metadata
            && let Ok(thread) = server.thread_read(id, /*include_turns*/ false).await
        {
            // Live task summaries omit reasoning effort. Read metadata without
            // resuming the thread or replacing its in-flight transcript.
            if let Some(model) = thread.model
                && model != view.widget.current_model()
            {
                view.widget.set_model(&model);
            }
            view.widget.set_reasoning_effort(thread.reasoning_effort);
            view.needs_thread_metadata = false;
        }
        self.agent_views.select(Some(id));
        self.chat_widget.set_viewed_agent_id(Some(id.to_string()));
        self.chat_widget
            .set_active_agent_label(Some("Input to main · Esc to return".into()));
        tui.frame_requester().schedule_frame();
        Ok(())
    }

    pub(super) fn leave_agent_view(&mut self, tui: &mut tui::Tui) {
        self.agent_views.select(/*next*/ None);
        self.chat_widget.set_viewed_agent_id(/*agent_id*/ None);
        self.chat_widget.set_active_agent_label(/*label*/ None);
        if self.owned_screen.is_none() {
            self.schedule_immediate_resize_reflow(tui);
        }
        tui.frame_requester().schedule_frame();
    }

    pub(super) fn visible_screen_mut(&mut self) -> Option<&mut OwnedScreen> {
        self.agent_views
            .selected_mut()
            .map(|view| &mut view.screen)
            .or(self.owned_screen.as_mut())
    }
}
