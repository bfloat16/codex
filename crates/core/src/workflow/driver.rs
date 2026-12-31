use super::AgentControl;
use super::Entry;
use super::WorkflowAgentStatus as Status;
use super::storage::Checkpoint;
use crate::context::BackgroundTaskNotification;
use crate::context::BackgroundTaskNotificationStatus as Report;
use crate::session::NotificationPriority;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use codex_protocol::protocol::Event;
use codex_protocol::protocol::EventMsg;
use codex_protocol::workflow::WorkflowAgent;
use codex_protocol::workflow::WorkflowDetail;
use codex_protocol::workflow::WorkflowStatus;
use codex_utils_string::truncate_middle_chars;
use codex_workflows::AgentRequest;
use codex_workflows::Event as Update;
use codex_workflows::Scripts;
use codex_workflows::Workflow;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::sync::Semaphore;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

pub(super) fn spawn(
    session: Arc<Session>,
    turn: Arc<TurnContext>,
    scripts: Scripts,
    entry: Arc<Mutex<Entry>>,
    workflow: Workflow,
    replay: Vec<Checkpoint>,
) {
    tokio::spawn(async move {
        let (cancel, args, id) = {
            let state = entry.lock().await;
            let Some(live) = &state.live else { return };
            (
                live.cancel.clone(),
                state.history.args.clone(),
                state.history.detail.task.id.clone(),
            )
        };
        let concurrency = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .saturating_sub(2)
            .clamp(1, 16);
        let slots = Semaphore::new(concurrency);
        let control = session.services.agent_control.clone();
        let target = turn.turn_metadata_state.workflow_token_target();
        let workflow = workflow.with_session(scripts.clone(), move || {
            control.rollout_budget().workflow_usage(target)
        });
        let run = Arc::new(Run {
            session,
            turn,
            scripts,
            entry,
            cancel,
            id,
            slots,
            writer: Semaphore::new(/*permits*/ 1),
        });
        let (tx, mut rx) = mpsc::channel(/*buffer*/ 32);
        let result = tokio::spawn(workflow.run(args, tx, run.cancel.clone()));
        let mut agents = JoinSet::new();
        let mut replay = replay.into_iter();
        run.publish().await;
        while let Some(event) = rx.recv().await {
            if run.cancel.is_cancelled() {
                continue;
            }
            match event {
                Update::Log(message) => {
                    let mut state = run.entry.lock().await;
                    let detail = &mut state.history.detail;
                    detail.task.message.clone_from(&message);
                    if detail.logs.len() == 200 {
                        detail.logs.remove(0);
                    }
                    detail.logs.push(message);
                }
                Update::Phase(phase) => {
                    let mut state = run.entry.lock().await;
                    let detail = &mut state.history.detail;
                    detail.task.message.clone_from(&phase);
                    if !detail.phases.contains(&phase) {
                        detail.phases.push(phase);
                    }
                }
                Update::Agent(request, reply) => {
                    let cached = replay.next().filter(|c| c.request == *request);
                    if cached.is_none() {
                        // Never reuse a suffix after a changed or incomplete step.
                        replay = Vec::new().into_iter();
                    }
                    let index = run.queue(&request).await;
                    if let Some(cached) = cached {
                        let value = cached.value.clone();
                        run.complete(
                            index,
                            Status::Completed,
                            Some(cached),
                            Some(display(&value)),
                        )
                        .await;
                        let _ = reply.send(Ok(value));
                    } else {
                        let run = run.clone();
                        agents.spawn(async move {
                            let result = run.agent(index, *request).await;
                            let _ = reply.send(Ok(result));
                        });
                    }
                }
            }
            run.publish().await;
        }
        let result = result.await.unwrap_or_else(|err| Err(err.into()));
        let interrupted = run.cancel.is_cancelled();
        if !agents.is_empty() {
            // A script can return without awaiting all the requests it submitted.
            let mut entry = run.entry.lock().await;
            if let Some(live) = entry.live.as_mut() {
                for control in live.controls.values() {
                    control.cancel.cancel();
                }
            }
        }
        while agents.join_next().await.is_some() {}
        run.finish(result, interrupted).await;
    });
}

