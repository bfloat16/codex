//! Session-scoped workflow history, live controls and typed app-server access.

mod driver;
mod storage;

use crate::codex_thread::CodexThread;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use codex_protocol::workflow::WorkflowAction;
use codex_protocol::workflow::WorkflowAgentStatus;
use codex_protocol::workflow::WorkflowDetail;
use codex_protocol::workflow::WorkflowSnapshot;
use codex_protocol::workflow::WorkflowStatus;
use codex_workflows::Scripts;
use codex_workflows::Workflow;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use storage::History;
use tokio::sync::Mutex;
use tokio::sync::OnceCell;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) fn explicit_args<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Value>, D::Error> {
    serde::Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Default)]
pub(crate) struct Registry {
    entries: RwLock<HashMap<String, Arc<Mutex<Entry>>>>,
    loaded: OnceCell<()>,
}

struct Entry {
    history: History,
    live: Option<Live>,
    // Scope approval to this exact in-memory script and run, never to a disk record.
    approved: bool,
}

#[derive(Default)]
struct Live {
    cancel: CancellationToken,
    pause: bool,
    shutdown: bool,
    controls: HashMap<u32, AgentControl>,
}

struct AgentControl {
    cancel: CancellationToken,
    restart: bool,
}

impl Registry {
    async fn load(&self, scripts: &Scripts) {
        self.loaded
            .get_or_init(|| async {
                let histories = storage::restore(scripts.run_dir()).await;
                let mut entries = self.entries.write().await;
                for history in histories {
                    entries
                        .entry(history.detail.task.id.clone())
                        .or_insert_with(|| {
                            Arc::new(Mutex::new(Entry {
                                history,
                                live: None,
                                approved: false,
                            }))
                        });
                }
            })
            .await;
    }

    async fn lookup(&self, id: &str) -> Result<Arc<Mutex<Entry>>, String> {
        self.entries
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| format!("Unknown workflow {id}"))
    }

    async fn entries(&self) -> Vec<Arc<Mutex<Entry>>> {
        self.entries.read().await.values().cloned().collect()
    }

    pub(crate) async fn running(&self) -> usize {
        let mut count = 0;
        for record in self.entries().await {
            count += usize::from(record.lock().await.live.is_some());
        }
        count
    }

    pub(crate) async fn shutdown(&self) {
        for record in self.entries().await {
            if let Some(live) = record.lock().await.live.as_mut() {
                live.shutdown = true;
                live.pause = true;
                live.cancel.cancel();
            }
        }
    }

    pub(crate) async fn stop(&self, id: &str) -> bool {
        if let Ok(record) = self.lookup(id).await
            && let Some(live) = record.lock().await.live.as_mut()
            && !live.cancel.is_cancelled()
        {
            live.cancel.cancel();
            return true;
        }
        false
    }
}

impl Session {
    pub(crate) async fn workflow_scripts(&self) -> Scripts {
        let config = self.get_config().await;
        let policy = &config.workflows;
        let mut scripts = Scripts::new(&config.codex_home, &self.thread_id.to_string())
            .with_policy(policy.allow.clone(), policy.deny.clone(), policy.named_only);
        if config.active_project.is_trusted() {
            scripts = scripts.with_project(&config.cwd);
        }
        if policy.require_approval {
            scripts = scripts.disable_nested();
        }
        self.services.workflows.load(&scripts).await;
        scripts
    }
}

pub(crate) struct Launch {
    pub(crate) script: String,
    pub(crate) name: Option<String>,
    pub(crate) args: Option<Value>,
    pub(crate) resume_from: Option<String>,
    pub(crate) call_id: String,
}

impl Launch {
    pub(crate) async fn start(
        mut self,
        session: Arc<Session>,
        turn: Arc<TurnContext>,
        scripts: Scripts,
        workflow: Workflow,
    ) -> anyhow::Result<String> {
        let registry = &session.services.workflows;
        let mut replay = Vec::new();
        if let Some(id) = self.resume_from {
            let old = registry.lookup(&id).await.map_err(anyhow::Error::msg)?;
            let old = old.lock().await;
            anyhow::ensure!(old.live.is_none(), "Pause the original run before resuming");
            self.args = self.args.or_else(|| old.history.args.clone());
            replay = old.history.prefix();
        }
        let id = format!("wf-{}", Uuid::new_v4());
        let path = scripts.persist(&id, &self.script)?;
        let history = History {
            detail: WorkflowDetail {
                task: WorkflowSnapshot {
                    id: id.clone(),
                    name: workflow.meta.name.clone(),
                    description: workflow.meta.description.clone(),
                    status: WorkflowStatus::Running,
                    started_at: chrono::Utc::now().timestamp(),
                    ended_at: None,
                    finished: 0,
                    total: 0,
                    message: String::new(),
                },
                phases: workflow
                    .meta
                    .phases
                    .iter()
                    .map(|phase| phase.title.clone())
                    .collect(),
                agents: Vec::new(),
                logs: Vec::new(),
                script: self.script,
                result: None,
            },
            args: self.args,
            name: self.name,
            call_id: self.call_id,
            cache: Vec::new(),
        };
        history.persist(scripts.run_dir()).await?;
        let entry = Arc::new(Mutex::new(Entry {
            history,
            live: Some(Live::default()),
            approved: turn.config.workflows.require_approval,
        }));
        registry
            .entries
            .write()
            .await
            .insert(id.clone(), entry.clone());
        let message = format!(
            "Workflow {} started in the background (task_id and runId: {id}). Script: {}. Its report arrives automatically. Use `task_stop` to cancel. {}",
            workflow.meta.name,
            path.display(),
            turn.background_wait_guidance()
        );
        driver::spawn(session, turn, scripts, entry, workflow, replay);
        Ok(message)
    }
}

