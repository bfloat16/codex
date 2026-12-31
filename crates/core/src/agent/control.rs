//! Session-scoped subagent controller aligned with Claude Code's `Agent` / `SendMessage` / `TaskStop`.

use super::lifecycle::ActiveSubagentGuard;
use super::lifecycle::LifecycleContext;
use super::lifecycle::emit_task_updated;
use super::lifecycle::is_background_tasks_disabled;
use super::lifecycle::run_foreground;
use super::lifecycle::spawn_background;
use super::role::DEFAULT_ROLE_NAME;
use super::role::apply_role_to_config;
use super::role::resolve_agent_definition;
use super::task::SubagentRunOutcome;
use super::task::SubagentTaskEntry;
use super::worktree::create_subagent_worktree;
use crate::codex_thread::GuardianRootMessage;
use crate::codex_thread::GuardianRootSnapshot;
use crate::config::Config;
use crate::config::RolloutBudgetConfig;
use crate::context::GuardianReviewEvidence;
use crate::context::is_contextual_user_fragment;
use crate::guardian::GUARDIAN_MAX_ROOT_MESSAGE_TOKENS;
use crate::guardian::guardian_truncate_text;
use crate::rollout_budget::RolloutBudget;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use crate::thread_manager::ResumeThreadWithHistoryOptions;
use crate::thread_manager::ThreadIdGenerator;
use crate::thread_manager::ThreadManagerState;
use crate::thread_manager::default_thread_id_generator;
use crate::thread_manager::stored_thread_to_initial_history;
use codex_agent_graph_store::ThreadSpawnEdgeStatus;
use codex_app_server_protocol::SubagentTranscriptEntry;
use codex_config::config_toml::AgentIsolationMode;
use codex_extension_api::ExtensionDataInit;
use codex_history::InitialHistory;
use codex_history::RolloutItem;
use codex_protocol::SessionId;
use codex_protocol::ThreadId;
use codex_protocol::config_types::SERVICE_TIER_DEFAULT_REQUEST_VALUE;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::models::ContentItem;
use codex_protocol::models::MessagePhase;
use codex_protocol::models::ResponseItem;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::SubAgentSource;
use codex_protocol::protocol::SubagentTaskSnapshot;
use codex_protocol::protocol::SubagentTaskStatus;
use codex_protocol::protocol::ThreadSource;
use codex_protocol::turn_input::TurnInputRequest;
use codex_protocol::turn_input::TurnInputSubmission;
use codex_protocol::user_input::UserInput;
use codex_thread_store::ReadThreadParams;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_string::truncate_middle_chars;
use indexmap::IndexMap;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::RwLock as StdRwLock;
use std::sync::Weak;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Instant;
use tokio::sync::Notify;
use tokio::sync::RwLock;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

const MAX_TRANSCRIPT_ENTRIES: usize = 40;
const MAX_TRANSCRIPT_ENTRY_CHARS: usize = 2_000;

pub(super) enum AgentRunMode {
    Tool,
    Workflow {
        schema: Option<serde_json::Value>,
        disallowed_tools: Vec<String>,
    },
}

/// Parameters for launching a subagent via the `agent` tool.
pub(crate) struct SpawnSubagentParams {
    pub(crate) call_id: String,
    pub(crate) description: String,
    pub(crate) prompt: String,
    pub(crate) subagent_type: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) reasoning_effort: Option<ReasoningEffort>,
    pub(crate) run_in_background: bool,
    pub(crate) name: Option<String>,
    pub(crate) fork_context: bool,
    pub(crate) isolation: Option<AgentIsolationMode>,
}

/// Outcome of `AgentControl::send_message`.
#[derive(Debug, Clone)]
pub(crate) enum SendMessageOutcome {
    /// Delivered to an actively running subagent (queued for next tool round).
    Queued {
        agent_id: ThreadId,
        target_label: String,
    },
    /// Automatically resumed a stopped/completed/unloaded subagent in the background.
    ResumedInBackground {
        agent_id: ThreadId,
        target_label: String,
        previous_status: String,
        output_file: Option<String>,
    },
}

/// Metadata returned when a running subagent is stopped via `task_stop` or UI.
#[derive(Debug, Clone)]
pub(crate) struct StoppedSubagentInfo {
    pub(crate) agent_id: ThreadId,
    pub(crate) description: String,
}

/// Typed outcome for `AgentControl::stop_agent`.
#[derive(Debug, Clone)]
pub(crate) enum StopAgentOutcome {
    Stopped(StoppedSubagentInfo),
    NotFound,
    NotRunning,
}

/// Shared session-scoped controller for spawning, tracking, messaging, and stopping subagents.
#[derive(Clone)]
pub(crate) struct AgentControl {
    manager: Weak<ThreadManagerState>,
    thread_id_generator: ThreadIdGenerator,
    session_id: Arc<StdRwLock<SessionId>>,
    rollout_budget: Arc<RolloutBudget>,
    tasks: Arc<RwLock<IndexMap<ThreadId, Arc<SubagentTaskEntry>>>>,
    name_registry: Arc<RwLock<HashMap<String, ThreadId>>>,
    agent_locks: Arc<RwLock<HashMap<ThreadId, Arc<Semaphore>>>>,
    root_service_tier: Arc<StdRwLock<Option<String>>>,
    active_count: Arc<AtomicUsize>,
    workflow_queue: Arc<Semaphore>,
    slot_released: Arc<Notify>,
    max_threads_override: Arc<StdRwLock<Option<usize>>>,
}

impl Default for AgentControl {
    fn default() -> Self {
        Self::new(
            Weak::new(),
            default_thread_id_generator(),
            /*rollout_budget*/ None,
        )
    }
}

