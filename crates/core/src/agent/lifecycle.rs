//! Foreground and background event-loop drivers for spawned subagents.
//!
//! Foreground runs stream live progress to the parent session and race child
//! completion against `Ctrl+B` backgrounding (and optional auto-backgrounding)
//! as well as parent turn cancellation. When backgrounded mid-flight, the exact
//! same live child thread continues in a detached background task and delivers a
//! bounded `<task-notification>` upon terminal completion, failure, or kill.

use super::task::SubagentCompletedResult;
use super::task::SubagentProgressTracker;
use super::task::SubagentRunOutcome;
use super::task::SubagentTaskEntry;
use crate::codex_thread::CodexThread;
use crate::context::BackgroundTaskNotification;
use crate::context::BackgroundTaskNotificationStatus;
use crate::context::SubagentNotificationUsage;
use crate::context::SubagentNotificationWorktree;
use crate::session::NotificationPriority;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use codex_protocol::ThreadId;
use codex_protocol::approvals::ElicitationAction;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::ReviewDecision;
use codex_protocol::protocol::SubagentTaskStatus;
use codex_protocol::protocol::SubagentTaskUpdatedEvent;
use codex_protocol::protocol::SubagentToolCallProgressEvent;
use codex_protocol::protocol::TurnAbortReason;
use codex_protocol::request_permissions::RequestPermissionsResponse;
use codex_protocol::request_user_input::RequestUserInputResponse;
use codex_protocol::turn_input::TurnInputSubmission;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use tracing::warn;

const DEFAULT_STALL_TIMEOUT_MS: u64 = 600_000;
const AUTO_BACKGROUND_MS: u64 = 120_000;

/// Returns `true` when `CODEX_DISABLE_BACKGROUND_TASKS` is set to a truthy value.
pub(crate) fn is_background_tasks_disabled() -> bool {
    is_env_truthy("CODEX_DISABLE_BACKGROUND_TASKS")
}

/// Returns the optional auto-background threshold for foreground subagents.
fn auto_background_duration() -> Option<Duration> {
    if is_background_tasks_disabled() {
        return None;
    }
    is_env_truthy("CODEX_AUTO_BACKGROUND_AGENTS").then(|| Duration::from_millis(AUTO_BACKGROUND_MS))
}

