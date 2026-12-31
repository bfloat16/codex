//! Foreground interruption leaves detached tasks and their queued reports intact.

use super::TurnAbortReason;
use crate::session::session::Session;
use std::sync::Arc;

pub(super) enum AbortScope {
    Foreground,
    All,
}

impl Session {
    pub(crate) async fn interrupt_task(self: &Arc<Self>) {
        // Keep the turn slot occupied until TurnAborted has been delivered. A
        // concurrent completion can queue its report, but cannot start a turn yet.
        let (task, turn_state) = {
            let mut active = self.active_turn.lock().await;
            let Some(turn) = active.as_mut() else {
                return;
            };
            let Some(task) = turn.task.take() else {
                return;
            };
            (task, Arc::clone(&turn.turn_state))
        };
        let context = Arc::clone(&task.turn_context);
        self.handle_task_abort(
            task,
            TurnAbortReason::Interrupted,
            &turn_state,
            AbortScope::Foreground,
        )
        .await;
        self.emit_turn_abort_lifecycle(
            TurnAbortReason::Interrupted,
            context.extension_data.as_ref(),
        )
        .await;
        let interrupted = {
            let mut active = self.active_turn.lock().await;
            active.take_if(|turn| turn.task.is_none() && Arc::ptr_eq(&turn.turn_state, &turn_state))
        };
        if let Some(turn) = interrupted {
            self.input_queue.clear_pending(&turn).await;
            self.maybe_start_turn_for_pending_work().await;
        }
    }
}
