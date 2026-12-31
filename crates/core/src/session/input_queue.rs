use crate::context::BackgroundTaskNotification;
use crate::context::ContextualUserFragment;
use crate::state::ActiveTurn;
use crate::state::TurnState;
use codex_history::ResponseItemEnvelope;
use codex_protocol::models::ResponseItem;
use codex_protocol::turn_input::TurnStartOptions;
use codex_protocol::user_input::UserInput;
use serde::Deserialize;
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use tokio::sync::Mutex;
use tokio::sync::watch;
use tokio_util::task::TaskTracker;

/// Input consumed by a regular turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum TurnInput {
    UserInput {
        content: Vec<UserInput>,
        client_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        acceptance_order: Option<u64>,
    },
    FunctionCallOutput(ResponseItem),
    // Preserve the existing serialized format while carrying injection API metadata
    // through the in-memory queue.
    ResponseItem(#[serde(with = "turn_input_response_item")] ResponseItemEnvelope),
}

mod turn_input_response_item {
    use super::ResponseItem;
    use super::ResponseItemEnvelope;
    use serde::Deserialize;
    use serde::Deserializer;
    use serde::Serialize;
    use serde::Serializer;
    use serde::ser::Error as _;

    pub(super) fn serialize<S>(
        item: &ResponseItemEnvelope,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        if item.metadata.is_some() {
            return Err(S::Error::custom(
                "annotated response items cannot cross the turn-input serialization boundary",
            ));
        }
        item.item.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<ResponseItemEnvelope, D::Error>
    where
        D: Deserializer<'de>,
    {
        ResponseItem::deserialize(deserializer).map(ResponseItemEnvelope::new)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InputQueueActivity {
    Steer,
    BackgroundTask,
    BackgroundStopped,
}

/// Priority for background task notifications in `InputQueue`.
///
/// `Next` notifications are drained mid-turn right before the next model request
/// while a turn is actively running. `Later` notifications wait until the active
/// turn completes before waking the session.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum NotificationPriority {
    Next = 0,
    Later = 1,
}

struct PendingBackgroundNotification {
    notification: BackgroundTaskNotification,
    priority: NotificationPriority,
}

/// Turn-local pending input storage owned by the input queue flow.
#[derive(Default)]
pub(crate) struct TurnInputQueue {
    items: Vec<TurnInput>,
}

/// Session-scoped pending input storage for steers and background task notifications.
pub(crate) struct InputQueue {
    activity_tx: watch::Sender<InputQueueActivity>,
    // A foreground interrupt ends a turn, but only session teardown, rewind or a
    // hard abort should suppress delivery from detached tasks.
    pub(super) background_blocked: AtomicBool,
    /// Cover the handoff between a task leaving its running registry and its
    /// report reaching the queue. Each producer holds a token across that gap.
    pub(crate) background_deliveries: TaskTracker,
    /// Scoped tokens distinguish an intentional wait from a stalled child.
    pub(crate) background_waiters: TaskTracker,
    background_notifications: Mutex<VecDeque<PendingBackgroundNotification>>,
    background_followup_output_schema: Mutex<Option<serde_json::Value>>,
}

impl InputQueue {
    pub(crate) fn new() -> Self {
        let (activity_tx, _) = watch::channel(InputQueueActivity::Steer);
        // A closed tracker still accepts tokens, but wait() resolves when empty.
        let background_deliveries = TaskTracker::new();
        background_deliveries.close();
        Self {
            activity_tx,
            background_blocked: AtomicBool::new(false),
            background_deliveries,
            background_waiters: TaskTracker::new(),
            background_notifications: Mutex::new(VecDeque::new()),
            background_followup_output_schema: Mutex::new(None),
        }
    }

    pub(crate) async fn subscribe_activity(
        &self,
        turn_state: Option<&Mutex<TurnState>>,
    ) -> (
        watch::Receiver<InputQueueActivity>,
        Option<InputQueueActivity>,
    ) {
        let activity_rx = self.activity_tx.subscribe();
        let has_pending_steer = if let Some(turn_state) = turn_state {
            turn_state.lock().await.pending_input.has_pending_input()
        } else {
            false
        };
        let pending_activity = if has_pending_steer {
            Some(InputQueueActivity::Steer)
        } else if self
            .has_pending_background_notifications(NotificationPriority::Next)
            .await
        {
            Some(InputQueueActivity::BackgroundTask)
        } else {
            None
        };
        (activity_rx, pending_activity)
    }

    // Explicit stops can suppress the normal completion notification. Release
    // an active waiter without manufacturing a report or starting another turn.
    pub(crate) fn notify_background_stop(&self) {
        self.activity_tx
            .send_replace(InputQueueActivity::BackgroundStopped);
    }

    pub(crate) fn background_blocked(&self) -> bool {
        self.background_blocked.load(Ordering::Acquire)
    }

    pub(crate) async fn enqueue_background_notification(
        &self,
        mut notification: BackgroundTaskNotification,
        priority: NotificationPriority,
    ) {
        let mut queue = self.background_notifications.lock().await;
        if self.background_blocked() {
            return;
        }
        // A slow or suspended model must not accumulate an unbounded stream.
        // Retain the first events and the most recent one, never evict terminal notices.
        if notification.monitor_event.is_some() {
            let mut pending = queue.iter().enumerate().filter(|(_, item)| {
                item.notification.monitor_event.is_some()
                    && item.notification.task_id == notification.task_id
            });
            if let Some((index, _)) = pending.nth(7) {
                queue.remove(index);
                notification.action_hint =
                    Some("Some intermediate monitor events were omitted.".into());
            }
        }
        queue.push_back(PendingBackgroundNotification {
            notification,
            priority,
        });
        drop(queue);
        // Only wake mid-turn activity listeners (such as `clock.sleep`) for
        // `Next`-priority notifications that will actually be drained mid-turn.
        if priority == NotificationPriority::Next {
            self.activity_tx
                .send_replace(InputQueueActivity::BackgroundTask);
        }
    }

    pub(crate) async fn has_pending_background_notifications(
        &self,
        max_priority: NotificationPriority,
    ) -> bool {
        self.background_notifications
            .lock()
            .await
            .iter()
            .any(|item| item.priority <= max_priority)
    }

    pub(crate) async fn has_trigger_turn_background_notifications(&self) -> bool {
        !self.background_notifications.lock().await.is_empty()
    }

    pub(crate) async fn drain_background_notifications(
        &self,
        max_priority: NotificationPriority,
    ) -> Vec<TurnInput> {
        let mut queue = self.background_notifications.lock().await;
        let mut drained = Vec::new();
        let mut remaining = VecDeque::with_capacity(queue.len());
        while let Some(item) = queue.pop_front() {
            if item.priority <= max_priority {
                drained.push(TurnInput::ResponseItem(ResponseItemEnvelope::new(
                    ContextualUserFragment::into(item.notification),
                )));
            } else {
                remaining.push_back(item);
            }
        }
        *queue = remaining;
        drained
    }

    pub(crate) async fn set_background_followup_output_schema(
        &self,
        schema: Option<serde_json::Value>,
    ) {
        *self.background_followup_output_schema.lock().await = schema;
    }

    pub(crate) async fn take_background_followup_output_schema(&self) -> Option<serde_json::Value> {
        self.background_followup_output_schema.lock().await.take()
    }

    pub(crate) async fn clear_background_notifications(&self) {
        self.background_notifications.lock().await.clear();
        *self.background_followup_output_schema.lock().await = None;
    }

    /// Discards all pending steers and background task notifications so
    /// post-rewind turns never inherit queued inputs from reverted turns.
    pub(crate) async fn clear_all_pending_for_rewind(
        &self,
        active_turn: &Mutex<Option<ActiveTurn>>,
    ) {
        self.clear_background_notifications().await;
        let turn_state = active_turn
            .lock()
            .await
            .as_ref()
            .map(|active| Arc::clone(&active.turn_state));
        if let Some(turn_state) = turn_state {
            turn_state.lock().await.pending_input.items.clear();
        }
    }

    pub(crate) async fn turn_state_for_sub_id(
        &self,
        active_turn: &Mutex<Option<ActiveTurn>>,
        sub_id: &str,
    ) -> Option<Arc<Mutex<TurnState>>> {
        let active = active_turn.lock().await;
        active.as_ref().and_then(|active_turn| {
            active_turn
                .task
                .as_ref()
                .is_some_and(|task| task.turn_context.sub_id == sub_id)
                .then(|| Arc::clone(&active_turn.turn_state))
        })
    }

    /// Clear any pending waiters and input buffered for the current turn.
    pub(crate) async fn clear_pending(&self, active_turn: &ActiveTurn) {
        let mut turn_state = active_turn.turn_state.lock().await;
        turn_state.clear_pending_waiters();
        turn_state.pending_input.items.clear();
    }

    pub(super) async fn extend_pending_input_for_turn_state_and_notify(
        &self,
        turn_state: &Mutex<TurnState>,
        input: Vec<TurnInput>,
    ) {
        turn_state.lock().await.pending_input.items.extend(input);
        self.activity_tx.send_replace(InputQueueActivity::Steer);
    }

    pub(crate) async fn extend_pending_input_for_turn_state(
        &self,
        turn_state: &Mutex<TurnState>,
        input: Vec<TurnInput>,
    ) {
        turn_state.lock().await.pending_input.items.extend(input);
    }

    pub(crate) async fn take_pending_input_for_turn_state(
        &self,
        turn_state: &Mutex<TurnState>,
    ) -> Vec<TurnInput> {
        turn_state.lock().await.pending_input.items.split_off(0)
    }

    #[expect(
        clippy::await_holding_invalid_type,
        reason = "active turn checks and turn state updates must remain atomic"
    )]
    pub(crate) async fn get_pending_input(
        &self,
        active_turn: &Mutex<Option<ActiveTurn>>,
    ) -> (Vec<TurnInput>, TurnStartOptions) {
        let (mut pending_input, max_bg_priority) = {
            let mut active = active_turn.lock().await;
            match active.as_mut() {
                Some(active_turn) => {
                    let mut turn_state = active_turn.turn_state.lock().await;
                    let pending_input = turn_state.pending_input.items.split_off(0);
                    // While a turn task is actively running, only drain `Next`-priority
                    // background notifications inline; `Later` notifications wait until the
                    // session is idle (including reserved idle turns starting a new task).
                    let max_bg_priority = if active_turn.task.is_some() {
                        NotificationPriority::Next
                    } else {
                        NotificationPriority::Later
                    };
                    (pending_input, max_bg_priority)
                }
                None => (Vec::new(), NotificationPriority::Later),
            }
        };
        let bg_items = self.drain_background_notifications(max_bg_priority).await;
        pending_input.extend(bg_items);
        (pending_input, TurnStartOptions::default())
    }

    #[expect(
        clippy::await_holding_invalid_type,
        reason = "active turn checks and turn state reads must remain atomic"
    )]
    pub(crate) async fn has_pending_input(&self, active_turn: &Mutex<Option<ActiveTurn>>) -> bool {
        let (has_turn_pending_input, max_bg_priority) = {
            let active = active_turn.lock().await;
            match active.as_ref() {
                Some(active_turn) => {
                    let turn_state = active_turn.turn_state.lock().await;
                    let max_bg_priority = if active_turn.task.is_some() {
                        NotificationPriority::Next
                    } else {
                        NotificationPriority::Later
                    };
                    (!turn_state.pending_input.items.is_empty(), max_bg_priority)
                }
                None => (false, NotificationPriority::Later),
            }
        };
        if has_turn_pending_input {
            return true;
        }
        self.has_pending_background_notifications(max_bg_priority)
            .await
    }
}

impl TurnInputQueue {
    fn has_pending_input(&self) -> bool {
        self.items.iter().any(|input| {
            matches!(
                input,
                TurnInput::UserInput { .. } | TurnInput::FunctionCallOutput(_)
            )
        })
    }
}

#[cfg(test)]
#[path = "../../test/session/input_queue_tests.rs"]
mod tests;