fn display(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        _ => value.to_string(),
    }
}

pub(super) async fn refresh_agents(session: &Session, detail: &mut WorkflowDetail) {
    let prefix = format!("{}-", detail.task.id);
    for task in session.services.agent_control.list_tasks().await {
        if let Some(index) = task
            .tool_call_id
            .strip_prefix(&prefix)
            .and_then(|s| s.parse::<usize>().ok())
            && let Some(agent) = detail.agents.get_mut(index)
            && agent.thread_id.is_none()
        {
            agent.thread_id = Some(task.agent_id.to_string());
            agent.elapsed_ms = task
                .ended_at_ms
                .unwrap_or_else(|| chrono::Utc::now().timestamp_millis())
                .saturating_sub(task.started_at_ms)
                .max(0) as u64;
            agent.tokens = task.total_tokens;
            agent.activity = task.recent_activities;
        }
    }
}

struct Run {
    session: Arc<Session>,
    turn: Arc<TurnContext>,
    scripts: Scripts,
    entry: Arc<Mutex<Entry>>,
    cancel: CancellationToken,
    id: String,
    slots: Semaphore,
    writer: Semaphore,
}

impl Run {
    async fn publish(&self) {
        let task = self.entry.lock().await.history.detail.task.clone();
        let _ = self
            .session
            .get_tx_event()
            .send(Event {
                id: String::new(),
                msg: EventMsg::WorkflowUpdated(task),
            })
            .await;
    }

    async fn queue(&self, request: &AgentRequest) -> u32 {
        let mut state = self.entry.lock().await;
        let detail = &mut state.history.detail;
        let index = detail.task.total;
        detail.task.total += 1;
        let phase = if request.phase.is_empty() {
            "Agents".into()
        } else {
            request.phase.clone()
        };
        if !detail.phases.contains(&phase) {
            detail.phases.push(phase.clone());
        }
        detail.agents.push(WorkflowAgent {
            index,
            phase,
            label: request.label.clone(),
            prompt: truncate_middle_chars(&request.prompt, /*max_bytes*/ 4000),
            status: Status::Queued,
            thread_id: None,
            tokens: 0,
            elapsed_ms: 0,
            activity: Vec::new(),
            result: None,
        });
        state.history.cache.push(None);
        if let Some(live) = &mut state.live {
            live.controls.insert(
                index,
                AgentControl {
                    cancel: self.cancel.child_token(),
                    restart: false,
                },
            );
        }
        index
    }

    async fn agent(&self, index: u32, request: AgentRequest) -> Value {
        loop {
            let stop = {
                let state = self.entry.lock().await;
                let Some(control) = state
                    .live
                    .as_ref()
                    .and_then(|live| live.controls.get(&index))
                else {
                    return Value::Null;
                };
                control.cancel.clone()
            };
            let outcome = tokio::select! {
                biased;
                _ = stop.cancelled() => Err("Skipped".into()),
                Ok(_permit) = self.slots.acquire() => {
                    self.entry.lock().await.history.detail.agents[index as usize].status=Status::Running;
                    self.publish().await;
                    crate::agent::run_workflow_agent(self.session.clone(),self.turn.clone(),format!("{}-{index}",self.id),request.clone(),stop.clone()).await
                }
            };
            {
                let mut state = self.entry.lock().await;
                if let Some(live) = &mut state.live
                    && let Some(control) = live.controls.remove(&index)
                    && control.restart
                    && !self.cancel.is_cancelled()
                {
                    live.controls.insert(
                        index,
                        AgentControl {
                            cancel: self.cancel.child_token(),
                            restart: false,
                        },
                    );
                    continue;
                }
            }
            if stop.is_cancelled() {
                self.complete(index, Status::Skipped, None, None).await;
                return Value::Null;
            }
            match outcome {
                Ok(value) => {
                    let cached = Checkpoint {
                        request,
                        value: value.clone(),
                    };
                    self.complete(
                        index,
                        Status::Completed,
                        Some(cached),
                        Some(display(&value)),
                    )
                    .await;
                    return value;
                }
                Err(error) => {
                    self.complete(index, Status::Failed, None, Some(error))
                        .await;
                    return Value::Null;
                }
            }
        }
    }

