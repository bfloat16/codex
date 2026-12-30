//! Observe an existing MCP call without invoking the server or owning its cancellation.

use std::sync::Arc;
use std::sync::Weak;
use std::time::Duration;

use codex_protocol::protocol::Event;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::McpTaskSnapshot;
use codex_protocol::protocol::McpTaskStatus;
use codex_protocol::protocol::McpTaskUpdatedEvent;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;

use super::McpTaskEntry;
use super::RegisteredMcpTask;
use crate::context::BackgroundTaskNotification;
use crate::context::BackgroundTaskNotificationStatus;
use crate::session::NotificationPriority;
use crate::session::session::Session;
use crate::unified_exec::monitor::MonitorEvents;

const SERVER: &str = "codex-monitor";
const UPDATE_CAPACITY: usize = 64;

#[derive(Clone)]
pub(super) enum Update {
    Progress {
        message: String,
        progress: Option<f64>,
        total: Option<f64>,
    },
    Finished(McpTaskStatus),
}

impl Session {
    pub(crate) async fn start_monitor(
        self: &Arc<Self>,
        task_id: &str,
        source_id: &str,
        description: &str,
        timeout: Option<Duration>,
    ) -> Result<(), String> {
        if [task_id, source_id, description]
            .iter()
            .any(|s| s.trim().is_empty())
        {
            return Err("MCP monitor requires task IDs and a description".to_string());
        }
        if source_id == task_id {
            return Err("An MCP monitor cannot watch itself".to_string());
        }

        // Subscribe and publish the new task under the same lock as progress and completion.
        let mut tasks = self.services.mcp_background_tasks.tasks.lock().await;
        if tasks.contains_key(task_id) {
            return Err(format!("MCP task {task_id} already exists"));
        }
        let source = tasks
            .get_mut(source_id)
            .filter(|entry| {
                entry.snapshot.status == McpTaskStatus::Running
                    && !entry.registration.abort_token.is_cancelled()
            })
            .ok_or_else(|| format!("No running MCP task with ID {source_id}"))?;
        if source.snapshot.server == SERVER {
            return Err("An MCP monitor cannot watch another monitor".to_string());
        }
        let source_abort = source.registration.abort_token.clone();
        let updates = source
            .updates
            .get_or_insert_with(|| broadcast::Sender::new(UPDATE_CAPACITY))
            .subscribe();
        let mut entry = McpTaskEntry::new(
            task_id.to_string(),
            SERVER.to_string(),
            description.to_string(),
            Some(format!("Watching MCP task {source_id}")),
        );
        entry.snapshot.is_backgrounded = true;
        let registration = entry.registration.clone();
        let task = entry.snapshot.clone();
        tasks.insert(task_id.to_string(), entry);
        emit_update(self, task.clone());
        drop(tasks);

        tokio::spawn(run_monitor(
            Arc::downgrade(self),
            task,
            registration,
            updates,
            source_abort,
            timeout,
        ));
        Ok(())
    }
}

async fn run_monitor(
    session: Weak<Session>,
    task: McpTaskSnapshot,
    registration: RegisteredMcpTask,
    mut updates: broadcast::Receiver<Update>,
    source_abort: CancellationToken,
    timeout: Option<Duration>,
) {
    let task_id = task.task_id;
    let mut events = MonitorEvents::new(task_id.clone(), task_id.clone(), task.tool.clone());
    let timer = async {
        match timeout {
            Some(duration) => tokio::time::sleep(duration).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(timer);
    let (status, error) = loop {
        let update = tokio::select! {
            biased;
            // An explicit stop already published Killed. Shutdown is silent.
            _ = registration.shutdown_token.cancelled() => return,
            _ = registration.abort_token.cancelled() => return,
            () = &mut timer => break (McpTaskStatus::Failed, Some("MCP monitor timed out")),
            () = events.wait() => {
                let Some(session) = session.upgrade() else {return};
                if let Err(reason) = events.flush(&session).await {
                    break (McpTaskStatus::Failed,Some(reason));
                }
                continue;
            }
            update = updates.recv() => update,
            _ = source_abort.cancelled() => Ok(Update::Finished(McpTaskStatus::Killed)),
        };
        match update {
            Ok(Update::Progress {
                message,
                progress,
                total,
            }) => {
                let Some(session) = session.upgrade() else {
                    return;
                };
                let Some(snapshot) = session
                    .services
                    .mcp_background_tasks
                    .record_progress(&task_id, message.clone(), progress, total)
                    .await
                else {
                    return;
                };
                emit_update(&session, snapshot);
                for line in message.lines() {
                    if registration.abort_token.is_cancelled() {
                        return;
                    }
                    events.push(line);
                }
            }
            Err(RecvError::Lagged(count)) => {
                // The terminal update is always last and cannot be overwritten.
                tracing::warn!(%task_id, count, "MCP monitor skipped progress updates");
            }
            Ok(Update::Finished(McpTaskStatus::Failed)) => {
                break (McpTaskStatus::Failed, Some("Watched MCP task failed"));
            }
            Ok(Update::Finished(status)) => break (status, None),
            Err(RecvError::Closed) => break (McpTaskStatus::Killed, None),
        }
    };

    let notification_status = match status {
        McpTaskStatus::Running => return,
        McpTaskStatus::Completed => BackgroundTaskNotificationStatus::Completed,
        McpTaskStatus::Failed => BackgroundTaskNotificationStatus::Failed,
        McpTaskStatus::Killed => BackgroundTaskNotificationStatus::Killed,
    };
    let Some(session) = session.upgrade() else {
        return;
    };
    events.finish(&session).await;
    let delivery = session.input_queue.background_deliveries.token();
    let Some(snapshot) = session
        .services
        .mcp_background_tasks
        .complete_task(
            &task_id,
            status,
            /*result_preview*/ None,
            error.map(str::to_string),
            /*output_file*/ None,
        )
        .await
    else {
        return;
    };
    if registration.shutdown_token.is_cancelled() || session.is_interrupted() {
        emit_update(&session, snapshot);
        return;
    }
    let mut notification = BackgroundTaskNotification::mcp_task(
        task_id,
        SERVER,
        &task.tool,
        /*output_file*/ None,
        notification_status,
        error,
        /*result_text*/ None,
    );
    notification.summary = match error {
        Some(reason) => format!("Monitor {} ended. {reason}", task.tool),
        None => format!("Monitor {} {}", task.tool, notification_status.as_str()),
    };
    session
        .input_queue
        .enqueue_background_notification(notification, NotificationPriority::Next)
        .await;
    drop(delivery);
    emit_update(&session, snapshot);
    session.maybe_start_turn_for_pending_work().await;
}

fn emit_update(session: &Session, task: McpTaskSnapshot) {
    let _ = session.get_tx_event().try_send(Event {
        id: String::new(),
        msg: EventMsg::McpTaskUpdated(McpTaskUpdatedEvent { task }),
    });
}
