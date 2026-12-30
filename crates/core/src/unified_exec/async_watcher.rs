use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use tokio::sync::Mutex;
use tokio::time::Duration;
use tokio::time::Instant;
use tokio::time::Sleep;

use super::UnifiedExecContext;
use super::disk_output::ensure_task_output_file;
use super::process::OutputHandles;
use super::process::UnifiedExecProcess;
use crate::context::BackgroundTaskNotification;
use crate::context::BackgroundTaskNotificationStatus;
use crate::context::MAX_TAIL_PREVIEW_CHARS;
use crate::exec::MAX_EXEC_OUTPUT_DELTAS_PER_CALL;
use crate::session::NotificationPriority;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use crate::tools::events::ToolEmitter;
use crate::tools::events::ToolEventCtx;
use crate::tools::events::ToolEventFailure;
use crate::tools::events::ToolEventStage;
use crate::unified_exec::head_tail_buffer::HeadTailBuffer;
use codex_protocol::exec_output::ExecToolCallOutput;
use codex_protocol::exec_output::StreamOutput;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ExecCommandOutputDeltaEvent;
use codex_protocol::protocol::ExecCommandSource;
use codex_protocol::protocol::ExecOutputStream;
use codex_protocol::protocol::WarningEvent;
use codex_utils_path_uri::PathUri;
use codex_utils_string::truncate_middle_chars;

pub(crate) const TRAILING_OUTPUT_GRACE: Duration = Duration::from_millis(100);

/// Upper bound for a single ExecCommandOutputDelta chunk emitted by unified exec.
///
/// The unified exec output buffer already caps *retained* output (see
/// `UNIFIED_EXEC_OUTPUT_MAX_BYTES`), but we also cap per-event payload size so
/// downstream event consumers (especially app-server JSON-RPC) don't have to
/// process arbitrarily large delta payloads.
const UNIFIED_EXEC_OUTPUT_DELTA_MAX_BYTES: usize = 8192;

/// Parameters for `spawn_exit_watcher`.
pub(crate) struct ExitWatcherParams {
    pub(crate) monitor_description: Option<String>,
    pub(crate) process: Arc<UnifiedExecProcess>,
    pub(crate) session_ref: Arc<Session>,
    pub(crate) turn_ref: Arc<TurnContext>,
    pub(crate) call_id: String,
    pub(crate) command: Vec<String>,
    pub(crate) hook_command: String,
    pub(crate) cwd: PathUri,
    pub(crate) process_id: i32,
    pub(crate) transcript: Arc<Mutex<HeadTailBuffer>>,
    pub(crate) started_at: Instant,
    pub(crate) network_denial_monitor: Option<tokio::task::JoinHandle<()>>,
    pub(crate) backgrounded: Arc<AtomicBool>,
    pub(crate) notified: Arc<AtomicBool>,
    pub(crate) output_file: Option<PathBuf>,
}

struct Emitter {
    remaining_deltas: usize,
    session: Arc<Session>,
    turn: Arc<TurnContext>,
    call_id: String,
}

struct Buffer<const MAX_BYTES: usize = UNIFIED_EXEC_OUTPUT_DELTA_MAX_BYTES> {
    pending: Vec<u8>,
    transcript: Arc<Mutex<HeadTailBuffer>>,
    emitter: Emitter,
}