impl CodexThread {
    pub async fn list_workflows(&self) -> Vec<WorkflowSnapshot> {
        self.session.workflow_scripts().await;
        let mut tasks = Vec::new();
        for record in self.session.services.workflows.entries().await {
            tasks.push(record.lock().await.history.detail.task.clone());
        }
        tasks.sort_by(|a, b| {
            b.started_at
                .cmp(&a.started_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        tasks
    }

    pub async fn read_workflow(&self, id: &str) -> Option<WorkflowDetail> {
        self.session.workflow_scripts().await;
        let entry = self.session.services.workflows.lookup(id).await.ok()?;
        let mut detail = entry.lock().await.history.detail.clone();
        if detail.task.status == WorkflowStatus::Running {
            driver::refresh_agents(&self.session, &mut detail).await;
        }
        Some(detail)
    }

    pub async fn control_workflow(
        &self,
        id: &str,
        action: WorkflowAction,
    ) -> Result<String, String> {
        let scripts = self.session.workflow_scripts().await;
        let registry = &self.session.services.workflows;
        let record = registry.lookup(id).await?;
        match action {
            WorkflowAction::Save {
                name,
                project,
                overwrite,
            } => {
                let source = record.lock().await.history.detail.script.clone();
                let path = tokio::task::spawn_blocking(move || {
                    scripts.save(&name, &source, project, overwrite)
                })
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
                Ok(format!("Saved workflow to {}", path.display()))
            }
            WorkflowAction::Pause | WorkflowAction::Stop => {
                let mut entry = record.lock().await;
                let live = entry.live.as_mut().ok_or("Workflow is not running")?;
                live.pause = matches!(action, WorkflowAction::Pause);
                live.cancel.cancel();
                Ok(if live.pause {
                    "Pausing workflow"
                } else {
                    "Stopping workflow"
                }
                .into())
            }
            WorkflowAction::Skip { index } | WorkflowAction::Restart { index } => {
                let mut entry = record.lock().await;
                let control = entry
                    .live
                    .as_mut()
                    .and_then(|live| live.controls.get_mut(&index))
                    .ok_or("Agent is not running")?;
                control.restart = matches!(action, WorkflowAction::Restart { .. });
                control.cancel.cancel();
                Ok(if control.restart {
                    "Restarting agent"
                } else {
                    "Skipping agent"
                }
                .into())
            }
            WorkflowAction::Resume => {
                let (source, name, approved) = {
                    let entry = record.lock().await;
                    if entry.live.is_some()
                        || entry.history.detail.task.status != WorkflowStatus::Paused
                    {
                        return Err("Only a paused workflow can be resumed".into());
                    }
                    (
                        entry.history.detail.script.clone(),
                        entry.history.name.clone(),
                        entry.approved,
                    )
                };
                let turn = self.session.new_default_turn().await;
                let workflow = Workflow::parse(&source).map_err(|e| e.to_string())?;
                crate::tools::handlers::workflow::approval::check_policy(
                    &turn,
                    name.as_deref(),
                    &workflow.meta,
                )
                .map_err(|e| e.to_string())?;
                if turn.config.workflows.require_approval && !approved {
                    return Err(format!(
                        "This run needs fresh approval. Ask Codex to resume {id} with the workflow tool."
                    ));
                }
                let mut entry = record.lock().await;
                if entry.live.is_some()
                    || entry.history.detail.task.status != WorkflowStatus::Paused
                {
                    return Err("Workflow already resumed".into());
                }
                let replay = entry.history.prefix();
                entry.live = Some(Live::default());
                entry.history.cache.clear();
                let detail = &mut entry.history.detail;
                detail.task.status = WorkflowStatus::Running;
                detail.task.finished = 0;
                detail.task.total = 0;
                detail.task.message = "Resuming".into();
                detail.agents.clear();
                drop(entry);
                driver::spawn(
                    self.session.clone(),
                    turn,
                    scripts,
                    record,
                    workflow,
                    replay,
                );
                Ok("Resuming workflow".into())
            }
        }
    }
}