impl AgentControl {
    pub(crate) fn new(
        manager: Weak<ThreadManagerState>,
        thread_id_generator: ThreadIdGenerator,
        rollout_budget: Option<RolloutBudgetConfig>,
    ) -> Self {
        let budget = RolloutBudget::default();
        if let Some(cfg) = rollout_budget {
            budget.configure(cfg);
        }
        Self {
            manager,
            thread_id_generator,
            session_id: Arc::new(StdRwLock::new(SessionId::from(ThreadId::new()))),
            rollout_budget: Arc::new(budget),
            tasks: Arc::new(RwLock::new(IndexMap::new())),
            name_registry: Arc::new(RwLock::new(HashMap::new())),
            agent_locks: Arc::new(RwLock::new(HashMap::new())),
            root_service_tier: Arc::new(StdRwLock::new(None)),
            active_count: Arc::new(AtomicUsize::new(0)),
            workflow_queue: Arc::new(Semaphore::new(/*permits*/ 1)),
            slot_released: Arc::new(Notify::new()),
            max_threads_override: Arc::new(StdRwLock::new(None)),
        }
    }

    /// Creates a child-scoped controller that shares session-wide concurrency/budget/identity
    /// state with the parent, while keeping an independent `tasks` map so a single child
    /// thread shutting down never terminates its parent's other sibling subagents.
    pub(crate) fn for_child_session(&self) -> Self {
        Self {
            manager: self.manager.clone(),
            thread_id_generator: Arc::clone(&self.thread_id_generator),
            session_id: Arc::clone(&self.session_id),
            rollout_budget: Arc::clone(&self.rollout_budget),
            tasks: Arc::new(RwLock::new(IndexMap::new())),
            name_registry: Arc::new(RwLock::new(HashMap::new())),
            agent_locks: Arc::new(RwLock::new(HashMap::new())),
            root_service_tier: Arc::clone(&self.root_service_tier),
            active_count: Arc::clone(&self.active_count),
            workflow_queue: Arc::clone(&self.workflow_queue),
            slot_released: Arc::clone(&self.slot_released),
            max_threads_override: Arc::clone(&self.max_threads_override),
        }
    }