/// Spawn a background task that continuously reads from the process, appends to
/// the shared transcript, and emits `ExecCommandOutputDelta` events on UTF-8
/// boundaries.
pub(crate) fn start_streaming_output(
    process: &UnifiedExecProcess,
    context: &UnifiedExecContext,
    transcript: Arc<Mutex<HeadTailBuffer>>,
) {
    let mut receiver = process.output_receiver();
    let output_drained = process.output_drained_notify();
    let exit_token = process.cancellation_token();
    let OutputHandles {
        output_closed,
        output_closed_notify,
        ..
    } = process.output_handles().clone();

    let emitter = Emitter {
        remaining_deltas: MAX_EXEC_OUTPUT_DELTAS_PER_CALL,
        session: Arc::clone(&context.session),
        turn: Arc::clone(&context.step_context.turn),
        call_id: context.call_id.clone(),
    };

    tokio::spawn(async move {
        use tokio::sync::broadcast::error::RecvError;

        let mut output: Buffer = Buffer {
            pending: Vec::new(),
            transcript,
            emitter,
        };

        let mut grace_sleep: Option<Pin<Box<Sleep>>> = None;
        let output_closed_notified = output_closed_notify.notified();
        tokio::pin!(output_closed_notified);
        let mut output_complete = false;

        loop {
            // Register before checking the atomic so a close between the check
            // and the select cannot miss the notification.
            output_closed_notified.as_mut().enable();
            if grace_sleep.is_some() && output_closed.load(Ordering::Acquire) {
                output_complete = true;
                break;
            }

            tokio::select! {
                _ = exit_token.cancelled(), if grace_sleep.is_none() => {
                    let deadline = Instant::now() + TRAILING_OUTPUT_GRACE;
                    grace_sleep.replace(Box::pin(tokio::time::sleep_until(deadline)));
                }

                _ = async {
                    if let Some(sleep) = grace_sleep.as_mut() {
                        sleep.as_mut().await;
                    }
                }, if grace_sleep.is_some() => {
                    break;
                }

                _ = &mut output_closed_notified, if grace_sleep.is_some() => {
                    output_closed_notified.set(output_closed_notify.notified());
                }

                received = receiver.recv() => {
                    let chunk = match received {
                        Ok(chunk) => chunk,
                        Err(RecvError::Lagged(_)) => {
                            continue;
                        },
                        Err(RecvError::Closed) => {
                            output_complete = true;
                            break;
                        }
                    };

                    output.push(chunk).await;
                }
            }
        }

        output_complete |= output_closed.load(Ordering::Acquire);
        if output_complete {
            // Output producers publish all chunks before setting output_closed
            // with Release ordering, so the Acquire above makes this a final
            // safe drain.
            loop {
                let chunk = match receiver.try_recv() {
                    Ok(chunk) => chunk,
                    Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
                    Err(
                        tokio::sync::broadcast::error::TryRecvError::Empty
                        | tokio::sync::broadcast::error::TryRecvError::Closed,
                    ) => break,
                };

                output.push(chunk).await;
            }
        }

        output.finish().await;
        output_drained.notify_one();
    });
}

/// Spawn a background watcher that waits for the process to exit, emits a
/// single `ExecCommandEnd` event, and—when the process was backgrounded and not
/// yet observed—delivers a `<task-notification>` to the session and wakes an
/// idle session automatically.
pub(crate) fn spawn_exit_watcher(params: ExitWatcherParams) {
    let ExitWatcherParams {
        monitor_description,
        process,
        session_ref,
        turn_ref,
        call_id,
        command,
        hook_command,
        cwd,
        process_id,
        transcript,
        started_at,
        network_denial_monitor,
        backgrounded,
        notified,
        output_file,
    } = params;

    let exit_token = process.cancellation_token();
    let output_drained = process.output_drained_notify();
    let interaction_lock = process.interaction_lock();

    tokio::spawn(async move {
        exit_token.cancelled().await;
        output_drained.notified().await;
        process.wait_for_disk_drained().await;
        // Deferred network denial deliberately remains observable for a short
        // window after process exit. Do not classify the terminal event until
        // that monitor has settled, even when output closes immediately.
        if let Some(network_denial_monitor) = network_denial_monitor {
            let _ = network_denial_monitor.await;
        }
        let _interaction_guard = interaction_lock.lock_owned().await;

        let duration = Instant::now().saturating_duration_since(started_at);
        let failure_message = process.failure_message();
        let exit_code = process.exit_code().unwrap_or(-1);
        let timed_out = process.timed_out();
        let was_backgrounded = backgrounded.load(Ordering::Acquire);
        if was_backgrounded {
            session_ref
                .services
                .unified_exec_manager
                .archive_background_process(process_id, &process, exit_code)
                .await;
        }

        if let Some(message) = failure_message.clone() {
            emit_failed_exec_end_for_unified_exec(
                Arc::clone(&session_ref),
                Arc::clone(&turn_ref),
                call_id.clone(),
                command,
                cwd,
                Some(process_id.to_string()),
                transcript,
                String::new(),
                message,
                duration,
            )
            .await;
        } else {
            emit_exec_end_for_unified_exec(
                Arc::clone(&session_ref),
                Arc::clone(&turn_ref),
                call_id.clone(),
                command,
                cwd,
                Some(process_id.to_string()),
                transcript,
                String::new(),
                exit_code,
                duration,
                timed_out,
            )
            .await;
        }

        if was_backgrounded {
            let delivery = session_ref.input_queue.background_deliveries.token();
            if !notified.swap(true, Ordering::AcqRel) {
                if let Some(path) = output_file.as_deref() {
                    ensure_task_output_file(path).await;
                }
                let status = if process.killed_for_size() {
                    session_ref
                        .send_event(
                            turn_ref.as_ref(),
                            EventMsg::Warning(WarningEvent {
                                message: format!(
                                    "Background command (session {process_id}) exceeded the 5 GiB output limit and was terminated."
                                ),
                            }),
                        )
                        .await;
                    BackgroundTaskNotificationStatus::Killed
                } else if failure_message.is_some() {
                    BackgroundTaskNotificationStatus::Failed
                } else if exit_code == 0 {
                    BackgroundTaskNotificationStatus::Completed
                } else {
                    BackgroundTaskNotificationStatus::Failed
                };
                let mut notification = BackgroundTaskNotification::terminal(
                    process_id,
                    call_id,
                    monitor_description.as_deref().unwrap_or(&hook_command),
                    output_file.map(|path| path.display().to_string()),
                    status,
                    failure_message.is_none().then_some(exit_code),
                );
                if let Some(description) = monitor_description {
                    let reason = match status {
                        _ if timed_out => "timed out",
                        BackgroundTaskNotificationStatus::Completed => "ended",
                        BackgroundTaskNotificationStatus::Failed => "failed",
                        BackgroundTaskNotificationStatus::Killed => "was stopped",
                    };
                    notification.summary = format!("Monitor {description} {reason}");
                    if timed_out {
                        notification.action_hint = Some("Re-arm only if you still need the watch. If it was unexpectedly quiet, check the output file for stderr diagnostics and review the filter.".into());
                    }
                }
                if let Some(message) = failure_message {
                    notification.tail_preview =
                        Some(truncate_middle_chars(&message, MAX_TAIL_PREVIEW_CHARS));
                }
                session_ref
                    .input_queue
                    .enqueue_background_notification(notification, NotificationPriority::Next)
                    .await;
                drop(delivery);
                if !session_ref.is_interrupted() {
                    session_ref.maybe_start_turn_for_pending_work().await;
                }
            }
            // Only remove once any queued notification has been drained into a
            // started turn; if a turn is currently finishing, `start_task` /
            // `purge_exited_background_processes` removes it after auto-wake so
            // headless callers never see a gap between TurnComplete and TurnStarted.
            if !session_ref
                .input_queue
                .has_trigger_turn_background_notifications()
                .await
            {
                session_ref
                    .services
                    .unified_exec_manager
                    .remove_exited_process(process_id, &process)
                    .await;
            }
        }
    });
}