fn stall_timeout_duration() -> Duration {
    let ms = std::env::var("CODEX_ASYNC_AGENT_STALL_TIMEOUT_MS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .unwrap_or(DEFAULT_STALL_TIMEOUT_MS);
    Duration::from_millis(ms)
}

fn is_env_truthy(var: &str) -> bool {
    std::env::var(var).ok().is_some_and(|raw| {
        matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// Holds the active concurrency count for a single running subagent and decrements on drop.
pub(crate) struct ActiveSubagentGuard {
    active_count: Arc<AtomicUsize>,
    slot_released: Arc<Notify>,
}

impl ActiveSubagentGuard {
    pub(crate) fn new(active_count: Arc<AtomicUsize>, slot_released: Arc<Notify>) -> Self {
        Self {
            active_count,
            slot_released,
        }
    }
}

impl Drop for ActiveSubagentGuard {
    fn drop(&mut self) {
        self.active_count.fetch_sub(1, Ordering::AcqRel);
        self.slot_released.notify_one();
    }
}

pub(crate) struct LifecycleContext {
    pub(crate) parent_session: Arc<Session>,
    pub(crate) parent_turn: Arc<TurnContext>,
    pub(crate) call_id: String,
    pub(crate) agent_id: ThreadId,
    pub(crate) is_one_shot: bool,
    pub(crate) description: String,
    pub(crate) output_file: Option<String>,
    pub(crate) expected_turn_id: Option<String>,
    pub(crate) started_at: Instant,
    pub(crate) entry: Arc<SubagentTaskEntry>,
    pub(crate) guard: ActiveSubagentGuard,
}

enum ChildTurnOutcome {
    Completed(String),
    Failed(String),
    Interrupted,
}

/// Runs a subagent in the foreground, racing completion against `Ctrl+B` backgrounding
/// and parent cancellation.
pub(super) async fn run_foreground(
    child_thread: Arc<CodexThread>,
    mut event_rx: tokio::sync::broadcast::Receiver<codex_protocol::protocol::Event>,
    mut ctx: LifecycleContext,
    parent_cancel: CancellationToken,
    workflow_schema: Option<serde_json::Value>,
) -> SubagentRunOutcome {
    let mut tracker = SubagentProgressTracker::default();
    let mut retried = false;
    let auto_bg_sleep = auto_background_duration().map(tokio::time::sleep);
    tokio::pin!(auto_bg_sleep);

    let bg_notify = Arc::clone(&ctx.entry.background_notify);
    let abort_token = ctx.entry.abort_token.clone();

    let outcome = loop {
        let terminal = tokio::select! {
            biased;

            _ = parent_cancel.cancelled() => {
                let _ = child_thread.submit(Op::Interrupt).await;
                break None;
            }

            _ = abort_token.cancelled() => {
                let _ = child_thread.submit(Op::Interrupt).await;
                break None;
            }

            _ = bg_notify.notified(), if ctx.entry.can_background && !is_background_tasks_disabled() => {
                // Hand off the live child thread directly into a detached background loop.
                return handoff_to_background(child_thread, event_rx, ctx, tracker).await;
            }

            _ = async {
                if let Some(sleep) = auto_bg_sleep.as_mut().as_pin_mut() {
                    sleep.await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if ctx.entry.can_background => {
                return handoff_to_background(child_thread, event_rx, ctx, tracker).await;
            }

            event = event_rx.recv() => {
                match event {
                    Ok(ev) => {
                        if handle_unattended_request(&child_thread, &ev.msg).await {
                            continue;
                        }
                        if tracker.observe_event(&ev.msg) {
                            let updated = ctx.entry.update_progress(&tracker);
                            emit_progress(
                                &ctx.parent_session,
                                &ctx.parent_turn,
                                &ctx.call_id,
                                ctx.agent_id,
                                &tracker,
                            )
                            .await;
                            emit_task_updated(&ctx.parent_session, &ctx.parent_turn, updated).await;
                        }
                        terminal_outcome_from_event(
                            &ev.msg,
                            &tracker,
                            ctx.expected_turn_id.as_deref(),
                        )
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::debug!(
                            agent_id = %ctx.agent_id,
                            skipped,
                            "foreground subagent observer lagged; checking agent status"
                        );
                        terminal_outcome_from_status(child_thread.agent_status().await, &tracker)
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        Some(
                            terminal_outcome_from_status(child_thread.agent_status().await, &tracker)
                                .unwrap_or_else(|| {
                                    ChildTurnOutcome::Failed(
                                        "subagent event stream ended unexpectedly".to_string(),
                                    )
                                }),
                        )
                    }
                }
            }
        };
        let Some(terminal) = terminal else {
            continue;
        };
        if let (Some(schema), ChildTurnOutcome::Completed(text)) = (&workflow_schema, &terminal)
            && let Err(error) = super::workflow::validate_output(schema, text)
        {
            if parent_cancel.is_cancelled() || abort_token.is_cancelled() {
                break None;
            }
            if retried || event_rx.is_closed() {
                break Some(ChildTurnOutcome::Failed(error));
            }
            // Keep the same child, tracker, worktree and concurrency slot for one correction.
            retried = true;
            let input = super::workflow::correction_request(schema.clone());
            match child_thread.start_or_steer_turn(input).await {
                Ok(TurnInputSubmission::Started { turn_id })
                | Ok(TurnInputSubmission::Steered { turn_id }) => {
                    ctx.expected_turn_id = Some(turn_id);
                    tracker.last_assistant_text = None;
                    continue;
                }
                Ok(TurnInputSubmission::NotSubmitted { reason }) => {
                    break Some(ChildTurnOutcome::Failed(format!(
                        "workflow correction rejected: {reason:?}"
                    )));
                }
                Err(err) => {
                    break Some(ChildTurnOutcome::Failed(format!(
                        "workflow correction failed: {err}"
                    )));
                }
            }
        }
        break Some(terminal);
    };

    if !ctx.entry.can_background && outcome.is_none() {
        // Cancellation takes priority in select!, so some usage events may still be queued.
        for _ in 0..event_rx.len() {
            match event_rx.try_recv() {
                Ok(event) => {
                    tracker.observe_event(&event.msg);
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    }
    let duration_ms = elapsed_ms(ctx.started_at);
    let retained_worktree = match ctx.entry.take_worktree() {
        Some(worktree) => worktree.cleanup_if_unchanged().await,
        None => None,
    };

    match outcome {
        None => {
            let updated = ctx.entry.mark_terminal(
                SubagentTaskStatus::Killed,
                tracker.last_assistant_text.as_deref(),
                /*error*/ None,
                retained_worktree.as_ref(),
                &tracker,
            );
            emit_task_updated(&ctx.parent_session, &ctx.parent_turn, updated).await;
            SubagentRunOutcome::Cancelled {
                agent_id: ctx.agent_id,
                tool_use_count: tracker.tool_use_count,
                total_tokens: tracker.total_tokens(),
                duration_ms,
            }
        }
        Some(ChildTurnOutcome::Completed(final_text)) => {
            let updated = ctx.entry.mark_terminal(
                SubagentTaskStatus::Completed,
                Some(&final_text),
                /*error*/ None,
                retained_worktree.as_ref(),
                &tracker,
            );
            emit_task_updated(&ctx.parent_session, &ctx.parent_turn, updated).await;
            SubagentRunOutcome::Completed(SubagentCompletedResult {
                agent_id: ctx.agent_id,
                is_one_shot: ctx.is_one_shot,
                final_text,
                tool_use_count: tracker.tool_use_count,
                total_tokens: tracker.total_tokens(),
                duration_ms,
                retained_worktree,
            })
        }
        Some(ChildTurnOutcome::Failed(error)) => {
            let updated = ctx.entry.mark_terminal(
                SubagentTaskStatus::Failed,
                tracker.last_assistant_text.as_deref(),
                Some(error.clone()),
                retained_worktree.as_ref(),
                &tracker,
            );
            emit_task_updated(&ctx.parent_session, &ctx.parent_turn, updated).await;
            let total_tokens = tracker.total_tokens();
            SubagentRunOutcome::Failed {
                agent_id: ctx.agent_id,
                error,
                partial_text: tracker.last_assistant_text,
                tool_use_count: tracker.tool_use_count,
                total_tokens,
                duration_ms,
            }
        }
        Some(ChildTurnOutcome::Interrupted) => {
            let updated = ctx.entry.mark_terminal(
                SubagentTaskStatus::Killed,
                tracker.last_assistant_text.as_deref(),
                /*error*/ None,
                retained_worktree.as_ref(),
                &tracker,
            );
            emit_task_updated(&ctx.parent_session, &ctx.parent_turn, updated).await;
            SubagentRunOutcome::Cancelled {
                agent_id: ctx.agent_id,
                tool_use_count: tracker.tool_use_count,
                total_tokens: tracker.total_tokens(),
                duration_ms,
            }
        }
    }
}

/// Spawns a detached background lifecycle task for a subagent launched with `run_in_background`.
pub(crate) fn spawn_background(
    child_thread: Arc<CodexThread>,
    event_rx: tokio::sync::broadcast::Receiver<codex_protocol::protocol::Event>,
    ctx: LifecycleContext,
) {
    tokio::spawn(async move {
        run_background_loop(
            child_thread,
            event_rx,
            ctx,
            SubagentProgressTracker::default(),
        )
        .await;
    });
}

async fn handoff_to_background(
    child_thread: Arc<CodexThread>,
    event_rx: tokio::sync::broadcast::Receiver<codex_protocol::protocol::Event>,
    ctx: LifecycleContext,
    tracker: SubagentProgressTracker,
) -> SubagentRunOutcome {
    let agent_id = ctx.agent_id;
    let description = ctx.description.clone();
    let output_file = ctx.output_file.clone();
    if let Some(updated) = ctx.entry.mark_backgrounded() {
        emit_task_updated(&ctx.parent_session, &ctx.parent_turn, updated).await;
    }
    tokio::spawn(async move {
        run_background_loop(child_thread, event_rx, ctx, tracker).await;
    });
    SubagentRunOutcome::AsyncLaunched {
        agent_id,
        description,
        output_file,
    }
}

async fn run_background_loop(
    child_thread: Arc<CodexThread>,
    mut event_rx: tokio::sync::broadcast::Receiver<codex_protocol::protocol::Event>,
    ctx: LifecycleContext,
    mut tracker: SubagentProgressTracker,
) {
    let _guard = ctx.guard;
    let stall_timeout = stall_timeout_duration();
    let abort_token = ctx.entry.abort_token.clone();

    let outcome = loop {
        let stall_sleep = tokio::time::sleep(stall_timeout);
        tokio::pin!(stall_sleep);

        tokio::select! {
            biased;

            _ = abort_token.cancelled() => {
                let _ = child_thread.submit(Op::Interrupt).await;
                break ChildTurnOutcome::Interrupted;
            }

            _ = &mut stall_sleep => {
                warn!(
                    agent_id = %ctx.agent_id,
                    stall_secs = stall_timeout.as_secs(),
                    "background subagent stalled with no progress; aborting"
                );
                let _ = child_thread.submit(Op::Interrupt).await;
                break ChildTurnOutcome::Failed(format!(
                    "Agent stalled: no progress for {}s",
                    stall_timeout.as_secs()
                ));
            }

            event = event_rx.recv() => {
                match event {
                    Ok(ev) => {
                        if handle_unattended_request(&child_thread, &ev.msg).await {
                            continue;
                        }
                        if tracker.observe_event(&ev.msg) {
                            let updated = ctx.entry.update_progress(&tracker);
                            emit_task_updated(&ctx.parent_session, &ctx.parent_turn, updated).await;
                        }
                        if let Some(terminal) = terminal_outcome_from_event(
                            &ev.msg,
                            &tracker,
                            ctx.expected_turn_id.as_deref(),
                        ) {
                            break terminal;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::debug!(
                            agent_id = %ctx.agent_id,
                            skipped,
                            "background subagent observer lagged; checking agent status"
                        );
                        if let Some(terminal) =
                            terminal_outcome_from_status(child_thread.agent_status().await, &tracker)
                        {
                            break terminal;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        break terminal_outcome_from_status(
                            child_thread.agent_status().await,
                            &tracker,
                        )
                        .unwrap_or_else(|| {
                            ChildTurnOutcome::Failed(
                                "subagent event stream ended unexpectedly".to_string(),
                            )
                        });
                    }
                }
            }
        }
    };

    let duration_ms = elapsed_ms(ctx.started_at);
    let retained_worktree = match ctx.entry.take_worktree() {
        Some(worktree) => worktree.cleanup_if_unchanged().await,
        None => None,
    };

    let (task_status, notif_status, error, final_message) = match outcome {
        ChildTurnOutcome::Completed(text) => (
            SubagentTaskStatus::Completed,
            BackgroundTaskNotificationStatus::Completed,
            None,
            Some(text),
        ),
        ChildTurnOutcome::Failed(err) => (
            SubagentTaskStatus::Failed,
            BackgroundTaskNotificationStatus::Failed,
            Some(err),
            tracker.last_assistant_text.clone(),
        ),
        ChildTurnOutcome::Interrupted => (
            SubagentTaskStatus::Killed,
            BackgroundTaskNotificationStatus::Killed,
            None,
            tracker.last_assistant_text.clone(),
        ),
    };

    let delivery = ctx.parent_session.input_queue.background_deliveries.token();
    let updated = ctx.entry.mark_terminal(
        task_status,
        final_message.as_deref(),
        error.clone(),
        retained_worktree.as_ref(),
        &tracker,
    );
    emit_task_updated(&ctx.parent_session, &ctx.parent_turn, updated).await;

    // One-shot atomic guard prevents duplicate `<task-notification>` injections.
    if ctx.entry.notified.swap(true, Ordering::AcqRel) {
        return;
    }

    // Do not enqueue or auto-wake a parent session that has been interrupted or rewound.
    if ctx.parent_session.is_interrupted() {
        return;
    }

    let notification = BackgroundTaskNotification::subagent(
        ctx.agent_id.to_string(),
        ctx.call_id,
        &ctx.description,
        ctx.output_file,
        notif_status,
        error.as_deref(),
        final_message.as_deref(),
        Some(SubagentNotificationUsage {
            total_tokens: tracker.total_tokens(),
            tool_uses: tracker.tool_use_count,
            duration_ms,
        }),
        retained_worktree.map(|wt| SubagentNotificationWorktree {
            path: wt.path,
            branch: wt.branch,
        }),
    );

    ctx.parent_session
        .input_queue
        .enqueue_background_notification(notification, NotificationPriority::Next)
        .await;
    drop(delivery);
    ctx.parent_session.maybe_start_turn_for_pending_work().await;
}

fn terminal_outcome_from_status(
    status: crate::agent::AgentStatus,
    tracker: &SubagentProgressTracker,
) -> Option<ChildTurnOutcome> {
    match status {
        crate::agent::AgentStatus::Completed(msg) => Some(ChildTurnOutcome::Completed(
            msg.or_else(|| tracker.last_assistant_text.clone())
                .unwrap_or_default(),
        )),
        crate::agent::AgentStatus::Errored(err) => Some(ChildTurnOutcome::Failed(err)),
        crate::agent::AgentStatus::Interrupted | crate::agent::AgentStatus::Shutdown => {
            Some(ChildTurnOutcome::Interrupted)
        }
        crate::agent::AgentStatus::PendingInit
        | crate::agent::AgentStatus::Running
        | crate::agent::AgentStatus::NotFound => None,
    }
}

fn terminal_outcome_from_event(
    msg: &EventMsg,
    tracker: &SubagentProgressTracker,
    expected_turn_id: Option<&str>,
) -> Option<ChildTurnOutcome> {
    match msg {
        EventMsg::TurnComplete(ev) => {
            if let Some(expected) = expected_turn_id
                && ev.turn_id != expected
            {
                return None;
            }
            if let Some(error) = &ev.error {
                Some(ChildTurnOutcome::Failed(error.message.clone()))
            } else {
                let text = ev
                    .last_agent_message
                    .clone()
                    .or_else(|| tracker.last_assistant_text.clone())
                    .unwrap_or_default();
                Some(ChildTurnOutcome::Completed(text))
            }
        }
        EventMsg::TurnAborted(ev) => {
            if let Some(expected) = expected_turn_id
                && let Some(actual) = ev.turn_id.as_deref()
                && actual != expected
            {
                return None;
            }
            match &ev.reason {
                TurnAbortReason::Interrupted | TurnAbortReason::BudgetLimited => {
                    Some(ChildTurnOutcome::Interrupted)
                }
                other => Some(ChildTurnOutcome::Failed(format!(
                    "subagent aborted: {other:?}"
                ))),
            }
        }
        EventMsg::ShutdownComplete => Some(ChildTurnOutcome::Interrupted),
        _ => None,
    }
}

/// Auto-declines interactive approval/input prompts emitted by unattended subagents
/// so subagent turns never deadlock waiting on an unattached TUI dialog.
async fn handle_unattended_request(child_thread: &CodexThread, msg: &EventMsg) -> bool {
    match msg {
        EventMsg::ExecApprovalRequest(ev) => {
            let _ = child_thread
                .submit(Op::ExecApproval {
                    id: ev.approval_id.clone().unwrap_or_else(|| ev.call_id.clone()),
                    turn_id: Some(ev.turn_id.clone()),
                    decision: ReviewDecision::Denied {
                        rejection: "Unattended subagent cannot prompt for exec approval"
                            .to_string(),
                    },
                })
                .await;
            true
        }
        EventMsg::ApplyPatchApprovalRequest(ev) => {
            let _ = child_thread
                .submit(Op::PatchApproval {
                    id: ev.call_id.clone(),
                    decision: ReviewDecision::Denied {
                        rejection: "Unattended subagent cannot prompt for exec approval"
                            .to_string(),
                    },
                })
                .await;
            true
        }
        EventMsg::RequestPermissions(ev) => {
            let _ = child_thread
                .submit(Op::RequestPermissionsResponse {
                    id: ev.call_id.clone(),
                    response: RequestPermissionsResponse {
                        permissions: Default::default(),
                        scope: Default::default(),
                        strict_auto_review: false,
                    },
                })
                .await;
            true
        }
        EventMsg::RequestUserInput(ev) => {
            let _ = child_thread
                .submit(Op::UserInputAnswer {
                    id: ev.call_id.clone(),
                    response: RequestUserInputResponse {
                        answers: HashMap::new(),
                        outcome:
                            codex_protocol::request_user_input::RequestUserInputOutcome::Cancelled,
                    },
                })
                .await;
            true
        }
        EventMsg::ElicitationRequest(ev) => {
            let _ = child_thread
                .submit(Op::ResolveElicitation {
                    server_name: ev.server_name.clone(),
                    request_id: ev.id.clone(),
                    decision: ElicitationAction::Decline,
                    content: None,
                    meta: None,
                })
                .await;
            true
        }
        _ => false,
    }
}

async fn emit_progress(
    parent_session: &Session,
    parent_turn: &TurnContext,
    call_id: &str,
    agent_id: ThreadId,
    tracker: &SubagentProgressTracker,
) {
    parent_session
        .send_event(
            parent_turn,
            EventMsg::SubagentToolCallProgress(SubagentToolCallProgressEvent {
                call_id: call_id.to_string(),
                agent_id,
                tool_use_count: tracker.tool_use_count,
                total_tokens: tracker.total_tokens(),
                last_activity: tracker.last_activity(),
                recent_activities: tracker.recent_activities(),
            }),
        )
        .await;
}

pub(crate) async fn emit_task_updated(
    parent_session: &Session,
    parent_turn: &TurnContext,
    task: codex_protocol::protocol::SubagentTaskSnapshot,
) {
    parent_session
        .send_event(
            parent_turn,
            EventMsg::SubagentTaskUpdated(SubagentTaskUpdatedEvent { task }),
        )
        .await;
}

fn elapsed_ms(started_at: Instant) -> u64 {
    u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX)
}