    fn effective_max_threads(&self, config_limit: Option<usize>) -> Option<usize> {
        config_limit
            .or_else(|| {
                *self
                    .max_threads_override
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .or(crate::config::DEFAULT_AGENT_MAX_THREADS)
    }

    async fn agent_lock(&self, agent_id: ThreadId) -> Arc<Semaphore> {
        if let Some(lock) = self.agent_locks.read().await.get(&agent_id) {
            return Arc::clone(lock);
        }
        let mut locks = self.agent_locks.write().await;
        Arc::clone(
            locks
                .entry(agent_id)
                .or_insert_with(|| Arc::new(Semaphore::new(/*permits*/ 1))),
        )
    }

    pub(crate) fn with_session_id(&self, session_id: SessionId, max_threads: usize) -> Self {
        *self
            .session_id
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = session_id;
        *self
            .max_threads_override
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(max_threads);
        self.clone()
    }

    pub(crate) fn session_id(&self) -> SessionId {
        *self
            .session_id
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn generate_thread_id(&self) -> ThreadId {
        (self.thread_id_generator)()
    }

    pub(crate) fn rollout_budget(&self) -> &RolloutBudget {
        &self.rollout_budget
    }

    /// Returns `root_thread_id` followed by all currently loaded live descendant subagent IDs.
    pub(crate) async fn list_live_agent_subtree_thread_ids(
        &self,
        root_thread_id: ThreadId,
    ) -> CodexResult<Vec<ThreadId>> {
        let Ok(state) = self.upgrade() else {
            return Ok(vec![root_thread_id]);
        };
        let edges = state.list_live_thread_spawn_edges().await;
        let mut subtree = vec![root_thread_id];
        let mut idx = 0;
        while idx < subtree.len() {
            let current = subtree[idx];
            idx += 1;
            for &(parent, child) in &edges {
                if parent == current && !subtree.contains(&child) {
                    subtree.push(child);
                }
            }
        }
        Ok(subtree)
    }

    pub(crate) fn root_service_tier(&self) -> Option<String> {
        self.root_service_tier
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn set_root_service_tier(&self, service_tier: Option<String>) {
        *self
            .root_service_tier
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = service_tier;
    }

    fn upgrade(&self) -> CodexResult<Arc<ThreadManagerState>> {
        self.manager
            .upgrade()
            .ok_or_else(|| CodexErr::UnsupportedOperation("thread manager dropped".to_string()))
    }

    /// Returns the next spawn depth for a child created by a session with `parent_source`.
    pub(crate) fn next_depth(parent_source: &SessionSource) -> i32 {
        match parent_source {
            SessionSource::SubAgent(SubAgentSource::ThreadSpawn { depth, .. }) => depth + 1,
            _ => 1,
        }
    }

    /// Spawns and executes a subagent (synchronously in foreground or asynchronously in background).
    pub(crate) async fn run_agent(
        &self,
        parent_session: Arc<Session>,
        parent_turn: Arc<TurnContext>,
        params: SpawnSubagentParams,
        parent_cancel: CancellationToken,
    ) -> Result<SubagentRunOutcome, String> {
        self.run_agent_with_mode(
            parent_session,
            parent_turn,
            params,
            parent_cancel,
            AgentRunMode::Tool,
        )
        .await
    }

    pub(super) async fn run_agent_with_mode(
        &self,
        parent_session: Arc<Session>,
        parent_turn: Arc<TurnContext>,
        params: SpawnSubagentParams,
        parent_cancel: CancellationToken,
        mode: AgentRunMode,
    ) -> Result<SubagentRunOutcome, String> {
        let state = self.upgrade().map_err(|err| err.to_string())?;

        // Check nesting depth limit.
        let depth = Self::next_depth(&parent_turn.session_source);
        let max_depth = parent_turn.config.agent_max_depth;
        if depth > max_depth {
            return Err(format!(
                "Agent nesting depth limit ({max_depth}) reached. Complete your task directly using your tools."
            ));
        }

        // Acquire concurrency slot respecting `agents.max_concurrent_threads_per_session`
        // and the session default (`DEFAULT_AGENT_MAX_THREADS`).
        let max_threads = self.effective_max_threads(parent_turn.config.agent_max_threads);
        let can_background = matches!(mode, AgentRunMode::Tool);
        let guard = match &mode {
            AgentRunMode::Tool => self.try_acquire_slot(max_threads)?,
            AgentRunMode::Workflow { .. } => {
                // Only the head of the FIFO waits for releases. Its successor always
                // rechecks capacity, even if the head was cancelled as a slot opened.
                let wait_for_slot = async {
                    let _head = self
                        .workflow_queue
                        .acquire()
                        .await
                        .map_err(|e| e.to_string())?;
                    loop {
                        if let Ok(guard) = self.try_acquire_slot(max_threads) {
                            break Ok::<_, String>(guard);
                        }
                        self.slot_released.notified().await;
                    }
                };
                tokio::select! {
                    biased;
                    _ = parent_cancel.cancelled() => return Err("workflow agent cancelled".to_string()),
                    guard = wait_for_slot => guard?,
                }
            }
        };

        // Build child config from parent turn runtime state + role overrides + model overrides.
        let mut child_config = build_child_base_config(&parent_turn)?;
        let requested_role = params.subagent_type.as_deref().unwrap_or(DEFAULT_ROLE_NAME);
        let definition = apply_role_to_config(&mut child_config, Some(requested_role)).await?;
        let workflow_schema = match mode {
            AgentRunMode::Tool => None,
            AgentRunMode::Workflow {
                schema,
                disallowed_tools,
            } => {
                super::workflow::configure_child(
                    &mut child_config,
                    schema.as_ref(),
                    disallowed_tools,
                )?;
                schema
            }
        };

        apply_requested_model_overrides(
            &parent_session,
            &parent_turn,
            &mut child_config,
            params.model.as_deref(),
            params.reasoning_effort,
        )
        .await?;
        apply_service_tier(&parent_session, self.root_service_tier(), &mut child_config).await;

        if !can_background && parent_cancel.is_cancelled() {
            return Err("workflow agent cancelled".to_string());
        }

        // Effective isolation & background flags.
        let effective_isolation = params.isolation.or(definition.isolation);
        let should_run_async = can_background
            && (params.run_in_background || definition.background)
            && !is_background_tasks_disabled();

        // Optional isolated git worktree.
        let worktree = if matches!(effective_isolation, Some(AgentIsolationMode::Worktree)) {
            let wt = create_subagent_worktree(
                child_config.codex_home.to_path_buf(),
                child_config.cwd.to_path_buf(),
            )
            .await?;
            let wt_cwd = AbsolutePathBuf::from_absolute_path(&wt.cwd)
                .map_err(|err| format!("invalid worktree path: {err}"))?;
            let wt_root = AbsolutePathBuf::from_absolute_path(&wt.root)
                .map_err(|err| format!("invalid worktree root path: {err}"))?;
            child_config.cwd = wt_cwd;
            child_config.workspace_roots = vec![wt_root.clone()];
            child_config.workspace_roots_explicit = true;
            child_config.permissions.set_workspace_roots(vec![wt_root]);
            Some(wt)
        } else {
            None
        };

        let resolved_model = child_config.model.clone();
        let child_source = SessionSource::SubAgent(SubAgentSource::ThreadSpawn {
            parent_thread_id: parent_session.thread_id,
            depth,
            agent_nickname: params.name.clone(),
            agent_role: Some(definition.agent_type.clone()),
        });

        // Build fresh environments when the child runs in a worktree or read-only role
        // so it never inherits the parent's writable workspace roots or owner profile.
        let inherited_environments = if worktree.is_some() || definition.read_only {
            None
        } else {
            Some(parent_turn.environments.clone())
        };
        let inherited_exec_policy = Some(Arc::clone(&parent_session.services.exec_policy));
        let child_agent_control = self.for_child_session();

        // Reattaching a child replaces live events with its stored items. Keep the
        // parent's history mode so paginated sessions retain tool completions.
        let new_thread = if params.fork_context {
            let forked_history = build_forked_history(&parent_session).await;
            let mut extension_data = ExtensionDataInit::default();
            if let Some(pin) = parent_session.active_reasoning_effort_pin().await {
                extension_data.insert(pin);
            }
            state
                .fork_thread_with_source(
                    child_config,
                    forked_history,
                    Some(parent_turn.history_mode),
                    child_agent_control,
                    child_source,
                    Some(ThreadSource::Subagent),
                    Some(parent_session.thread_id),
                    Some(parent_session.thread_id),
                    inherited_environments,
                    inherited_exec_policy,
                    /*environments*/ None,
                    extension_data,
                )
                .await
        } else {
            state
                .spawn_new_thread_with_source(
                    child_config,
                    child_agent_control,
                    child_source,
                    Some(parent_turn.history_mode),
                    Some(parent_session.thread_id),
                    /*forked_from_thread_id*/ None,
                    Some(ThreadSource::Subagent),
                    /*metrics_service_name*/ None,
                    inherited_environments,
                    inherited_exec_policy,
                    /*environments*/ None,
                )
                .await
        };

        let new_thread = match new_thread {
            Ok(thread) => thread,
            Err(err) => {
                if let Some(wt) = worktree {
                    let _ = wt.cleanup_if_unchanged().await;
                }
                return Err(format!("failed to spawn subagent: {err}"));
            }
        };

        let agent_id = new_thread.thread_id;
        let child_thread = new_thread.thread;
        let output_file = child_thread
            .rollout_path()
            .map(|p| p.to_string_lossy().to_string());

        // Persist parent -> child edge for cascade deletion on `thread/delete`.
        if let Some(graph_store) = state.agent_graph_store() {
            let _ = graph_store
                .upsert_thread_spawn_edge(
                    parent_session.thread_id,
                    agent_id,
                    ThreadSpawnEdgeStatus::Open,
                )
                .await;
        }

        // Register human-readable name if provided.
        if let Some(name) = params
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.name_registry
                .write()
                .await
                .insert(name.to_string(), agent_id);
        }

        let worktree_path = worktree
            .as_ref()
            .map(|wt| wt.cwd.to_string_lossy().to_string());
        let worktree_branch = worktree.as_ref().and_then(|wt| wt.branch.clone());

        let snapshot = SubagentTaskSnapshot {
            agent_id,
            tool_call_id: params.call_id.clone(),
            agent_type: definition.agent_type.clone(),
            name: params.name.clone(),
            description: params.description.clone(),
            prompt: params.prompt.clone(),
            model: resolved_model,
            status: SubagentTaskStatus::Running,
            is_backgrounded: should_run_async,
            started_at_ms: chrono::Utc::now().timestamp_millis(),
            ended_at_ms: None,
            tool_use_count: 0,
            total_tokens: 0,
            last_activity: None,
            recent_activities: Vec::new(),
            result_preview: None,
            error: None,
            worktree_path,
            worktree_branch,
            output_file: output_file.clone(),
        };

        let entry = SubagentTaskEntry::new(snapshot.clone(), worktree, can_background);
        self.tasks
            .write()
            .await
            .insert(agent_id, Arc::clone(&entry));
        emit_task_updated(&parent_session, &parent_turn, snapshot).await;

        // Subscribe BEFORE starting the child's turn so no events (including fast `TurnComplete`)
        // are missed, and without stealing events from `app-server`'s `next_event()` consumer.
        let event_rx = child_thread.subscribe_events();

        // Submit the initial user prompt to start the child's turn.
        let initial_input = vec![UserInput::Text {
            text: params.prompt,
            text_elements: Vec::new(),
        }];
        let mut input = TurnInputRequest::user_input(initial_input);
        input.start.final_output_json_schema = workflow_schema.clone();
        if !can_background && (parent_cancel.is_cancelled() || entry.abort_token.is_cancelled()) {
            let _ = child_thread.submit(Op::Shutdown).await;
            if let Some(wt) = entry.take_worktree() {
                let _ = wt.cleanup_if_unchanged().await;
            }
            let updated = entry.mark_terminal(
                SubagentTaskStatus::Killed,
                /*result_text*/ None,
                /*error*/ None,
                /*retained_worktree*/ None,
                &Default::default(),
            );
            emit_task_updated(&parent_session, &parent_turn, updated).await;
            return Err("workflow agent cancelled".to_string());
        }
        let expected_turn_id = match child_thread.start_or_steer_turn(input).await {
            Ok(TurnInputSubmission::Started { turn_id })
            | Ok(TurnInputSubmission::Steered { turn_id }) => Some(turn_id),
            Ok(TurnInputSubmission::NotSubmitted { reason }) => {
                if let Some(wt) = entry.take_worktree() {
                    let _ = wt.cleanup_if_unchanged().await;
                }
                let err = format!("subagent initial prompt rejected: {reason:?}");
                let updated = entry.mark_terminal(
                    SubagentTaskStatus::Failed,
                    /*result_text*/ None,
                    Some(err.clone()),
                    /*retained_worktree*/ None,
                    &Default::default(),
                );
                emit_task_updated(&parent_session, &parent_turn, updated).await;
                return Err(err);
            }
            Err(err) => {
                if let Some(wt) = entry.take_worktree() {
                    let _ = wt.cleanup_if_unchanged().await;
                }
                let updated = entry.mark_terminal(
                    SubagentTaskStatus::Failed,
                    /*result_text*/ None,
                    Some(format!("failed to submit initial prompt: {err}")),
                    /*retained_worktree*/ None,
                    &Default::default(),
                );
                emit_task_updated(&parent_session, &parent_turn, updated).await;
                return Err(format!("failed to submit subagent prompt: {err}"));
            }
        };

        let lifecycle_ctx = LifecycleContext {
            parent_session,
            parent_turn,
            call_id: params.call_id,
            agent_id,
            is_one_shot: definition.is_one_shot,
            description: params.description.clone(),
            output_file: output_file.clone(),
            expected_turn_id,
            started_at: Instant::now(),
            entry,
            guard,
        };

        if should_run_async {
            spawn_background(child_thread, event_rx, lifecycle_ctx);
            Ok(SubagentRunOutcome::AsyncLaunched {
                agent_id,
                description: params.description,
                output_file,
            })
        } else {
            Ok(run_foreground(
                child_thread,
                event_rx,
                lifecycle_ctx,
                parent_cancel,
                workflow_schema,
            )
            .await)
        }
    }

    /// Sends a message to a subagent by `name` or `agent_id`.
    ///
    /// If the subagent is running, steers it at its next tool round.
    /// If stopped/completed/unloaded, resumes it in the background and delivers
    /// a `<task-notification>` upon completion.
    pub(crate) async fn send_message(
        &self,
        parent_session: Arc<Session>,
        parent_turn: Arc<TurnContext>,
        call_id: String,
        to: &str,
        message: String,
    ) -> Result<SendMessageOutcome, String> {
        let trimmed = to.trim();
        if trimmed.is_empty() {
            return Err("`to` must not be empty".to_string());
        }
        let agent_id = self.resolve_agent_id(trimmed).await.ok_or_else(|| {
            format!("No subagent found matching `{trimmed}`. Use an active agent name or agent_id.")
        })?;
        if agent_id == parent_session.thread_id {
            return Err("Cannot `send_message` to the parent session itself.".to_string());
        }

        // Serialize concurrent `send_message` calls targeting the same subagent so
        // two callers never spawn competing background loops on the same `rx_event`.
        let agent_lock = self.agent_lock(agent_id).await;
        let _agent_guard = agent_lock.acquire().await.map_err(|err| err.to_string())?;

        let state = self.upgrade().map_err(|err| err.to_string())?;
        let existing_entry = self.tasks.read().await.get(&agent_id).cloned();

        // If tracked as running, try to steer the live turn first. If the child
        // just finished racing with `send_message`, `start_or_steer_turn` returns
        // `Started { turn_id }` rather than `Steered`, in which case we fall through
        // and attach a fresh background lifecycle loop so the new turn is never orphaned.
        let mut pre_started_turn_id = None;
        if let Some(entry) = &existing_entry {
            let snap = entry.snapshot();
            if snap.status == SubagentTaskStatus::Running {
                let child = state
                    .get_thread(agent_id)
                    .await
                    .map_err(|err| format!("subagent {agent_id} is no longer live: {err}"))?;
                let rx = child.subscribe_events();
                match child
                    .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
                        text: message.clone(),
                        text_elements: Vec::new(),
                    }]))
                    .await
                    .map_err(|err| format!("failed to deliver message to {trimmed}: {err}"))?
                {
                    TurnInputSubmission::Steered { .. } => {
                        return Ok(SendMessageOutcome::Queued {
                            agent_id,
                            target_label: trimmed.to_string(),
                        });
                    }
                    TurnInputSubmission::Started { turn_id } => {
                        pre_started_turn_id = Some((turn_id, rx));
                    }
                    TurnInputSubmission::NotSubmitted { reason } => {
                        return Err(format!("subagent `{trimmed}` rejected message: {reason:?}"));
                    }
                }
            }
        }