    async fn complete(
        &self,
        index: u32,
        status: Status,
        cache: Option<Checkpoint>,
        text: Option<String>,
    ) {
        let Ok(_permit) = self.writer.acquire().await else {
            return;
        };
        let history = {
            let mut state = self.entry.lock().await;
            if let Some(live) = &mut state.live {
                live.controls.remove(&index);
            }
            let detail = &mut state.history.detail;
            detail.task.finished += 1;
            let agent = &mut detail.agents[index as usize];
            agent.status = status;
            agent.result = text.map(|text| truncate_middle_chars(&text, /*max_bytes*/ 4000));
            state.history.cache[index as usize] = cache;
            serde_json::to_vec(&state.history)
        };
        if let Ok(bytes) = history {
            self.checkpoint(bytes).await;
        }
        self.publish().await;
    }

    async fn checkpoint(&self, bytes: Vec<u8>) {
        if let Err(err) = super::storage::write(self.scripts.run_dir(), &self.id, bytes).await {
            tracing::warn!(%err,"workflow checkpoint failed");
        }
    }

    async fn finish(&self, result: anyhow::Result<Value>, interrupted: bool) {
        let delivery = self.session.input_queue.background_deliveries.token();
        let mut detail = self.entry.lock().await.history.detail.clone();
        refresh_agents(&self.session, &mut detail).await;
        let (live, status, report, text, name, call_id, history) = {
            let mut state = self.entry.lock().await;
            let Some(live) = state.live.take() else {
                return;
            };
            let (status, report, text) = if interrupted || live.cancel.is_cancelled() {
                if live.pause {
                    (WorkflowStatus::Paused, Report::Killed, "Paused".into())
                } else {
                    (WorkflowStatus::Stopped, Report::Killed, "Stopped".into())
                }
            } else {
                match result {
                    Ok(value) => (
                        WorkflowStatus::Completed,
                        Report::Completed,
                        display(&value),
                    ),
                    Err(error) => (WorkflowStatus::Failed, Report::Failed, error.to_string()),
                }
            };
            let name = detail.task.name.clone();
            detail.task.status = status;
            if status != WorkflowStatus::Paused {
                detail.task.ended_at = Some(chrono::Utc::now().timestamp());
                detail.result = Some(text.clone());
            }
            state.history.detail = detail;
            let call_id = state.history.call_id.clone();
            let history = serde_json::to_vec(&state.history);
            (live, status, report, text, name, call_id, history)
        };
        if let Ok(bytes) = history {
            self.checkpoint(bytes).await;
        }
        if live.shutdown {
            return;
        }
        self.publish().await;
        if status == WorkflowStatus::Paused {
            self.session.input_queue.notify_background_stop();
            return;
        }
        let path = self.scripts.run_dir().join(format!("{}.output", self.id));
        let output_file = tokio::fs::write(&path, &text)
            .await
            .ok()
            .map(|()| path.to_string_lossy().into_owned());
        let notification = BackgroundTaskNotification {
            task_id: self.id.clone(),
            call_id,
            command: name.clone(),
            output_file,
            status: Some(report),
            exit_code: None,
            summary: format!("Workflow {name} {}", report.as_str()),
            monitor_event: None,
            tail_preview: None,
            action_hint: None,
            result: Some(truncate_middle_chars(&text, /*max_bytes*/ 2000)),
            usage: None,
            worktree: None,
        };
        self.session
            .input_queue
            .enqueue_background_notification(notification, NotificationPriority::Next)
            .await;
        drop(delivery);
        self.session.maybe_start_turn_for_pending_work().await;
    }
}