impl<const MAX_BYTES: usize> Buffer<MAX_BYTES> {
    async fn push(&mut self, mut bytes: Vec<u8>) {
        const {
            assert!(
                MAX_BYTES >= char::MAX.len_utf8(),
                "a frame must fit one UTF-8 scalar"
            )
        };
        let Self {
            pending,
            transcript,
            emitter,
        } = self;

        transcript.lock().await.push_chunk(&bytes);

        // Reuse a producer chunk when it fits, retaining only an incomplete
        // UTF-8 suffix for the next push.
        if pending.is_empty() && bytes.len() <= MAX_BYTES {
            emitter
                .emit(|| {
                    let complete = utf8_boundary(&bytes);
                    pending.extend(bytes.drain(complete..));
                    bytes
                })
                .await;
            return;
        }

        let mut bytes = bytes.as_slice();
        let mut next_chunk = || {
            let space = MAX_BYTES.saturating_sub(pending.len());
            let (prefix, rest) = bytes.split_at_checked(space).unwrap_or((bytes, &[]));
            let mut chunk = Vec::with_capacity(pending.len().saturating_add(prefix.len()));
            chunk.append(pending); // Empties pending.
            chunk.extend_from_slice(prefix);
            bytes = rest;

            let complete = utf8_boundary(&chunk);
            // Only the incomplete suffix passes through pending.
            pending.extend(chunk.drain(complete..));
            chunk
        };
        while emitter.emit(&mut next_chunk).await {}
    }

    async fn finish(self) {
        let Self {
            pending,
            transcript: _,
            mut emitter,
        } = self;
        debug_assert!(
            pending.len() < char::MAX.len_utf8(),
            "only an incomplete UTF-8 scalar can remain"
        );
        emitter.emit(|| pending).await;
    }
}