        // Target is stopped/completed/evicted (or just finished) -> auto-resume in background.
        let previous_status = existing_entry
            .as_ref()
            .map(|e| format!("{:?}", e.snapshot().status).to_ascii_lowercase())
            .unwrap_or_else(|| "unloaded".to_string());
        let preserved_worktree_path = existing_entry
            .as_ref()
            .and_then(|e| e.snapshot().worktree_path);
        let preserved_worktree_branch = existing_entry
            .as_ref()
            .and_then(|e| e.snapshot().worktree_branch);

        let max_threads = self.effective_max_threads(parent_turn.config.agent_max_threads);
        let guard = self.try_acquire_slot(max_threads)?;

        let (child_thread, agent_type, description, name) = match state.get_thread(agent_id).await {
            Ok(live_thread) => {
                // Reject live threads that do not belong to this parent session.
                if existing_entry.is_none()
                    && !source_belongs_to_parent(
                        &live_thread.session_source,
                        parent_session.thread_id,
                    )
                {
                    return Err(format!(
                        "Agent `{trimmed}` does not belong to this session."
                    ));
                }
                let (agent_type, description, name) = existing_entry
                    .as_ref()
                    .map(|e| {
                        let s = e.snapshot();
                        (s.agent_type, s.description, s.name)
                    })
                    .unwrap_or_else(|| {
                        (
                            live_thread
                                .session_source
                                .get_agent_role()
                                .unwrap_or_else(|| DEFAULT_ROLE_NAME.to_string()),
                            "(resumed)".to_string(),
                            live_thread.session_source.get_nickname(),
                        )
                    });
                (live_thread, agent_type, description, name)
            }
            Err(_) => {
                // Reload from persisted rollout history and verify parent ownership.
                let stored = state
                    .read_stored_thread(ReadThreadParams {
                        thread_id: agent_id,
                        include_archived: true,
                        include_history: true,
                    })
                    .await
                    .map_err(|err| {
                        format!("Agent `{trimmed}` has no persisted transcript to resume: {err}")
                    })?;
                if existing_entry.is_none()
                    && !source_belongs_to_parent(&stored.source, parent_session.thread_id)
                {
                    return Err(format!(
                        "Agent `{trimmed}` does not belong to this session."
                    ));
                }
                let agent_type = stored
                    .agent_role
                    .clone()
                    .or_else(|| stored.source.get_agent_role())
                    .unwrap_or_else(|| DEFAULT_ROLE_NAME.to_string());
                let name = stored
                    .agent_nickname
                    .clone()
                    .or_else(|| stored.source.get_nickname());
                let description = existing_entry
                    .as_ref()
                    .map(|e| e.snapshot().description)
                    .unwrap_or_else(|| "(resumed)".to_string());
                let initial_history =
                    stored_thread_to_initial_history(stored, /*rollout_path*/ None)
                        .map_err(|err| format!("failed to load subagent history: {err}"))?;
                let mut child_config = build_child_resume_config(&parent_turn)?;
                let def = apply_role_to_config(&mut child_config, Some(&agent_type)).await;
                let is_read_only = def.as_ref().is_ok_and(|d| d.read_only);

                // If the subagent previously retained a git worktree on disk, resume inside it.
                let mut has_retained_worktree = false;
                if let Some(wt_path) = preserved_worktree_path.as_deref()
                    && std::path::Path::new(wt_path).is_dir()
                    && let Ok(wt_abs) = AbsolutePathBuf::from_absolute_path(wt_path)
                {
                    child_config.cwd = wt_abs.clone();
                    child_config.workspace_roots = vec![wt_abs.clone()];
                    child_config.workspace_roots_explicit = true;
                    child_config.permissions.set_workspace_roots(vec![wt_abs]);
                    has_retained_worktree = true;
                }

                let child_source = SessionSource::SubAgent(SubAgentSource::ThreadSpawn {
                    parent_thread_id: parent_session.thread_id,
                    depth: Self::next_depth(&parent_turn.session_source),
                    agent_nickname: name.clone(),
                    agent_role: Some(agent_type.clone()),
                });
                let inherited_environments = if has_retained_worktree || is_read_only {
                    None
                } else {
                    Some(parent_turn.environments.clone())
                };
                let resumed = state
                    .resume_thread_with_history_with_source(ResumeThreadWithHistoryOptions {
                        config: child_config,
                        initial_history,
                        agent_control: self.for_child_session(),
                        session_source: child_source,
                        parent_thread_id: Some(parent_session.thread_id),
                        environment_selections: None,
                        inherited_environments,
                        inherited_exec_policy: Some(Arc::clone(
                            &parent_session.services.exec_policy,
                        )),
                        client_mcp_extensions: None,
                    })
                    .await
                    .map_err(|err| format!("failed to resume subagent `{trimmed}`: {err}"))?;
                (resumed.thread, agent_type, description, name)
            }
        };

