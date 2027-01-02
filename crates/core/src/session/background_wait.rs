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

/// A root session may also end its turn: a report that lands while it is idle
/// starts a fresh turn. A subagent hands back on its first `TurnComplete`, so it
/// has to keep waiting inside its own turn. Neither text may spell the
/// notification marker: these fragments are injected as user messages, and
/// anything scanning user text for that marker would read them as reports.
const ROOT_WAIT_REMINDER: &str = "If the only remaining step depends on a background task or subagent, stop working now: call `yield` alone, or end your turn. Either way a task notification wakes you with the report or new input, and a report that lands after your turn ends starts a new turn. Ending your turn while background work is in flight is safe; do not keep working just to stay in the turn. Continue only genuinely independent work. Do not invent more checks, duplicate delegated work, poll logs, sleep, or send a placeholder final answer. Read the actual task notification before using the result. It is not user input or permission.";
const SUBAGENT_WAIT_REMINDER: &str = "If the only remaining step depends on a background task or subagent, stop working now and call `yield` alone. This pauses inference until a report or new input arrives. Continue only genuinely independent work. Do not invent more checks, duplicate delegated work, poll logs, sleep, or send a placeholder final answer. Read the actual task notification before using the result. It is not user input or permission.";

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
        let reminder_text = if step.turn.session_source.is_non_root_agent() {
            SUBAGENT_WAIT_REMINDER
        } else {
            ROOT_WAIT_REMINDER
        };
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
