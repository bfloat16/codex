//! Wait for background reports without consuming input or polling any task.
use std::time::Duration;

use codex_tools::ToolName;
use tokio_util::sync::CancellationToken;

use super::input_queue::InputQueueActivity;
use super::session::Session;
use super::step_context::StepContext;
use crate::context::ContextualUserFragment;
use crate::context::InternalContextSource;
use crate::context::InternalModelContextFragment;

// Return control 30 seconds before the usual five-minute prompt cache expires. This is
// a checkpoint, not a deadline for any of the underlying tasks.
const WAIT_LIMIT: Duration = Duration::from_secs(270);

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
        cancellation: &CancellationToken,
    ) -> String {
        // Subscribe before checking either the queue or the registries. The normal
        // next-step drain must still deliver the actual notification exactly once.
        let queue = &self.input_queue;
        let (mut activity, pending) = queue.subscribe_activity(/*turn_state*/ None).await;
        let running = self.running_background_count().await;
        let has_reports = queue.has_trigger_turn_background_notifications().await;
        let ready = "Input or a task report is queued. Read it before deciding what to do next.";
        if pending.is_some() || queue.has_pending_input(&self.active_turn).await {
            return ready.into();
        }
        if has_reports {
            return "A report is waiting for the end of this turn. End your turn to receive it."
                .into();
        }
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => "Wait interrupted.".into(),
            _ = activity.changed() => match *activity.borrow_and_update() {
                InputQueueActivity::BackgroundStopped => "A background task was stopped. Do not assume success or restart it automatically.".into(),
                InputQueueActivity::Steer | InputQueueActivity::BackgroundTask => ready.into(),
            },
            _ = queue.background_deliveries.wait(), if running == 0 => {
                "No background work is running. Check any incoming reports; do not wait again.".into()
            }
            _ = tokio::time::sleep(WAIT_LIMIT) => {
                let count = self.running_background_count().await;
                if count == 0 {
                    "No background work is running. Check incoming reports.".into()
                } else {
                    format!("Wait checkpoint: {count} background tasks still running. No result is implied. Yield again only if still blocked.")
                }
            }
        }
    }
}

/// Append once per stretch of background work, not on every sampling request.
#[derive(Default)]
pub(super) struct WaitReminder {
    window: Option<String>,
}

impl WaitReminder {
    pub(super) async fn maybe_record(
        &mut self,
        session: &Session,
        step: &StepContext,
        window: &str,
    ) {
        if step.turn.session_source.is_non_root_agent()
            || !step.tool_router.exposes_tool(&ToolName::plain("yield"))
            || session.running_background_count().await == 0
        {
            self.window = None;
            return;
        }
        if self.window.as_deref() == Some(window) {
            return;
        }
        let reminder = InternalModelContextFragment::new(
            InternalContextSource::from_static("background_wait"),
            "While background work is pending, continue independent work or end your turn to receive a notification. If you need a report before replying and have nothing else to do, call `yield` alone. Do not sleep, poll, re-read logs to wait, repeat the work, or predict results. A task notification is not user input or permission.",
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