        let output_file = child_thread
            .rollout_path()
            .map(|p| p.to_string_lossy().to_string());
        let model = child_thread.config().await.model.clone();
        let def = resolve_agent_definition(&parent_turn.config, &agent_type);
        let is_one_shot = def.as_ref().is_some_and(|d| d.is_one_shot);

        let snapshot = SubagentTaskSnapshot {
            agent_id,
            tool_call_id: call_id.clone(),
            agent_type: agent_type.clone(),
            name: name.clone(),
            description: description.clone(),
            prompt: message.clone(),
            model,
            status: SubagentTaskStatus::Running,
            is_backgrounded: true,
            started_at_ms: chrono::Utc::now().timestamp_millis(),
            ended_at_ms: None,
            tool_use_count: 0,
            total_tokens: 0,
            last_activity: None,
            recent_activities: Vec::new(),
            result_preview: None,
            error: None,
            worktree_path: preserved_worktree_path,
            worktree_branch: preserved_worktree_branch,
            output_file: output_file.clone(),
        };

        let new_entry = SubagentTaskEntry::new(
            snapshot.clone(),
            /*worktree*/ None,
            /*can_background*/ true,
        );
        self.tasks
            .write()
            .await
            .insert(agent_id, Arc::clone(&new_entry));
        if let Some(name) = name {
            self.name_registry.write().await.insert(name, agent_id);
        }
        emit_task_updated(&parent_session, &parent_turn, snapshot).await;

