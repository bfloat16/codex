//! Interactive-prompt stall watchdog for backgrounded unified exec commands.
//!
//! Stays completely idle until a command enters the background, then checks
//! periodically whether output has stopped growing and the output tail matches
//! an interactive prompt. Re-arms automatically if output resumes (e.g. after
//! the model answers a first prompt via `write_stdin`).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::sync::Notify;

use super::disk_output::DiskOutputStats;
use super::disk_output::STALL_CHECK_INTERVAL;
use super::disk_output::STALL_TAIL_BYTES;
use super::disk_output::STALL_THRESHOLD;
use super::disk_output::looks_like_interactive_prompt;
use super::disk_output::read_file_tail;
use super::process::UnifiedExecProcess;
use crate::context::BackgroundTaskNotification;
use crate::session::NotificationPriority;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::WarningEvent;

/// Configuration for `spawn_stall_watchdog`.
pub(crate) struct StallWatchdogConfig {
    pub(crate) process: Arc<UnifiedExecProcess>,
    pub(crate) session_ref: Arc<Session>,
    pub(crate) turn_ref: Arc<TurnContext>,
    pub(crate) call_id: String,
    pub(crate) hook_command: String,
    pub(crate) process_id: i32,
    pub(crate) tty: bool,
    pub(crate) output_file: PathBuf,
    pub(crate) stats: Arc<DiskOutputStats>,
    pub(crate) backgrounded: Arc<AtomicBool>,
    pub(crate) notified: Arc<AtomicBool>,
    pub(crate) backgrounded_notify: Arc<Notify>,
    pub(crate) check_interval: Duration,
    pub(crate) stall_threshold: Duration,
}

impl StallWatchdogConfig {
    pub(crate) fn with_default_timings(mut self) -> Self {
        self.check_interval = STALL_CHECK_INTERVAL;
        self.stall_threshold = STALL_THRESHOLD;
        self
    }
}

/// Spawns a watchdog that alerts the model if a backgrounded command goes silent
/// and its output tail matches an interactive prompt.
pub(crate) fn spawn_stall_watchdog(config: StallWatchdogConfig) {
    let StallWatchdogConfig {
        process,
        session_ref,
        turn_ref,
        call_id,
        hook_command,
        process_id,
        tty,
        output_file,
        stats,
        backgrounded,
        notified,
        backgrounded_notify,
        check_interval,
        stall_threshold,
    } = config;

    let exit_token = process.cancellation_token();
    tokio::spawn(async move {
        // Stay completely idle until the command actually enters the background.
        while !backgrounded.load(Ordering::Acquire) {
            let wake = backgrounded_notify.notified();
            tokio::pin!(wake);
            wake.as_mut().enable();
            if backgrounded.load(Ordering::Acquire) {
                break;
            }
            tokio::select! {
                _ = exit_token.cancelled() => return,
                _ = &mut wake => {}
            }
        }

        let mut last_bytes = stats.bytes_written();
        let mut notified_at_bytes: Option<u64> = None;

        loop {
            tokio::select! {
                _ = exit_token.cancelled() => return,
                _ = tokio::time::sleep(check_interval) => {}
            }

            if exit_token.is_cancelled() || notified.load(Ordering::Acquire) {
                return;
            }

            let current_bytes = stats.bytes_written();
            if current_bytes > last_bytes {
                last_bytes = current_bytes;
                // Output resumed (e.g. model answered a previous prompt) -> re-arm.
                notified_at_bytes = None;
                continue;
            }

            if current_bytes == 0 || notified_at_bytes == Some(current_bytes) {
                continue;
            }

            if stats.elapsed_since_last_growth() < stall_threshold {
                continue;
            }

            let Ok(tail) = read_file_tail(&output_file, STALL_TAIL_BYTES).await else {
                stats.reset_quiet_timer();
                continue;
            };

            if !looks_like_interactive_prompt(&tail) {
                // Not an interactive prompt — wait another full stall window
                // before re-reading the tail.
                stats.reset_quiet_timer();
                continue;
            }

            if exit_token.is_cancelled() || notified.load(Ordering::Acquire) {
                return;
            }

            notified_at_bytes = Some(current_bytes);
            if !session_ref.is_interrupted() {
                session_ref
                    .send_event(
                        turn_ref.as_ref(),
                        EventMsg::Warning(WarningEvent {
                            message: format!(
                                "Background command (session {process_id}) may be waiting for interactive input (use /ps to inspect)."
                            ),
                        }),
                    )
                    .await;
            }
            let notification = BackgroundTaskNotification::stalled_on_prompt(
                process_id,
                call_id.clone(),
                &hook_command,
                Some(output_file.display().to_string()),
                &tail,
                tty,
            );
            session_ref
                .input_queue
                .enqueue_background_notification(notification, NotificationPriority::Next)
                .await;
            if !session_ref.is_interrupted() {
                session_ref.maybe_start_turn_for_pending_work().await;
            }
        }
    });
}