impl Emitter {
    /// Build a frame only while quota remains. Returns whether a nonempty frame was sent.
    async fn emit(&mut self, make_chunk: impl FnOnce() -> Vec<u8>) -> bool {
        let Self {
            remaining_deltas,
            session,
            turn,
            call_id,
        } = self;
        let Some(remaining) = remaining_deltas.checked_sub(1) else {
            return false;
        };
        let chunk = make_chunk();
        let emit = !chunk.is_empty();
        if emit {
            let event = ExecCommandOutputDeltaEvent {
                call_id: call_id.clone(),
                stream: ExecOutputStream::Stdout,
                chunk,
            };
            session
                .send_event(turn.as_ref(), EventMsg::ExecCommandOutputDelta(event))
                .await;
            *remaining_deltas = remaining;
        }
        emit
    }
}

/// Emit an ExecCommandEnd event for a unified exec session, using the transcript
/// as the primary source of aggregated_output and falling back to the provided
/// text when the transcript is empty.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn emit_exec_end_for_unified_exec(
    session_ref: Arc<Session>,
    turn_ref: Arc<TurnContext>,
    call_id: String,
    command: Vec<String>,
    cwd: PathUri,
    process_id: Option<String>,
    transcript: Arc<Mutex<HeadTailBuffer>>,
    fallback_output: String,
    exit_code: i32,
    duration: Duration,
    timed_out: bool,
) {
    let aggregated_output = resolve_aggregated_output(&transcript, fallback_output).await;
    let output = ExecToolCallOutput {
        exit_code,
        stdout: StreamOutput::new(aggregated_output.clone()),
        stderr: StreamOutput::new(String::new()),
        aggregated_output: StreamOutput::new(aggregated_output),
        duration,
        timed_out,
    };
    let event_ctx = ToolEventCtx::new(
        session_ref.as_ref(),
        turn_ref.as_ref(),
        &call_id,
        /*turn_diff_tracker*/ None,
    );
    let emitter = ToolEmitter::unified_exec(
        &command,
        cwd,
        ExecCommandSource::UnifiedExecStartup,
        process_id,
    );
    emitter
        .emit(
            event_ctx,
            ToolEventStage::Success {
                output,
                applied_patch_delta: None,
            },
        )
        .await;
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn emit_failed_exec_end_for_unified_exec(
    session_ref: Arc<Session>,
    turn_ref: Arc<TurnContext>,
    call_id: String,
    command: Vec<String>,
    cwd: PathUri,
    process_id: Option<String>,
    transcript: Arc<Mutex<HeadTailBuffer>>,
    fallback_output: String,
    message: String,
    duration: Duration,
) {
    let stdout = if fallback_output.is_empty() {
        resolve_aggregated_output(&transcript, fallback_output).await
    } else {
        fallback_output
    };
    let aggregated_output = if stdout.is_empty() {
        message.clone()
    } else {
        format!("{stdout}\n{message}")
    };
    let output = ExecToolCallOutput {
        exit_code: -1,
        stdout: StreamOutput::new(stdout),
        stderr: StreamOutput::new(message),
        aggregated_output: StreamOutput::new(aggregated_output),
        duration,
        timed_out: false,
    };
    let event_ctx = ToolEventCtx::new(
        session_ref.as_ref(),
        turn_ref.as_ref(),
        &call_id,
        /*turn_diff_tracker*/ None,
    );
    let emitter = ToolEmitter::unified_exec(
        &command,
        cwd,
        ExecCommandSource::UnifiedExecStartup,
        process_id,
    );
    emitter
        .emit(
            event_ctx,
            ToolEventStage::Failure(ToolEventFailure::Output(output)),
        )
        .await;
}

/// Keep only a potentially incomplete UTF-8 suffix; malformed bytes remain raw.
/// A UTF-8 scalar spans at most four bytes, so its incomplete tail fits in three.
fn utf8_boundary(bytes: &[u8]) -> usize {
    let mut boundary = bytes.len().saturating_sub(char::MAX.len_utf8() - 1);
    while boundary < bytes.len() {
        match std::str::from_utf8(&bytes[boundary..]) {
            Ok(s) => return boundary + s.len(),
            Err(error) => {
                boundary += error.valid_up_to();
                if let Some(invalid_len) = error.error_len() {
                    boundary += invalid_len;
                } else {
                    return boundary;
                }
            }
        }
    }
    bytes.len()
}

async fn resolve_aggregated_output(
    transcript: &Arc<Mutex<HeadTailBuffer>>,
    fallback: String,
) -> String {
    let guard = transcript.lock().await;
    if guard.retained_bytes() == 0 {
        return fallback;
    }

    String::from_utf8_lossy(&guard.to_bytes_with_omission_marker()).to_string()
}