        let (expected_turn_id, event_rx) = if let Some((turn_id, rx)) = pre_started_turn_id {
            (Some(turn_id), rx)
        } else {
            // Subscribe BEFORE starting the resumed turn so no events are missed and stale
            // events from prior turns are never replayed.
            let rx = child_thread.subscribe_events();
            let turn_id = match child_thread
                .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
                    text: message,
                    text_elements: Vec::new(),
                }]))
                .await
                .map_err(|err| format!("failed to submit message to resumed subagent: {err}"))?
            {
                TurnInputSubmission::Started { turn_id }
                | TurnInputSubmission::Steered { turn_id } => Some(turn_id),
                TurnInputSubmission::NotSubmitted { reason } => {
                    return Err(format!(
                        "resumed subagent `{trimmed}` rejected message: {reason:?}"
                    ));
                }
            };
            (turn_id, rx)
        };

        let lifecycle_ctx = LifecycleContext {
            parent_session,
            parent_turn,
            call_id,
            agent_id,
            is_one_shot,
            description,
            output_file: output_file.clone(),
            expected_turn_id,
            started_at: Instant::now(),
            entry: new_entry,
            guard,
        };
        spawn_background(child_thread, event_rx, lifecycle_ctx);

        Ok(SendMessageOutcome::ResumedInBackground {
            agent_id,
            target_label: trimmed.to_string(),
            previous_status,
            output_file,
        })
    }

    /// Stops a running subagent by `agent_id` or `name`.
    pub(crate) async fn stop_agent(&self, task_id_or_name: &str) -> StopAgentOutcome {
        let trimmed = task_id_or_name.trim();
        let Some(agent_id) = self.resolve_agent_id(trimmed).await else {
            return StopAgentOutcome::NotFound;
        };
        let Some(entry) = self.tasks.read().await.get(&agent_id).cloned() else {
            return StopAgentOutcome::NotFound;
        };
        let snap = entry.snapshot();
        if snap.status != SubagentTaskStatus::Running {
            return StopAgentOutcome::NotRunning;
        }
        entry.abort_token.cancel();
        if let Ok(state) = self.upgrade()
            && let Ok(child) = state.get_thread(agent_id).await
        {
            let _ = child.submit(Op::Interrupt).await;
        }
        StopAgentOutcome::Stopped(StoppedSubagentInfo {
            agent_id,
            description: snap.description,
        })
    }

    /// Moves all currently running foreground subagents into the background (`Ctrl+B`).
    pub(crate) async fn background_foreground_agents(&self) -> usize {
        if is_background_tasks_disabled() {
            return 0;
        }
        let entries: Vec<Arc<SubagentTaskEntry>> =
            self.tasks.read().await.values().cloned().collect();
        let mut count = 0usize;
        for entry in entries {
            let snap = entry.snapshot();
            if entry.can_background
                && snap.status == SubagentTaskStatus::Running
                && !snap.is_backgrounded
            {
                entry.background_notify.notify_one();
                count += 1;
            }
        }
        count
    }

    /// Returns `true` if any tracked subagent is currently running (foreground or background).
    pub(crate) async fn has_running_agents(&self) -> bool {
        self.tasks
            .read()
            .await
            .values()
            .any(|e| e.snapshot().status == SubagentTaskStatus::Running)
    }

    pub(crate) async fn running_background_count(&self) -> usize {
        self.tasks
            .read()
            .await
            .values()
            .filter(|entry| {
                let task = entry
                    .snapshot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                task.is_backgrounded && task.status == SubagentTaskStatus::Running
            })
            .count()
    }

    /// Returns bounded root conversation authorization state for Guardian when a subagent
    /// requests auto-review under a live root thread.
    pub(crate) async fn root_user_authorization(
        &self,
        thread_id: ThreadId,
    ) -> Option<GuardianRootSnapshot> {
        const MAX_ROOT_MESSAGES: usize = 8;
        let root_thread_id = ThreadId::from_string(&self.session_id().to_string()).ok()?;
        if root_thread_id == thread_id {
            return None;
        }
        let state = self.upgrade().ok()?;
        let root_thread = state.get_thread(root_thread_id).await.ok()?;
        let root_history = root_thread.session.clone_history().await;
        let history = root_history.conversation_history_snapshot();
        let root_evidence = root_thread
            .session
            .services
            .thread_extension_data
            .get_or_init(GuardianReviewEvidence::default);
        let authorization_version = root_evidence.authorization_version(history.as_ref());

        let mut messages = Vec::new();
        for item in root_history.raw_items() {
            let ResponseItem::Message { role, content, .. } = item else {
                continue;
            };
            if role != "user" && role != "assistant" {
                continue;
            }
            if role == "user" && content.iter().any(is_contextual_user_fragment) {
                continue;
            }
            let text: String = content
                .iter()
                .filter_map(|part| match part {
                    ContentItem::InputText { text } | ContentItem::OutputText { text } => {
                        Some(text.as_str())
                    }
                    ContentItem::InputImage { .. } | ContentItem::InputAudio { .. } => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let (truncated, _) = guardian_truncate_text(trimmed, GUARDIAN_MAX_ROOT_MESSAGE_TOKENS);
            let root_msg = if role == "user" {
                GuardianRootMessage::User(truncated)
            } else {
                GuardianRootMessage::Assistant(truncated)
            };
            messages.push(root_msg);
        }
        if messages.len() > MAX_ROOT_MESSAGES {
            messages.drain(..messages.len() - MAX_ROOT_MESSAGES);
        }
        Some(GuardianRootSnapshot {
            authorization_version,
            messages,
            trusted_skill_paths: Vec::new(),
        })
    }

    /// Stops all running subagents owned by this session without emitting `<task-notification>`
    /// wakeups (used during live rewind and idle interrupt).
    pub(crate) async fn stop_all_agents_silent(&self) {
        let entries: Vec<(ThreadId, Arc<SubagentTaskEntry>)> = self
            .tasks
            .read()
            .await
            .iter()
            .map(|(id, entry)| (*id, Arc::clone(entry)))
            .collect();
        for (agent_id, entry) in entries {
            // Suppress completion notifications before cancelling so racing background
            // loops never enqueue stale notifications into the parent's input queue.
            entry.notified.store(true, Ordering::Release);
            if entry.snapshot().status == SubagentTaskStatus::Running {
                entry.abort_token.cancel();
                if let Ok(state) = self.upgrade()
                    && let Ok(child) = state.get_thread(agent_id).await
                {
                    let _ = child.submit(Op::Interrupt).await;
                }
            }
        }
    }

    /// Stops and shuts down all running subagents owned by this session (called on session shutdown).
    pub(crate) async fn shutdown_all_agents(&self) {
        let entries: Vec<(ThreadId, Arc<SubagentTaskEntry>)> = self
            .tasks
            .read()
            .await
            .iter()
            .map(|(id, entry)| (*id, Arc::clone(entry)))
            .collect();
        for (agent_id, entry) in entries {
            entry.notified.store(true, Ordering::Release);
            entry.abort_token.cancel();
            if let Ok(state) = self.upgrade()
                && let Ok(child) = state.get_thread(agent_id).await
            {
                let _ = child.submit(Op::Shutdown).await;
            }
            if let Some(wt) = entry.take_worktree() {
                let _ = wt.cleanup_if_unchanged().await;
            }
        }
    }

    /// Returns snapshots for all tracked subagents (running first, then newest completed).
    pub(crate) async fn list_tasks(&self) -> Vec<SubagentTaskSnapshot> {
        let mut tasks: Vec<SubagentTaskSnapshot> = self
            .tasks
            .read()
            .await
            .values()
            .map(|e| e.snapshot())
            .collect();
        tasks.sort_by(|a, b| {
            let a_running = a.status == SubagentTaskStatus::Running;
            let b_running = b.status == SubagentTaskStatus::Running;
            b_running
                .cmp(&a_running)
                .then_with(|| b.started_at_ms.cmp(&a.started_at_ms))
        });
        tasks
    }

    /// Reads the live snapshot, initial prompt, and bounded recent transcript entries for a subagent.
    pub(crate) async fn read_task_detail(
        &self,
        agent_id_str: &str,
    ) -> Result<SubagentTaskDetail, String> {
        let agent_id = self
            .resolve_agent_id(agent_id_str.trim())
            .await
            .ok_or_else(|| format!("Subagent `{agent_id_str}` not found"))?;
        let entry = self
            .tasks
            .read()
            .await
            .get(&agent_id)
            .cloned()
            .ok_or_else(|| format!("Subagent `{agent_id_str}` is not tracked in this session"))?;
        let snapshot = entry.snapshot();

        let mut transcript = Vec::new();
        if let Ok(state) = self.upgrade() {
            if let Ok(child) = state.get_thread(agent_id).await {
                let history = child.session.clone_history().await;
                transcript = extract_transcript_entries(history.raw_items());
            } else if let Ok(stored) = state
                .read_stored_thread(ReadThreadParams {
                    thread_id: agent_id,
                    include_archived: true,
                    include_history: true,
                })
                .await
                && let Some(history) = stored.history
            {
                let items: Vec<ResponseItem> = history
                    .items
                    .into_iter()
                    .filter_map(|item| match item {
                        RolloutItem::ResponseItem(env) => Some(env.item),
                        _ => None,
                    })
                    .collect();
                transcript = extract_transcript_entries(items.iter());
            }
        }
        Ok(SubagentTaskDetail {
            snapshot,
            transcript,
        })
    }

    pub(crate) async fn resolve_agent_id(&self, target: &str) -> Option<ThreadId> {
        if let Some(id) = self.name_registry.read().await.get(target).copied() {
            return Some(id);
        }
        ThreadId::from_string(target).ok()
    }

    fn try_acquire_slot(&self, max_threads: Option<usize>) -> Result<ActiveSubagentGuard, String> {
        loop {
            let current = self.active_count.load(Ordering::Acquire);
            if let Some(limit) = max_threads
                && current >= limit
            {
                return Err(format!(
                    "Subagent concurrency limit reached ({limit} active subagents). Wait for a running agent to finish or stop one with `task_stop`."
                ));
            }
            if self
                .active_count
                .compare_exchange(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Ok(ActiveSubagentGuard::new(
                    Arc::clone(&self.active_count),
                    Arc::clone(&self.slot_released),
                ));
            }
        }
    }
}

/// Snapshot and bounded recent transcript returned by `read_task_detail`.
#[derive(Debug, Clone)]
pub struct SubagentTaskDetail {
    pub snapshot: SubagentTaskSnapshot,
    pub transcript: Vec<SubagentTranscriptEntry>,
}

fn build_child_base_config(turn: &TurnContext) -> Result<Config, String> {
    let mut config = (*turn.config).clone();
    config.token_budget = turn.configured_token_budget.clone();
    config.model = Some(turn.model_info().slug.clone());
    config.model_provider = turn.provider.info().clone();
    config.model_reasoning_effort = turn
        .reasoning_effort()
        .or(turn.model_info().default_reasoning_level.as_ref())
        .cloned();
    config.model_reasoning_summary = Some(turn.reasoning_summary());
    config.developer_instructions = turn.developer_instructions.clone();
    apply_runtime_overrides(&mut config, turn)?;
    Ok(config)
}

fn build_child_resume_config(turn: &TurnContext) -> Result<Config, String> {
    let mut config = build_child_base_config(turn)?;
    config.base_instructions = None;
    config.base_instructions_provenance = None;
    Ok(config)
}

fn apply_runtime_overrides(config: &mut Config, turn: &TurnContext) -> Result<(), String> {
    config
        .permissions
        .approval_policy
        .set(turn.approval_policy())
        .map_err(|err| format!("approval_policy is invalid: {err}"))?;
    config.approvals_reviewer = turn.approvals_reviewer();
    #[allow(deprecated)]
    let turn_cwd = turn.cwd.clone();
    config.cwd = turn_cwd;
    config
        .permissions
        .set_permission_profile_from_session_snapshot(
            turn.config
                .permissions
                .permission_profile_state()
                .snapshot(),
        )
        .map_err(|err| format!("permission_profile is invalid: {err}"))?;
    Ok(())
}

async fn apply_requested_model_overrides(
    session: &Session,
    turn: &TurnContext,
    config: &mut Config,
    requested_model: Option<&str>,
    requested_reasoning_effort: Option<ReasoningEffort>,
) -> Result<(), String> {
    let requested_model = requested_model.or(turn.config.agent_default_subagent_model.as_deref());
    let requested_reasoning_effort = requested_reasoning_effort
        .or_else(|| turn.config.agent_default_subagent_reasoning_effort.clone());

    if let Some(model_slug) = requested_model {
        if model_slug == "codex-auto-review" {
            return Err("Model `codex-auto-review` cannot be used for subagents".to_string());
        }
        config.model = Some(model_slug.to_string());
        let info = session
            .services
            .models_manager
            .get_model_info(model_slug, &config.to_models_manager_config())
            .await;
        if let Some(effort) = requested_reasoning_effort {
            config.model_reasoning_effort = Some(effort);
        } else if info.default_reasoning_level.is_some() {
            config.model_reasoning_effort = info.default_reasoning_level;
        }
    } else if let Some(effort) = requested_reasoning_effort {
        config.model_reasoning_effort = Some(effort);
    }

    Ok(())
}

async fn apply_service_tier(
    session: &Session,
    root_service_tier: Option<String>,
    config: &mut Config,
) {
    let Some(service_tier) = root_service_tier else {
        config.service_tier = None;
        return;
    };
    if service_tier == SERVICE_TIER_DEFAULT_REQUEST_VALUE {
        config.service_tier = Some(service_tier);
        return;
    }
    let Some(model) = config.model.as_deref() else {
        return;
    };
    let info = session
        .services
        .models_manager
        .get_model_info(model, &config.to_models_manager_config())
        .await;
    config.service_tier = info
        .supports_service_tier(service_tier.as_str())
        .then_some(service_tier);
}

fn source_belongs_to_parent(source: &SessionSource, parent_thread_id: ThreadId) -> bool {
    matches!(
        source,
        SessionSource::SubAgent(SubAgentSource::ThreadSpawn {
            parent_thread_id: owner,
            ..
        }) if *owner == parent_thread_id
    )
}

async fn build_forked_history(parent_session: &Session) -> InitialHistory {
    let history = parent_session.clone_history().await;
    let items: Vec<RolloutItem> = history
        .raw_items()
        .filter(|item| match item {
            ResponseItem::Message {
                role,
                content,
                phase,
                ..
            } => match role.as_str() {
                "user" => !content.iter().any(is_contextual_user_fragment),
                "assistant" => *phase == Some(MessagePhase::FinalAnswer) || phase.is_none(),
                _ => false,
            },
            _ => false,
        })
        .cloned()
        .map(codex_history::ResponseItemEnvelope::new)
        .map(RolloutItem::ResponseItem)
        .collect();
    if items.is_empty() {
        InitialHistory::New
    } else {
        InitialHistory::Forked(items)
    }
}

fn extract_transcript_entries<'a>(
    items: impl IntoIterator<Item = &'a ResponseItem>,
) -> Vec<SubagentTranscriptEntry> {
    let mut entries = Vec::new();
    for item in items {
        let ResponseItem::Message { role, content, .. } = item else {
            continue;
        };
        if role != "user" && role != "assistant" {
            continue;
        }
        let text: String = content
            .iter()
            .filter_map(|part| match part {
                ContentItem::InputText { text } | ContentItem::OutputText { text } => {
                    Some(text.as_str())
                }
                ContentItem::InputImage { .. } | ContentItem::InputAudio { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        entries.push(SubagentTranscriptEntry {
            role: role.clone(),
            text: truncate_middle_chars(trimmed, MAX_TRANSCRIPT_ENTRY_CHARS),
        });
    }
    if entries.len() > MAX_TRANSCRIPT_ENTRIES {
        let start = entries.len() - MAX_TRANSCRIPT_ENTRIES;
        entries.drain(..start);
    }
    entries
}
