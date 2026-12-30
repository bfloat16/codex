//! Stream bounded stdout events to the model independently of the full task log.
use std::sync::Arc;
use std::sync::Weak;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::time::Instant;

use super::process::UnifiedExecProcess;
use crate::context::BackgroundTaskNotification;
use crate::session::NotificationPriority;
use crate::session::session::Session;

pub(crate) struct MonitorSpec {
    pub(crate) description: String,
    pub(crate) timeout: Option<Duration>,
}

impl MonitorSpec {
    pub(crate) fn started(&self, id: &str) -> String {
        let lifetime = self.timeout.map_or_else(
            || "for this session".into(),
            |d| format!("for up to {}", super::format_timeout_duration(d)),
        );
        format!(
            "Monitor started {lifetime} (task_id {id}). Events arrive automatically and are not user replies. Continue working or end the turn. If blocked on an event, use `yield` if available. Do not poll or sleep. Use task_stop to stop watching."
        )
    }

    pub(super) fn start_timer(&self, process: &Arc<UnifiedExecProcess>) {
        let Some(timeout) = self.timeout else { return };
        let process = Arc::clone(process);
        tokio::spawn(async move {
            let cancelled = process.cancellation_token();
            tokio::select! {
                biased;
                _ = cancelled.cancelled() => {}
                _ = tokio::time::sleep(timeout) => {
                    if !process.has_exited() {
                        process.mark_timed_out();
                        process.fail_and_terminate("Monitor timed out".into());
                    }
                }
            }
        });
    }
}

// One wake per burst. Bound individual notification fragments independently of
// the log, so a watcher cannot fill the context with a single oversized line.
const MAX_LINE_BYTES: usize = 500;
const MAX_BATCH_BYTES: usize = 3_000;
const BATCH_INTERVAL: Duration = Duration::from_millis(200);
const CAPACITY: u64 = 10;
const REFILL_SECS: u64 = 2;
const OVERLOAD_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const OVERLOAD_ERROR: &str =
    "Monitor stopped due to sustained excess output. Restart with a more selective filter.";

struct EventBudget {
    available: u64,
    refill: Instant,
    previous: Instant,
    suppressed_since: Option<Instant>,
}

impl EventBudget {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            available: CAPACITY,
            refill: now,
            previous: now,
            suppressed_since: None,
        }
    }

    fn consume(&mut self, now: Instant) -> Result<bool, &'static str> {
        let refill = now.duration_since(self.refill).as_secs() / REFILL_SECS;
        self.refill += Duration::from_secs(refill * REFILL_SECS);
        self.available = (self.available + refill).min(CAPACITY);
        if self.available == CAPACITY
            || now.duration_since(self.previous) > Duration::from_secs(3 * REFILL_SECS)
        {
            self.suppressed_since = None;
        }
        self.previous = now;
        if self.available > 0 {
            self.available -= 1;
            return Ok(true);
        } else if now.duration_since(*self.suppressed_since.get_or_insert(now)) > OVERLOAD_TIMEOUT {
            return Err(OVERLOAD_ERROR);
        }
        Ok(false)
    }
}

pub(crate) struct MonitorEvents {
    task_id: String,
    call_id: String,
    description: String,
    budget: EventBudget,
    lines: Vec<String>,
    bytes: usize,
    deadline: Option<Instant>,
    omitted: usize,
}

impl MonitorEvents {
    pub(crate) fn new(task_id: String, call_id: String, description: String) -> Self {
        Self {
            task_id,
            call_id,
            description,
            budget: EventBudget::new(),
            lines: Vec::new(),
            bytes: 0,
            deadline: None,
            omitted: 0,
        }
    }

    pub(crate) fn push(&mut self, line: &str) {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        self.deadline
            .get_or_insert_with(|| Instant::now() + BATCH_INTERVAL);
        if self.bytes >= MAX_BATCH_BYTES || self.lines.len() >= 8 {
            self.omitted = self.omitted.saturating_add(1);
            return;
        }
        let text = codex_utils_string::truncate_middle_chars(
            line,
            MAX_LINE_BYTES.min(MAX_BATCH_BYTES - self.bytes),
        );
        self.bytes += text.len() + 1;
        self.lines.push(text);
    }

    pub(crate) async fn wait(&self) {
        match self.deadline {
            Some(at) => tokio::time::sleep_until(at).await,
            None => std::future::pending().await,
        }
    }

    pub(crate) async fn flush(&mut self, session: &Arc<Session>) -> Result<(), &'static str> {
        if self.enqueue_batch(session).await? {
            session.maybe_start_turn_for_pending_work().await;
        }
        Ok(())
    }

    async fn enqueue_batch(&mut self, session: &Arc<Session>) -> Result<bool, &'static str> {
        if self.deadline.take().is_none() {
            return Ok(false);
        }
        self.bytes = 0;
        if session.is_interrupted() {
            self.lines.clear();
            return Ok(false);
        }
        if !self.budget.consume(Instant::now())? {
            self.omitted = self.omitted.saturating_add(self.lines.len());
            self.lines.clear();
            return Ok(false);
        }
        for line in self.lines.drain(..) {
            let notification = BackgroundTaskNotification::monitor_event(
                &self.task_id,
                &self.call_id,
                &self.description,
                &line,
                std::mem::take(&mut self.omitted),
            );
            session
                .input_queue
                .enqueue_background_notification(notification, NotificationPriority::Next)
                .await;
        }
        Ok(true)
    }

    pub(crate) async fn finish(&mut self, session: &Arc<Session>) {
        // The terminal notification wakes the session after the final batch.
        if self.enqueue_batch(session).await.is_ok()
            && self.omitted > 0
            && !session.is_interrupted()
        {
            let notification = BackgroundTaskNotification::monitor_event(
                &self.task_id,
                &self.call_id,
                &self.description,
                "End of stream",
                self.omitted,
            );
            session
                .input_queue
                .enqueue_background_notification(notification, NotificationPriority::Next)
                .await;
        }
    }
}

pub(super) struct MonitorOutput {
    pub(super) session: Weak<Session>,
    pub(super) stopped: Arc<AtomicBool>,
    pub(super) events: MonitorEvents,
    pub(super) partial: Vec<u8>,
}

impl MonitorOutput {
    pub(super) fn consume(&mut self, bytes: &[u8]) {
        if self.stopped.load(Ordering::Acquire) {
            return;
        }
        for part in bytes.split_inclusive(|&b| b == b'\n') {
            let remaining = (MAX_LINE_BYTES + 1).saturating_sub(self.partial.len());
            self.partial
                .extend_from_slice(&part[..part.len().min(remaining)]);
            if part.ends_with(b"\n") {
                self.events.push(&String::from_utf8_lossy(&self.partial));
                self.partial.clear();
            }
        }
    }

    pub(super) async fn finish(mut self) {
        if !self.partial.is_empty() {
            self.consume(b"\n");
        }
        if !self.stopped.load(Ordering::Acquire)
            && let Some(session) = self.session.upgrade()
        {
            self.events.finish(&session).await;
        }
    }
}

#[cfg(test)]
#[path = "../../test/unified_exec/monitor_tests.rs"]
mod tests;
