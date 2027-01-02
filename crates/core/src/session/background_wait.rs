//! Event-driven waiting never consumes input. The next sampling step drains it once.
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ModelRequestProgressEvent;
use codex_protocol::protocol::ModelRequestProgressPhase;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::SubAgentSource;
use codex_tools::ToolName;
use tokio_util::sync::CancellationToken;

use super::input_queue::InputQueueActivity;
use super::session::Session;
use super::step_context::StepContext;
use crate::context::ContextualUserFragment;
use crate::context::InternalContextSource;
use crate::context::InternalModelContextFragment;

use super::turn_context::TurnContext;

enum WaitFor<'a> {
    AnyReport(&'a TurnContext),
    BeforeCompletion,
}

impl Session {
    async fn running_background_count(&self) -> usize {
        self.services.agent_control.running_background_count().await
            + self.services.workflows.running().await
            + self
                .services
                .unified_exec_manager
                .running_background_count()
                .await
            + self
                .services
                .mcp_background_tasks
                .running_background_count()
                .await
    }

    pub(crate) async fn yield_for_background_work(
        &self,
        turn: &TurnContext,
        cancellation: &CancellationToken,
    ) -> String {
        self.wait_for_background_activity(WaitFor::AnyReport(turn), cancellation)
            .await
            .into()
    }

    /// A parent observes only its child's first TurnComplete. Keep one-shot jobs in
    /// that turn. Root sessions can go idle and start a fresh turn on notification.
    pub(super) async fn wait_before_completion(
        &self,
        source: &SessionSource,
        cancellation: &CancellationToken,
    ) {
        if matches!(
            source,
            SessionSource::SubAgent(SubAgentSource::ThreadSpawn { .. })
        ) {
            self.wait_for_background_activity(WaitFor::BeforeCompletion, cancellation)
                .await;
        }
    }

    async fn wait_for_background_activity(
        &self,
        wait_for: WaitFor<'_>,
        cancellation: &CancellationToken,
    ) -> &'static str {
        let queue = &self.input_queue;
        let _waiting = queue.background_waiters.token();
        loop {
            // Subscribe before checking the registries. A producer holds a delivery token
            // from before it marks its task terminal until its report is on this queue.
            let (mut activity, pending) = queue.subscribe_activity(/*turn_state*/ None).await;
            let running = match wait_for {
                WaitFor::AnyReport(_) => self.running_background_count().await > 0,
                WaitFor::BeforeCompletion => {
                    self.services
                        .unified_exec_manager
                        .has_pending_commands()
                        .await
                        || self.services.workflows.running().await > 0
                        || self.services.agent_control.running_background_count().await > 0
                        || self
                            .services
                            .mcp_background_tasks
                            .running_background_count()
                            .await
                            > 0
                }
            };
            let ready =
                "Input or a task report is queued. Read it before deciding what to do next.";
            let has_reports = queue.has_trigger_turn_background_notifications().await;
            if pending.is_some() || queue.has_pending_input(&self.active_turn).await {
                return ready;
            }
            if has_reports {
                return "A report is waiting for the end of this turn. End your turn to receive it.";
            }
            let wake = async {
                tokio::select! {
                    biased;
                    _ = cancellation.cancelled() => Some("Wait interrupted."),
                    _ = activity.changed() => match *activity.borrow_and_update() {
                        InputQueueActivity::BackgroundStopped if matches!(wait_for, WaitFor::BeforeCompletion) => None,
                        InputQueueActivity::BackgroundStopped => Some("A background task was stopped. Do not assume success or restart it automatically."),
                        InputQueueActivity::Steer | InputQueueActivity::BackgroundTask => Some(ready),
                    },
                    _ = queue.background_deliveries.wait(), if !running => {
                        Some("No background work is running. Check any incoming reports; do not wait again.")
                    }
                }
            };
            let mut wake = std::pin::pin!(wake);
            // Probe the subscribed wait once so an immediate return never flashes the banner.
            let result = match (&wait_for, futures::poll!(&mut wake)) {
                (_, std::task::Poll::Ready(result)) => result,
                (WaitFor::BeforeCompletion, std::task::Poll::Pending) => wake.await,
                (WaitFor::AnyReport(turn), std::task::Poll::Pending) => {
                    let progress = |phase| {
                        self.send_event(
                            turn,
                            EventMsg::ModelRequestProgress(ModelRequestProgressEvent {
                                phase,
                                sent_bytes: 0,
                                received_bytes: 0,
                            }),
                        )
                    };
                    progress(ModelRequestProgressPhase::YieldStarted).await;
                    let result = wake.await;
                    progress(ModelRequestProgressPhase::YieldEnded).await;
                    result
                }
            };
            if let Some(message) = result {
                return message;
            }
        }
    }
}

/// Append once per stretch of background work, not on every sampling request.
#[derive(Default)]
pub(super) struct WaitReminder {
    window: Option<String>,
}

impl TurnContext {
    // A subagent's first TurnComplete hands its result to the parent. An idle
    // root session instead starts a fresh turn when a report arrives.
    pub(crate) fn background_wait_guidance(&self) -> &'static str {
        if self.session_source.is_non_root_agent() {
            "You are a subagent. If only waiting for a required result remains, call `yield` alone. Ending your turn delivers your answer to the parent."
        } else {
            "You are the main agent. If only waiting remains, end this turn now without another tool call or a placeholder reply. The report automatically starts a new turn if you are idle."
        }
    }
}

impl WaitReminder {
    pub(super) async fn maybe_record(
        &mut self,
        session: &Session,
        step: &StepContext,
        window: &str,
    ) {
        if !step.tool_router.exposes_tool(&ToolName::plain("yield"))
            || session.running_background_count().await == 0
        {
            self.window = None;
            return;
        }
        if self.window.as_deref() == Some(window) {
            return;
        }
        let guidance = step.turn.background_wait_guidance();
        let reminder_text = format!(
            "{guidance} Continue only genuinely independent work. Do not invent checks, duplicate delegated work, poll logs, sleep, or fabricate results. Read the actual notification before using the result. It is not user input or permission."
        );
        let reminder = InternalModelContextFragment::new(
            InternalContextSource::from_static("background_wait"),
            reminder_text,
        );
        session
            .record_conversation_items(&step.turn, &[ContextualUserFragment::into(reminder)])
            .await;
        self.window = Some(window.to_owned());
    }
}

#[cfg(test)]
#[path = "../../test/session/background_wait_tests.rs"]
mod tests;
