use rand::Rng;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::collections::HashSet;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use tokio::sync::Notify;
use tokio::sync::mpsc;
use tokio::sync::watch;
use tokio::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::oneshot::Completion;

use crate::exec_env::CODEX_PERMISSION_PROFILE_ENV_VAR;
use crate::exec_env::CODEX_THREAD_ID_ENV_VAR;
use crate::exec_env::CODEX_VERSION_ENV_VAR;
use crate::exec_env::create_env;
use crate::exec_env::inject_apply_patch_env;
use crate::exec_env::inject_permission_profile_env;
use crate::exec_env::inject_session_env;
use crate::exec_policy::ExecApprovalRequest;
use crate::guardian::GuardianReviewContext;
use crate::sandboxing::ExecOptions;
use crate::sandboxing::ExecRequest;
use crate::sandboxing::ExecServerEnvConfig;
use crate::tools::ApprovalContext;
use crate::tools::context::ExecCommandToolOutput;
use crate::tools::events::ToolEmitter;
use crate::tools::events::ToolEventCtx;
use crate::tools::events::ToolEventStage;
use crate::tools::network_approval::DeferredNetworkApproval;
use crate::tools::network_approval::finish_deferred_network_approval;
use crate::tools::orchestrator::ToolOrchestrator;
use crate::tools::output_persistence::exec_command_inline_byte_budget;
use crate::tools::output_persistence::persist_disk_file_to_tool_results;
use crate::tools::output_persistence::persist_text_to_tool_results;
use crate::tools::runtimes::is_managed_proxy_env_var;
use crate::tools::runtimes::unified_exec::UnifiedExecAttempt;
use crate::tools::runtimes::unified_exec::UnifiedExecRequest as UnifiedExecToolRequest;
use crate::tools::runtimes::unified_exec::UnifiedExecRuntime;
use crate::tools::sandboxing::SandboxAttempt;
use crate::tools::sandboxing::ToolCtx;
use crate::tools::sandboxing::ToolError;
use crate::unified_exec::BACKGROUND_TERMINAL_WAIT_TIME_MS;
use crate::unified_exec::ExecCommandRequest;
use crate::unified_exec::MAX_UNIFIED_EXEC_PROCESSES;
use crate::unified_exec::ProcessEntry;
use crate::unified_exec::ProcessStore;
use crate::unified_exec::TimeoutAction;
use crate::unified_exec::UnifiedExecContext;
use crate::unified_exec::UnifiedExecError;
use crate::unified_exec::UnifiedExecProcessManager;
use crate::unified_exec::WriteStdinInteractionEvent;
use crate::unified_exec::WriteStdinRequest;
use crate::unified_exec::async_watcher::ExitWatcherParams;
use crate::unified_exec::async_watcher::emit_exec_end_for_unified_exec;
use crate::unified_exec::async_watcher::emit_failed_exec_end_for_unified_exec;
use crate::unified_exec::async_watcher::spawn_exit_watcher;
use crate::unified_exec::async_watcher::start_streaming_output;
use crate::unified_exec::disk_output::DiskOutputStats;
use crate::unified_exec::disk_output::DiskOutputWriter;
use crate::unified_exec::disk_output::MAX_TASK_OUTPUT_BYTES;
use crate::unified_exec::disk_output::ensure_task_output_file;
use crate::unified_exec::disk_output::remove_task_output_file;
use crate::unified_exec::disk_output::spawn_disk_output_task;
use crate::unified_exec::disk_output::task_output_path;
use crate::unified_exec::format_timeout_duration;
use crate::unified_exec::generate_chunk_id;
use crate::unified_exec::head_tail_buffer::HeadTailBuffer;
use crate::unified_exec::process::OutputHandles;
use crate::unified_exec::process::SpawnLifecycleHandle;
use crate::unified_exec::process::UnifiedExecProcess;
use crate::unified_exec::resolve_write_stdin_yield_time_ms;
use crate::unified_exec::shell_snapshot::shell_snapshot_request;
use crate::unified_exec::stall_watchdog::StallWatchdogConfig;
use crate::unified_exec::stall_watchdog::spawn_stall_watchdog;
use codex_network_proxy::NetworkPolicyDecider;
use codex_network_proxy::NetworkProxy;
use codex_protocol::config_types::ShellEnvironmentPolicy;
use codex_protocol::error::CodexErr;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::error::SandboxErr;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ExecCommandSource;
use codex_protocol::protocol::TerminalInteractionEvent;
use codex_protocol::shell_environment::is_non_inheritable_env_var;
use codex_sandboxing::SandboxCommand;
use codex_shell_command::is_dangerous_command::DangerousCommandPlatform;
use codex_tools::ToolName;
use codex_utils_output_truncation::approx_tokens_from_byte_count;
use codex_utils_path_uri::PathUri;

const UNIFIED_EXEC_ENV: [(&str, &str); 10] = [
    ("NO_COLOR", "1"),
    ("TERM", "dumb"),
    ("LANG", "C.UTF-8"),
    ("LC_CTYPE", "C.UTF-8"),
    ("LC_ALL", "C.UTF-8"),
    ("COLORTERM", ""),
    ("PAGER", "cat"),
    ("GIT_PAGER", "cat"),
    ("GH_PAGER", "cat"),
    ("CODEX_CI", "1"),
];
const NETWORK_ACCESS_DENIED_MESSAGE: &str =
    "Network access was denied by the Codex sandbox network proxy.";
const LATE_NETWORK_DENIAL_GRACE_PERIOD: Duration = Duration::from_millis(100);
const MAX_STDIN_APPROVAL_BYTES: usize = 8_000;
const INTERRUPT: &str = "\u{3}";

/// Test-only override for deterministic unified exec process IDs.
///
/// In production builds this value should remain at its default (`false`) and
/// must not be toggled.
static FORCE_DETERMINISTIC_PROCESS_IDS: AtomicBool = AtomicBool::new(false);

pub(super) fn set_deterministic_process_ids_for_tests(enabled: bool) {
    FORCE_DETERMINISTIC_PROCESS_IDS.store(enabled, Ordering::Relaxed);
}

fn deterministic_process_ids_forced_for_tests() -> bool {
    FORCE_DETERMINISTIC_PROCESS_IDS.load(Ordering::Relaxed)
}

fn should_use_deterministic_process_ids() -> bool {
    cfg!(test) || deterministic_process_ids_forced_for_tests()
}

pub(super) fn apply_unified_exec_env(mut env: HashMap<String, String>) -> HashMap<String, String> {
    for (key, value) in UNIFIED_EXEC_ENV {
        env.insert(key.to_string(), value.to_string());
    }
    env
}

pub(super) fn exec_env_policy_from_shell_policy(
    policy: &ShellEnvironmentPolicy,
) -> codex_exec_server::ExecEnvPolicy {
    let mut exclude = policy
        .exclude
        .iter()
        .map(std::string::ToString::to_string)
        .collect::<Vec<_>>();
    exclude.extend([
        CODEX_PERMISSION_PROFILE_ENV_VAR.to_string(),
        CODEX_VERSION_ENV_VAR.to_string(),
        codex_apply_patch::CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS_ENV_VAR.to_string(),
    ]);
    let mut r#set = policy.r#set.clone();
    r#set.retain(|key, _| {
        ![
            CODEX_PERMISSION_PROFILE_ENV_VAR,
            CODEX_VERSION_ENV_VAR,
            codex_apply_patch::CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS_ENV_VAR,
        ]
        .iter()
        .any(|runtime_key| key.eq_ignore_ascii_case(runtime_key))
            && !is_non_inheritable_env_var(key)
    });
    codex_exec_server::ExecEnvPolicy {
        inherit: policy.inherit.clone(),
        ignore_default_excludes: policy.ignore_default_excludes,
        exclude,
        r#set,
        include_only: policy
            .include_only
            .iter()
            .map(std::string::ToString::to_string)
            .collect(),
    }
}

fn env_overlay_for_exec_server(
    request_env: &HashMap<String, String>,
    local_policy_env: &HashMap<String, String>,
) -> HashMap<String, String> {
    request_env
        .iter()
        .filter(|(key, value)| {
            !is_non_inheritable_env_var(key)
                && (matches!(
                    key.as_str(),
                    CODEX_PERMISSION_PROFILE_ENV_VAR
                        | CODEX_VERSION_ENV_VAR
                        | codex_apply_patch::CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS_ENV_VAR
                ) || local_policy_env.get(*key) != Some(*value))
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn exec_server_env_for_request(
    request: &ExecRequest,
) -> (
    Option<codex_exec_server::ExecEnvPolicy>,
    HashMap<String, String>,
) {
    if let Some(exec_server_env_config) = &request.exec_server_env_config {
        let mut env =
            env_overlay_for_exec_server(&request.env, &exec_server_env_config.local_policy_env);
        if request.exec_server_shell_snapshot.is_some()
            && !exec_server_env_config.policy.r#set.contains_key("PATH")
        {
            env.remove("PATH");
        }
        if request.exec_server_managed_network.is_some() {
            for (key, value) in &request.env {
                if is_managed_proxy_env_var(key, value) {
                    env.insert(key.clone(), value.clone());
                }
            }
        }
        (Some(exec_server_env_config.policy.clone()), env)
    } else {
        (None, request.env.clone())
    }
}

fn exec_server_params_for_request(
    process_id: i32,
    request: &ExecRequest,
    tool_ctx: Option<&ToolCtx>,
    windows_sandbox_proxy_settings_mode: codex_sandboxing::WindowsSandboxProxySettingsMode,
    tty: bool,
) -> codex_exec_server::ExecParams {
    let (env_policy, env) = exec_server_env_for_request(request);
    let sandbox = request.exec_server_sandbox.clone().map(|mut sandbox| {
        sandbox.windows_sandbox_proxy_settings_mode = Some(windows_sandbox_proxy_settings_mode);
        sandbox
    });
    // Sandbox retries and memory-backed local launches can reuse a unified-exec
    // ID while the executor still retains the previous process.
    let exec_server_process_id =
        if request.exec_server_sandbox.is_some() || request.exec_server_shell_snapshot.is_some() {
            format!("{process_id}-{}", Uuid::new_v4())
        } else {
            process_id.to_string()
        };
    codex_exec_server::ExecParams {
        process_id: exec_server_process_id.into(),
        metadata: tool_ctx.map(|ctx| codex_exec_server::ExecMetadata {
            thread_id: Some(ctx.session.thread_id()),
            tool_call_id: Some(ctx.call_id.clone()),
        }),
        argv: request.command.clone(),
        cwd: request.cwd.clone(),
        env_policy,
        shell_snapshot: request.exec_server_shell_snapshot.clone(),
        env,
        tty,
        pipe_stdin: false,
        arg0: request.arg0.clone(),
        sandbox,
        enforce_managed_network: request.exec_server_enforce_managed_network,
        managed_network: request.exec_server_managed_network.clone(),
        network_proxy: request.exec_server_network_proxy.clone(),
    }
}

/// Borrowed process state prepared for a `write_stdin` or poll operation.
struct PreparedProcessHandles {
    process: Arc<UnifiedExecProcess>,
    output: OutputHandles,
    pause_state: Option<watch::Receiver<bool>>,
    session: Option<Arc<crate::session::session::Session>>,
    network_approval: Option<DeferredNetworkApproval>,
    call_id: String,
    hook_command: String,
    process_id: i32,
    tty: bool,
}

struct InitialExecCommandGuard {
    active: Option<Arc<AtomicBool>>,
}

impl Drop for InitialExecCommandGuard {
    fn drop(&mut self) {
        if let Some(active) = self.active.as_ref() {
            active.store(false, Ordering::Release);
        }
    }
}

async fn unregister_network_approval_for_entry(entry: &ProcessEntry) {
    if let Some(network_approval) = entry.network_approval.as_ref()
        && let Some(session) = entry.session.upgrade()
    {
        session
            .services
            .network_approval
            .unregister_call(network_approval.registration_id())
            .await;
    }
}

async fn finish_network_approval_after_process_exit_for_entry(
    entry: &ProcessEntry,
) -> Result<(), String> {
    let session = entry.session.upgrade();
    finish_deferred_network_approval_after_process_exit_for_session(
        session.as_ref(),
        entry.network_approval.clone(),
    )
    .await
}

async fn finish_deferred_network_approval_for_session(
    session: Option<&Arc<crate::session::session::Session>>,
    deferred: Option<DeferredNetworkApproval>,
) -> Result<(), String> {
    let Some(session) = session else {
        return Ok(());
    };
    finish_deferred_network_approval(session.as_ref(), deferred)
        .await
        .map_err(network_approval_error_message)
}

fn network_approval_error_message(err: ToolError) -> String {
    match err {
        ToolError::Rejected(message) => message,
        ToolError::Codex(err) => err.to_string(),
    }
}

async fn network_denial_message_for_session(
    session: Option<&Arc<crate::session::session::Session>>,
    deferred: Option<DeferredNetworkApproval>,
) -> String {
    let Some(session) = session else {
        return NETWORK_ACCESS_DENIED_MESSAGE.to_string();
    };
    match finish_deferred_network_approval(session.as_ref(), deferred).await {
        Ok(()) => NETWORK_ACCESS_DENIED_MESSAGE.to_string(),
        Err(err) => network_approval_error_message(err),
    }
}

async fn wait_for_late_network_denial(network_cancelled: Option<CancellationToken>) -> bool {
    let Some(network_cancelled) = network_cancelled else {
        return false;
    };
    if network_cancelled.is_cancelled() {
        return true;
    }

    tokio::select! {
        _ = network_cancelled.cancelled() => true,
        _ = tokio::time::sleep(LATE_NETWORK_DENIAL_GRACE_PERIOD) => false,
    }
}

async fn finish_deferred_network_approval_after_process_exit_for_session(
    session: Option<&Arc<crate::session::session::Session>>,
    deferred: Option<DeferredNetworkApproval>,
) -> Result<(), String> {
    wait_for_late_network_denial(
        deferred
            .as_ref()
            .map(DeferredNetworkApproval::cancellation_token),
    )
    .await;
    finish_deferred_network_approval_for_session(session, deferred).await
}

fn fail_process_with_message(process: &UnifiedExecProcess, message: String) -> UnifiedExecError {
    if let Some(message) = process.failure_message() {
        process.terminate();
        return UnifiedExecError::process_failed(message);
    }

    process.fail_and_terminate(message.clone());
    UnifiedExecError::process_failed(process.failure_message().unwrap_or(message))
}

#[allow(clippy::too_many_arguments)]
async fn emit_failed_initial_exec_end_if_unstored(
    process_started_alive: bool,
    context: &UnifiedExecContext,
    request: &ExecCommandRequest,
    cwd: PathUri,
    transcript: Arc<tokio::sync::Mutex<HeadTailBuffer>>,
    fallback_output: String,
    message: String,
    wall_time: Duration,
) {
    if process_started_alive {
        return;
    }

    emit_failed_exec_end_for_unified_exec(
        Arc::clone(&context.session),
        Arc::clone(&context.step_context.turn),
        context.call_id.clone(),
        request.command.clone(),
        cwd,
        Some(request.process_id.to_string()),
        transcript,
        fallback_output,
        message,
        wall_time,
    )
    .await;
}

fn terminate_process_on_network_denial(
    process: Arc<UnifiedExecProcess>,
    session: std::sync::Weak<crate::session::session::Session>,
    deferred: DeferredNetworkApproval,
) -> tokio::task::JoinHandle<()> {
    let network_cancelled = deferred.cancellation_token();
    let process_exited = process.cancellation_token();
    tokio::spawn(async move {
        let denied = tokio::select! {
            _ = network_cancelled.cancelled() => true,
            _ = process_exited.cancelled() => {
                wait_for_late_network_denial(Some(network_cancelled.clone())).await
            }
        };
        if !denied {
            return;
        }
        let session = session.upgrade();
        let message = network_denial_message_for_session(session.as_ref(), Some(deferred)).await;
        process.fail_and_terminate(message);
    })
}

impl UnifiedExecProcessManager {
    pub(crate) async fn allocate_process_id(&self) -> i32 {
        loop {
            let mut store = self.process_store.lock().await;
            store.expire_history();

            let process_id = if should_use_deterministic_process_ids() {
                // test or deterministic mode
                store
                    .reserved_process_ids
                    .iter()
                    .copied()
                    .chain(store.history.iter().map(|record| record.process_id))
                    .max()
                    .map(|m| std::cmp::max(m, 999) + 1)
                    .unwrap_or(1000)
            } else {
                // production mode → random
                rand::rng().random_range(1_000..100_000)
            };

            if store.reserved_process_ids.contains(&process_id)
                || store
                    .history
                    .iter()
                    .any(|record| record.process_id == process_id)
            {
                continue;
            }

            store.reserved_process_ids.insert(process_id);
            return process_id;
        }
    }

    pub(crate) async fn release_process_id(&self, process_id: i32) {
        let removed = {
            let mut store = self.process_store.lock().await;
            let entry = store.take_process(process_id);
            if !should_use_deterministic_process_ids() {
                store.reserved_process_ids.remove(&process_id);
            }
            entry
        };
        if let Some(entry) = removed {
            entry.notified.store(true, Ordering::Release);
            unregister_network_approval_for_entry(&entry).await;
        }
    }

    /// Removes a process entry that exited in the background once its exit
    /// watcher has taken ownership of notification delivery.
    pub(crate) async fn remove_exited_process(
        &self,
        process_id: i32,
        expected: &Arc<UnifiedExecProcess>,
    ) {
        let removed = {
            let mut store = self.process_store.lock().await;
            let matches = store
                .processes
                .get(&process_id)
                .is_some_and(|entry| Arc::ptr_eq(&entry.process, expected));
            if matches {
                store.remove(process_id)
            } else {
                None
            }
        };
        if let Some(entry) = removed {
            // `spawn_exit_watcher` already awaited `network_denial_monitor`, so
            // finish without sleeping a second late-denial grace window.
            let session = entry.session.upgrade();
            let _ = finish_deferred_network_approval_for_session(
                session.as_ref(),
                entry.network_approval.clone(),
            )
            .await;
        }
    }

    /// Removes any exited backgrounded entries whose notifications have already
    /// been drained into a follow-up turn.
    pub(crate) async fn purge_exited_notified_processes(&self) {
        let removed: Vec<ProcessEntry> = {
            let mut store = self.process_store.lock().await;
            let to_remove: Vec<i32> = store
                .processes
                .iter()
                .filter(|(_, entry)| {
                    entry.process.has_exited() && entry.notified.load(Ordering::Acquire)
                })
                .map(|(id, _)| *id)
                .collect();
            let mut removed = Vec::with_capacity(to_remove.len());
            for id in to_remove {
                if let Some(entry) = store.remove(id) {
                    removed.push(entry);
                }
            }
            removed
        };
        for entry in removed {
            let session = entry.session.upgrade();
            let _ = finish_deferred_network_approval_for_session(
                session.as_ref(),
                entry.network_approval.clone(),
            )
            .await;
        }
    }

    /// Moves any actively waiting foreground `exec_command` calls into the
    /// background without terminating their child processes, returning how many
    /// commands were newly backgrounded.
    pub(crate) async fn background_foreground_processes(&self) -> usize {
        if crate::unified_exec::is_background_tasks_disabled() {
            return 0;
        }
        let store = self.process_store.lock().await;
        let mut backgrounded_count = 0;
        for entry in store.processes.values() {
            if entry.can_background
                && entry.initial_exec_command_active.load(Ordering::Acquire)
                && !entry.process.has_exited()
                && !entry.user_background_requested.swap(true, Ordering::AcqRel)
            {
                entry.user_background_notify.notify_waiters();
                backgrounded_count += 1;
            }
        }
        backgrounded_count
    }

    pub(crate) async fn exec_command(
        &self,
        request: ExecCommandRequest,
        context: &UnifiedExecContext,
    ) -> Result<ExecCommandToolOutput, UnifiedExecError> {
        self.exec_command_inner(request, context, /*completion*/ None)
            .await
    }

    pub(super) async fn exec_command_inner(
        &self,
        request: ExecCommandRequest,
        context: &UnifiedExecContext,
        mut completion: Option<&mut Completion<'_>>,
    ) -> Result<ExecCommandToolOutput, UnifiedExecError> {
        let cwd = request.cwd.clone();
        let process = self
            .open_session_with_sandbox(&request, cwd.clone(), context)
            .await;

        let (attempt, mut deferred_network_approval) = match process {
            Ok((attempt, deferred_network_approval)) => (attempt, deferred_network_approval),
            Err(err) => {
                self.release_process_id(request.process_id).await;
                return Err(err);
            }
        };
        let UnifiedExecAttempt {
            process,
            permissions,
        } = attempt;
        let process = Arc::new(process);
        if let Some(completion) = completion.as_ref() {
            let _ = completion.process.set(Arc::clone(&process));
        }
        let network_denial_monitor = deferred_network_approval.as_ref().map(|deferred| {
            terminate_process_on_network_denial(
                Arc::clone(&process),
                Arc::downgrade(&context.session),
                deferred.clone(),
            )
        });

        let transcript = Arc::new(tokio::sync::Mutex::new(HeadTailBuffer::default()));
        let output_file_path = task_output_path(
            context.step_context.turn.config.codex_home.as_path(),
            &context.session.session_id().to_string(),
            request.process_id,
            &context.call_id,
        );
        let disk_stats = Arc::new(DiskOutputStats::new());
        let backgrounded = Arc::new(AtomicBool::new(
            request.run_in_background
                && completion.is_none()
                && request.timeout_action == TimeoutAction::AutoBackground,
        ));
        let notified = Arc::new(AtomicBool::new(false));
        let backgrounded_notify = Arc::new(Notify::new());

        // Attach the lossless disk writer before anything else so early output
        // produced during spawn's grace window is preserved from byte 0.
        let (disk_tx, disk_rx) = mpsc::unbounded_channel();
        let monitor = context
            .monitor
            .as_ref()
            .map(|spec| super::monitor::MonitorOutput {
                session: Arc::downgrade(&context.session),
                stopped: Arc::clone(&notified),
                events: super::monitor::MonitorEvents::new(
                    request.process_id.to_string(),
                    context.call_id.clone(),
                    spec.description.clone(),
                ),
                partial: Vec::new(),
            });
        spawn_disk_output_task(
            disk_rx,
            DiskOutputWriter::new(
                output_file_path.clone(),
                Arc::clone(&disk_stats),
                MAX_TASK_OUTPUT_BYTES,
            ),
            Arc::clone(&backgrounded),
            Arc::clone(&backgrounded_notify),
            Arc::clone(&process),
            monitor,
        );
        process.attach_disk_sink(disk_tx);

        let event_ctx = ToolEventCtx::new(
            context.session.as_ref(),
            context.step_context.turn.as_ref(),
            &context.call_id,
            /*turn_diff_tracker*/ None,
        );
        let emitter = ToolEmitter::unified_exec(
            &request.command,
            cwd.clone(),
            ExecCommandSource::UnifiedExecStartup,
            Some(request.process_id.to_string()),
        );
        emitter.emit(event_ctx, ToolEventStage::Begin).await;

        start_streaming_output(&process, context, Arc::clone(&transcript));
        let start = Instant::now();
        let can_background =
            completion.is_none() && request.timeout_action == TimeoutAction::AutoBackground;
        let user_background_requested = Arc::new(AtomicBool::new(false));
        let user_background_notify = Arc::new(Notify::new());
        // Register before waiting so turn interruption can find live foreground processes.
        // A short-lived monitor still owns its buffered events and terminal notification.
        let process_started_alive =
            context.monitor.is_some() || (!process.has_exited() && process.exit_code().is_none());
        let _initial_exec_command_guard = if process_started_alive {
            let initial_exec_command_active = Arc::new(AtomicBool::new(true));
            self.store_process(StoreProcessParams {
                process: Arc::clone(&process),
                context,
                command: &request.command,
                hook_command: request.hook_command.clone(),
                cwd: cwd.clone(),
                environment_id: request.turn_environment.selection.environment_id.clone(),
                permissions,
                started_at: start,
                process_id: request.process_id,
                tty: request.tty,
                network_approval: deferred_network_approval.clone(),
                network_denial_monitor,
                transcript: Arc::clone(&transcript),
                can_background,
                initial_exec_command_active: Arc::clone(&initial_exec_command_active),
                user_background_requested: Arc::clone(&user_background_requested),
                user_background_notify: Arc::clone(&user_background_notify),
                backgrounded: Arc::clone(&backgrounded),
                notified: Arc::clone(&notified),
                backgrounded_notify: Arc::clone(&backgrounded_notify),
                output_file: Some(output_file_path.clone()),
                disk_stats: Arc::clone(&disk_stats),
            })
            .await;
            InitialExecCommandGuard {
                active: Some(initial_exec_command_active),
            }
        } else {
            InitialExecCommandGuard { active: None }
        };

        if context.cancellation_token.is_cancelled() {
            // Cancellation can race process registration and the session-wide cleanup sweep.
            notified.store(true, Ordering::Release);
            process.terminate_confirmed().await?;
            process.wait_for_disk_drained().await;
            remove_task_output_file(&output_file_path).await;
            self.release_process_id(request.process_id).await;
            return Err(UnifiedExecError::process_failed(
                "Command interrupted".into(),
            ));
        }

        // Explicit `run_in_background`: return immediately with task metadata while
        // the exit watcher and stall watchdog manage the running command.
        if request.run_in_background
            && completion.is_none()
            && request.timeout_action == TimeoutAction::AutoBackground
            && process_started_alive
        {
            ensure_task_output_file(&output_file_path).await;
            backgrounded_notify.notify_waiters();
            return Ok(ExecCommandToolOutput {
                event_call_id: context.call_id.clone(),
                chunk_id: generate_chunk_id(),
                wall_time: Instant::now().saturating_duration_since(start),
                raw_output: Vec::new(),
                truncation_policy: context
                    .step_context
                    .turn
                    .model_info()
                    .truncation_policy
                    .into(),
                max_output_tokens: request.max_output_tokens,
                process_id: Some(request.process_id),
                output_file: Some(output_file_path.display().to_string()),
                persisted_output_size: None,
                exit_code: None,
                original_token_count: Some(0),
                output_omitted_bytes: None,
                hook_command: Some(request.hook_command.clone()),
            });
        }

        let yield_time_ms = request.yield_time_ms;
        // For the initial exec_command call, we both stream output to events
        // (via start_streaming_output above) and collect a snapshot here for
        // the tool response body.
        let wait = completion.as_ref().map_or_else(
            || Duration::from_millis(yield_time_ms),
            |completion| completion.timeout,
        );
        let deadline = start
            .checked_add(wait)
            .ok_or_else(|| UnifiedExecError::process_failed("timeout_ms is too large".into()))?;
        if completion.is_none()
            && !request.tty
            && process_started_alive
            && yield_time_ms >= BACKGROUND_TERMINAL_WAIT_TIME_MS
        {
            context
                .session
                .send_event(
                    context.step_context.turn.as_ref(),
                    EventMsg::TerminalInteraction(TerminalInteractionEvent {
                        call_id: context.call_id.clone(),
                        process_id: request.process_id.to_string(),
                        stdin: String::new(),
                    }),
                )
                .await;
        }
        let background_signal = can_background.then_some((
            user_background_requested.as_ref(),
            user_background_notify.as_ref(),
        ));
        let collected_output = Self::collect_output_until_deadline_or_background(
            process.output_handles(),
            Some(context.session.subscribe_elicitation_pause_state()),
            deadline,
            background_signal,
        )
        .await;
        let kill_on_timeout = completion.is_some() || request.timeout_action == TimeoutAction::Kill;
        let mut killed_for_timeout = false;
        if kill_on_timeout && !process.has_exited() {
            killed_for_timeout = true;
            notified.store(true, Ordering::Release);
            if let Some(completion) = completion.as_mut() {
                completion.timed_out = true;
            }
            process.mark_timed_out();
            if let Err(err) = process.terminate_confirmed().await {
                process.fail_and_terminate(err.to_string());
            }
        }
        let wall_time = Instant::now().saturating_duration_since(start);

        let original_token_count = usize::try_from(approx_tokens_from_byte_count(
            collected_output.total_bytes(),
        ))
        .unwrap_or(usize::MAX);
        let output_omitted_bytes = NonZeroUsize::new(collected_output.omitted_bytes());
        let mut collected = collected_output.to_bytes_with_omission_marker();
        if killed_for_timeout && completion.is_none() {
            let notice = format!(
                "Command timed out after {}\n",
                format_timeout_duration(wait)
            );
            let mut prefixed = notice.into_bytes();
            prefixed.extend_from_slice(&collected);
            collected = prefixed;
        }
        let text = String::from_utf8_lossy(&collected).to_string();
        let chunk_id = generate_chunk_id();
        if deferred_network_approval
            .as_ref()
            .is_some_and(DeferredNetworkApproval::is_cancelled)
        {
            notified.store(true, Ordering::Release);
            let message = network_denial_message_for_session(
                Some(&context.session),
                deferred_network_approval.take(),
            )
            .await;
            emit_failed_initial_exec_end_if_unstored(
                process_started_alive,
                context,
                &request,
                cwd.clone(),
                Arc::clone(&transcript),
                text.clone(),
                message.clone(),
                wall_time,
            )
            .await;
            let _ =
                tokio::time::timeout(Duration::from_secs(1), process.wait_for_disk_drained()).await;
            remove_task_output_file(&output_file_path).await;
            self.release_process_id(request.process_id).await;
            return Err(fail_process_with_message(process.as_ref(), message));
        }
        if let Some(message) = process.failure_message() {
            notified.store(true, Ordering::Release);
            let finish_result = finish_deferred_network_approval_for_session(
                Some(&context.session),
                deferred_network_approval.take(),
            )
            .await;
            emit_failed_initial_exec_end_if_unstored(
                process_started_alive,
                context,
                &request,
                cwd.clone(),
                Arc::clone(&transcript),
                text.clone(),
                message.clone(),
                wall_time,
            )
            .await;
            let _ =
                tokio::time::timeout(Duration::from_secs(1), process.wait_for_disk_drained()).await;
            remove_task_output_file(&output_file_path).await;
            self.release_process_id(request.process_id).await;
            if let Err(message) = finish_result {
                return Err(fail_process_with_message(process.as_ref(), message));
            }
            return Err(UnifiedExecError::process_failed(message));
        }
        let truncation_policy: codex_utils_output_truncation::TruncationPolicy = context
            .step_context
            .turn
            .model_info()
            .truncation_policy
            .into();
        let inline_budget =
            exec_command_inline_byte_budget(truncation_policy, request.max_output_tokens);
        let should_persist_large_output = completion.is_none()
            && (output_omitted_bytes.is_some() || collected.len() > inline_budget);
        let codex_home = context.step_context.turn.config.codex_home.as_path();
        let session_id = context.session.session_id().to_string();

        let process_id = request.process_id;
        let auto_background_if_alive =
            completion.is_none() && request.timeout_action == TimeoutAction::AutoBackground;
        let (response_process_id, exit_code, response_output_file, persisted_output_size) =
            if process_started_alive {
                // Serialize with `spawn_exit_watcher` via `interaction_lock` so the
                // transition to backgrounded vs foreground-completed is race-free.
                let _interaction_guard = process.interaction_lock().lock_owned().await;
                match self
                    .refresh_process_state(process_id, auto_background_if_alive)
                    .await
                {
                    ProcessStatus::Alive {
                        exit_code,
                        process_id,
                        output_file,
                        ..
                    } => {
                        if let Some(path) = output_file.as_deref() {
                            ensure_task_output_file(path).await;
                        }
                        if can_background
                            && !request.run_in_background
                            && user_background_requested.load(Ordering::Acquire)
                        {
                            let mut prefixed =
                                b"Command was moved to background by user.\n".to_vec();
                            prefixed.extend_from_slice(&collected);
                            collected = prefixed;
                        }
                        // Running/backgrounded commands continue streaming into `output_file`;
                        // keep `persisted_output_size = None` so we never claim "Full output saved"
                        // while the file is still growing.
                        (
                            Some(process_id),
                            exit_code,
                            output_file.map(|path| path.display().to_string()),
                            None,
                        )
                    }
                    ProcessStatus::Exited { exit_code, entry } => {
                        if let Err(message) =
                            finish_deferred_network_approval_after_process_exit_for_session(
                                Some(&context.session),
                                deferred_network_approval.take(),
                            )
                            .await
                        {
                            process.wait_for_disk_drained().await;
                            remove_task_output_file(&output_file_path).await;
                            return Err(fail_process_with_message(entry.process.as_ref(), message));
                        }
                        if !killed_for_timeout
                            && let Err(err) =
                                process.check_for_sandbox_denial_with_text(&text).await
                        {
                            process.wait_for_disk_drained().await;
                            remove_task_output_file(&output_file_path).await;
                            return Err(err.with_output_collection_metadata(
                                original_token_count,
                                output_omitted_bytes,
                            ));
                        }
                        process.wait_for_disk_drained().await;
                        let (kept_output_file, persisted_size) = if should_persist_large_output {
                            let persisted = match entry.output_file.as_deref() {
                                Some(src) => {
                                    persist_disk_file_to_tool_results(
                                        codex_home,
                                        &session_id,
                                        &context.call_id,
                                        src,
                                    )
                                    .await
                                }
                                None => None,
                            };
                            let persisted = match persisted {
                                Some(info) => Some(info),
                                None => {
                                    persist_text_to_tool_results(
                                        codex_home,
                                        &session_id,
                                        &context.call_id,
                                        &text,
                                        /*is_json*/ false,
                                    )
                                    .await
                                }
                            };
                            remove_task_output_file(&output_file_path).await;
                            match persisted {
                                Some(info) => (
                                    Some(info.path.display().to_string()),
                                    Some(info.original_size),
                                ),
                                None => (None, None),
                            }
                        } else {
                            remove_task_output_file(&output_file_path).await;
                            (None, None)
                        };
                        (None, exit_code, kept_output_file, persisted_size)
                    }
                    ProcessStatus::Unknown => {
                        return Err(UnifiedExecError::UnknownProcessId { process_id });
                    }
                }
            } else {
                // Short-lived command: emit the completed command item immediately
                // using the same helper as the background watcher.
                notified.store(true, Ordering::Release);
                process.wait_for_disk_drained().await;
                let finish_result =
                    finish_deferred_network_approval_after_process_exit_for_session(
                        Some(&context.session),
                        deferred_network_approval.take(),
                    )
                    .await;
                if let Err(message) = finish_result {
                    remove_task_output_file(&output_file_path).await;
                    emit_failed_initial_exec_end_if_unstored(
                        process_started_alive,
                        context,
                        &request,
                        cwd.clone(),
                        Arc::clone(&transcript),
                        text.clone(),
                        message.clone(),
                        wall_time,
                    )
                    .await;
                    self.release_process_id(request.process_id).await;
                    return Err(fail_process_with_message(process.as_ref(), message));
                }
                let exit_code = process.exit_code();
                let exit = exit_code.unwrap_or(-1);
                emit_exec_end_for_unified_exec(
                    Arc::clone(&context.session),
                    Arc::clone(&context.step_context.turn),
                    context.call_id.clone(),
                    request.command.clone(),
                    cwd.clone(),
                    Some(process_id.to_string()),
                    Arc::clone(&transcript),
                    text.clone(),
                    exit,
                    wall_time,
                    process.timed_out(),
                )
                .await;

                self.release_process_id(request.process_id).await;
                if let Err(err) = process.check_for_sandbox_denial_with_text(&text).await {
                    remove_task_output_file(&output_file_path).await;
                    return Err(err.with_output_collection_metadata(
                        original_token_count,
                        output_omitted_bytes,
                    ));
                }
                let (kept_output_file, persisted_size) = if should_persist_large_output {
                    let persisted = match persist_disk_file_to_tool_results(
                        codex_home,
                        &session_id,
                        &context.call_id,
                        &output_file_path,
                    )
                    .await
                    {
                        Some(info) => Some(info),
                        None => {
                            persist_text_to_tool_results(
                                codex_home,
                                &session_id,
                                &context.call_id,
                                &text,
                                /*is_json*/ false,
                            )
                            .await
                        }
                    };
                    remove_task_output_file(&output_file_path).await;
                    match persisted {
                        Some(info) => (
                            Some(info.path.display().to_string()),
                            Some(info.original_size),
                        ),
                        None => (None, None),
                    }
                } else {
                    remove_task_output_file(&output_file_path).await;
                    (None, None)
                };
                (None, exit_code, kept_output_file, persisted_size)
            };

        let response = ExecCommandToolOutput {
            event_call_id: context.call_id.clone(),
            chunk_id,
            wall_time,
            raw_output: collected,
            truncation_policy,
            max_output_tokens: request.max_output_tokens,
            process_id: response_process_id,
            output_file: response_output_file,
            persisted_output_size,
            exit_code,
            original_token_count: Some(original_token_count),
            output_omitted_bytes,
            hook_command: Some(request.hook_command.clone()),
        };

        Ok(response)
    }

    pub(crate) async fn write_stdin(
        &self,
        context: &UnifiedExecContext,
        request: WriteStdinRequest<'_>,
    ) -> Result<ExecCommandToolOutput, UnifiedExecError> {
        let process_id = request.process_id;

        // Different terminal sessions can be polled concurrently, but reads and
        // writes against one terminal must not overlap because they share a
        // draining output buffer and process lifecycle.
        let locked_process = {
            let store = self.process_store.lock().await;
            let entry = store
                .processes
                .get(&process_id)
                .ok_or(UnifiedExecError::UnknownProcessId { process_id })?;
            Arc::clone(&entry.process)
        };
        let _interaction_guard = locked_process.interaction_lock().lock_owned().await;
        // A queued write must observe strict review enabled while it was waiting.
        let strict_auto_review = context
            .session
            .active_turn_context_and_strict_auto_review()
            .await
            .is_some_and(|(_, _, strict)| strict);
        let approval = {
            let store = self.process_store.lock().await;
            let entry = store
                .processes
                .get(&process_id)
                .filter(|entry| Arc::ptr_eq(&entry.process, &locked_process))
                .ok_or(UnifiedExecError::UnknownProcessId { process_id })?;
            entry.stdin_approval(context, request.input, strict_auto_review)?
        };
        if let Some((approval, approval_reason)) = approval {
            let unreviewable_input_error = || {
                UnifiedExecError::StdinApproval(ToolError::Rejected(
                    "terminal input and permission details are too large to review safely; use a smaller input or start a new terminal with fewer grants".to_string(),
                ))
            };
            let reviewed = crate::guardian::format_guardian_action_pretty(
                &approval
                    .clone()
                    .into_guardian_request(/*exec_command_cwd_convention*/ None)
                    .map_err(|err| {
                        UnifiedExecError::StdinApproval(ToolError::Rejected(err.to_string()))
                    })?,
            )
            .map_err(|_| unreviewable_input_error())?;
            // Bound the entire serialized action plus its reason, including JSON
            // escaping. Reject, never execute an unreviewed tail.
            let oversized = reviewed.text.len().saturating_add(approval_reason.len())
                > MAX_STDIN_APPROVAL_BYTES;
            let size_check_result = if reviewed.truncated {
                "formatter_truncated"
            } else if oversized {
                "over_limit"
            } else {
                "within_limit"
            };
            let input_kind = if request.input.chars().all(char::is_control) {
                "control"
            } else {
                "text"
            };
            context.step_context.session_telemetry.counter(
                "codex.unified_exec.stdin_review.size_check",
                /*inc*/ 1,
                &[("result", size_check_result), ("input_kind", input_kind)],
            );
            if reviewed.truncated || oversized {
                return Err(unreviewable_input_error());
            }
            let approval_context = ApprovalContext {
                review_context: GuardianReviewContext::from(&context.step_context),
                cancellation_token: Some(context.cancellation_token.clone()),
                call_id: context.call_id.clone(),
                tool_name: ToolName::plain("write_stdin"),
                strict_auto_review,
                force_user_approval: false,
                approval_reason: Some(approval_reason),
                retry_reason: None,
                network_approval_context: None,
            };
            context
                .session
                .request_approval(approval, approval_context)
                .await
                .map_err(UnifiedExecError::StdinApproval)?;
        }

        // Revalidate the identity after approval: a removed process ID can be reused.
        let PreparedProcessHandles {
            process,
            output,
            pause_state,
            session,
            network_approval,
            call_id,
            hook_command,
            process_id,
            tty,
            ..
        } = self
            .prepare_process_handles(process_id, &locked_process)
            .await?;
        let wait_event_sent = if request.input.is_empty() {
            if let Some(WriteStdinInteractionEvent { session, turn }) =
                request.interaction_event.as_ref()
            {
                session
                    .send_event(
                        turn.as_ref(),
                        EventMsg::TerminalInteraction(TerminalInteractionEvent {
                            call_id: call_id.clone(),
                            process_id: process_id.to_string(),
                            stdin: String::new(),
                        }),
                    )
                    .await;
                true
            } else {
                false
            }
        } else {
            false
        };
        let mut status_after_write = None;

        if !request.input.is_empty() {
            if !tty {
                if request.input == INTERRUPT {
                    process.interrupt().await?;
                } else {
                    return Err(UnifiedExecError::StdinClosed);
                }
            } else {
                match process.write(request.input.as_bytes()).await {
                    Ok(()) => {
                        // Give the remote process a brief window to react so that we are
                        // more likely to capture its output in the poll below.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    Err(err) => {
                        let status = self
                            .refresh_process_state(
                                process_id, /*mark_backgrounded_if_alive*/ false,
                            )
                            .await;
                        if matches!(status, ProcessStatus::Exited { .. }) {
                            status_after_write = Some(status);
                        } else if matches!(err, UnifiedExecError::ProcessFailed { .. }) {
                            process.terminate();
                            self.release_process_id(process_id).await;
                            return Err(err);
                        } else {
                            return Err(err);
                        }
                    }
                }
            }
        }

        let yield_time_ms = resolve_write_stdin_yield_time_ms(
            Some(request.yield_time_ms),
            request.input.is_empty(),
            self.max_write_stdin_yield_time_ms,
        );
        let start = Instant::now();
        let deadline = start + Duration::from_millis(yield_time_ms);
        let collected_output =
            Self::collect_output_until_deadline(&output, pause_state, deadline).await;
        let wall_time = Instant::now().saturating_duration_since(start);

        let original_token_count = usize::try_from(approx_tokens_from_byte_count(
            collected_output.total_bytes(),
        ))
        .unwrap_or(usize::MAX);
        let output_omitted_bytes = NonZeroUsize::new(collected_output.omitted_bytes());
        let collected = collected_output.to_bytes_with_omission_marker();
        let chunk_id = generate_chunk_id();
        if network_approval
            .as_ref()
            .is_some_and(DeferredNetworkApproval::is_cancelled)
        {
            let message =
                network_denial_message_for_session(session.as_ref(), network_approval.clone())
                    .await;
            self.release_process_id(process_id).await;
            return Err(fail_process_with_message(process.as_ref(), message));
        }
        if let Some(message) = process.failure_message() {
            let finish_result = finish_deferred_network_approval_for_session(
                session.as_ref(),
                network_approval.clone(),
            )
            .await;
            self.release_process_id(process_id).await;
            if let Err(message) = finish_result {
                return Err(fail_process_with_message(process.as_ref(), message));
            }
            return Err(UnifiedExecError::process_failed(message));
        }

        // After polling, refresh_process_state tells us whether the process is
        // still alive or has exited and been removed from the store; we thread
        // that through so the handler can tag or suppress TerminalInteraction
        // with an appropriate process_id and exit_code.
        let status = if let Some(status) = status_after_write {
            status
        } else {
            self.refresh_process_state(process_id, /*mark_backgrounded_if_alive*/ false)
                .await
        };
        let inline_budget =
            exec_command_inline_byte_budget(request.truncation_policy, request.max_output_tokens);
        let exceeds_inline = output_omitted_bytes.is_some() || collected.len() > inline_budget;
        let codex_home = context.step_context.turn.config.codex_home.as_path();
        let session_id = context.session.session_id().to_string();

        let (process_id, exit_code, event_call_id, output_file, persisted_output_size) =
            match status {
                ProcessStatus::Alive {
                    exit_code,
                    call_id,
                    process_id,
                    output_file,
                } => (
                    Some(process_id),
                    exit_code,
                    call_id,
                    output_file.map(|path| path.display().to_string()),
                    None,
                ),
                ProcessStatus::Exited { exit_code, entry } => {
                    let call_id = entry.call_id.clone();
                    if let Err(message) =
                        finish_network_approval_after_process_exit_for_entry(&entry).await
                    {
                        return Err(fail_process_with_message(entry.process.as_ref(), message));
                    }
                    let (output_file, persisted_size) = if exceeds_inline {
                        let persisted = if output_omitted_bytes.is_some()
                            && let Some(src) = entry.output_file.as_deref()
                        {
                            let _ = tokio::time::timeout(
                                Duration::from_secs(2),
                                entry.process.wait_for_disk_drained(),
                            )
                            .await;
                            persist_disk_file_to_tool_results(
                                codex_home,
                                &session_id,
                                &context.call_id,
                                src,
                            )
                            .await
                        } else {
                            None
                        };
                        let persisted = match persisted {
                            Some(info) => Some(info),
                            None => {
                                let text = String::from_utf8_lossy(&collected);
                                persist_text_to_tool_results(
                                    codex_home,
                                    &session_id,
                                    &context.call_id,
                                    &text,
                                    /*is_json*/ false,
                                )
                                .await
                            }
                        };
                        match persisted {
                            Some(info) => (
                                Some(info.path.display().to_string()),
                                Some(info.original_size),
                            ),
                            None => (
                                entry.output_file.as_ref().map(|p| p.display().to_string()),
                                None,
                            ),
                        }
                    } else {
                        (
                            entry.output_file.as_ref().map(|p| p.display().to_string()),
                            None,
                        )
                    };
                    (None, exit_code, call_id, output_file, persisted_size)
                }
                ProcessStatus::Unknown => {
                    if process.has_exited() {
                        (None, process.exit_code(), call_id, None, None)
                    } else {
                        return Err(UnifiedExecError::UnknownProcessId {
                            process_id: request.process_id,
                        });
                    }
                }
            };

        let response = ExecCommandToolOutput {
            event_call_id,
            chunk_id,
            wall_time,
            raw_output: collected,
            truncation_policy: request.truncation_policy,
            max_output_tokens: request.max_output_tokens,
            process_id,
            output_file,
            persisted_output_size,
            exit_code,
            original_token_count: Some(original_token_count),
            output_omitted_bytes,
            hook_command: Some(hook_command.clone()),
        };

        let should_emit_interaction = !request.input.is_empty() || response.process_id.is_some();
        if should_emit_interaction
            && !(request.input.is_empty() && wait_event_sent)
            && let Some(WriteStdinInteractionEvent { session, turn }) = request.interaction_event
        {
            let interaction = TerminalInteractionEvent {
                call_id: response.event_call_id.clone(),
                process_id: response
                    .process_id
                    .unwrap_or(request.process_id)
                    .to_string(),
                stdin: request.input.to_string(),
            };
            session
                .send_event(turn.as_ref(), EventMsg::TerminalInteraction(interaction))
                .await;
        }

        Ok(response)
    }

    pub(crate) async fn next_write_stdin_yield_time_ms(
        &self,
        process_id: i32,
        input: &str,
        requested_yield_time_ms: Option<u64>,
    ) -> Result<u64, UnifiedExecError> {
        let process_exists = self
            .process_store
            .lock()
            .await
            .processes
            .contains_key(&process_id);
        if !process_exists {
            return Err(UnifiedExecError::UnknownProcessId { process_id });
        }

        Ok(resolve_write_stdin_yield_time_ms(
            requested_yield_time_ms,
            input.is_empty(),
            self.max_write_stdin_yield_time_ms,
        ))
    }

    async fn refresh_process_state(
        &self,
        process_id: i32,
        mark_backgrounded_if_alive: bool,
    ) -> ProcessStatus {
        let mut store = self.process_store.lock().await;
        let Some(entry) = store.processes.get_mut(&process_id) else {
            return ProcessStatus::Unknown;
        };

        let exit_code = entry.process.exit_code();
        let process_id = entry.process_id;

        if entry.process.has_exited() {
            // Suppress redundant background completion notification since the
            // caller is observing the exit directly in its tool response.
            entry.notified.store(true, Ordering::Release);
            let Some(entry) = store.remove(process_id) else {
                return ProcessStatus::Unknown;
            };
            ProcessStatus::Exited {
                exit_code,
                entry: Box::new(entry),
            }
        } else {
            if mark_backgrounded_if_alive && !entry.backgrounded.swap(true, Ordering::AcqRel) {
                entry.backgrounded_notify.notify_waiters();
            }
            ProcessStatus::Alive {
                exit_code,
                call_id: entry.call_id.clone(),
                process_id,
                output_file: entry.output_file.clone(),
            }
        }
    }

    async fn prepare_process_handles(
        &self,
        process_id: i32,
        expected_process: &Arc<UnifiedExecProcess>,
    ) -> Result<PreparedProcessHandles, UnifiedExecError> {
        let mut store = self.process_store.lock().await;
        let entry = store
            .processes
            .get_mut(&process_id)
            .ok_or(UnifiedExecError::UnknownProcessId { process_id })?;
        if !Arc::ptr_eq(&entry.process, expected_process) {
            return Err(UnifiedExecError::UnknownProcessId { process_id });
        }
        entry.last_used = Instant::now();
        let output = entry.process.output_handles().clone();
        let pause_state = entry
            .session
            .upgrade()
            .map(|session| session.subscribe_elicitation_pause_state());
        let session = entry.session.upgrade();

        Ok(PreparedProcessHandles {
            process: Arc::clone(&entry.process),
            output,
            pause_state,
            session,
            network_approval: entry.network_approval.clone(),
            call_id: entry.call_id.clone(),
            hook_command: entry.hook_command.clone(),
            process_id: entry.process_id,
            tty: entry.tty,
        })
    }

    async fn store_process(&self, params: StoreProcessParams<'_>) {
        let StoreProcessParams {
            process,
            context,
            command,
            hook_command,
            cwd,
            environment_id,
            permissions,
            started_at,
            process_id,
            tty,
            network_approval,
            network_denial_monitor,
            transcript,
            can_background,
            initial_exec_command_active,
            user_background_requested,
            user_background_notify,
            backgrounded,
            notified,
            backgrounded_notify,
            output_file,
            disk_stats,
        } = params;
        let entry = ProcessEntry {
            process: Arc::clone(&process),
            call_id: context.call_id.clone(),
            process_id,
            monitor_description: context
                .monitor
                .as_ref()
                .map(|spec| spec.description.clone()),
            archived: false,
            cwd: cwd.clone(),
            can_background,
            initial_exec_command_active,
            user_background_requested,
            user_background_notify,
            backgrounded: Arc::clone(&backgrounded),
            notified: Arc::clone(&notified),
            backgrounded_notify: Arc::clone(&backgrounded_notify),
            output_file: output_file.clone(),
            hook_command: hook_command.clone(),
            tty,
            environment_id,
            permissions,
            network_approval,
            session: Arc::downgrade(&context.session),
            last_used: started_at,
            started_at_ms: chrono::Utc::now().timestamp_millis(),
        };
        let pruned_entry = {
            let mut store = self.process_store.lock().await;
            let pruned_entry = Self::prune_processes_if_needed(&mut store);
            store.processes.insert(process_id, entry);
            pruned_entry
        };
        // prune_processes_if_needed runs while holding process_store; do async
        // network-approval cleanup only after dropping that lock.
        if let Some(pruned_entry) = pruned_entry {
            pruned_entry.notified.store(true, Ordering::Release);
            unregister_network_approval_for_entry(&pruned_entry).await;
            pruned_entry.process.terminate();
        }

        if let Some(spec) = &context.monitor {
            spec.start_timer(&process);
        } else if let Some(path) = output_file.clone() {
            spawn_stall_watchdog(
                StallWatchdogConfig {
                    process: Arc::clone(&process),
                    session_ref: Arc::clone(&context.session),
                    turn_ref: Arc::clone(&context.step_context.turn),
                    call_id: context.call_id.clone(),
                    hook_command: hook_command.clone(),
                    process_id,
                    tty,
                    output_file: path,
                    stats: disk_stats,
                    backgrounded: Arc::clone(&backgrounded),
                    notified: Arc::clone(&notified),
                    backgrounded_notify,
                    check_interval: Duration::ZERO,
                    stall_threshold: Duration::ZERO,
                }
                .with_default_timings(),
            );
        }

        spawn_exit_watcher(ExitWatcherParams {
            monitor_description: context
                .monitor
                .as_ref()
                .map(|spec| spec.description.clone()),
            process: Arc::clone(&process),
            session_ref: Arc::clone(&context.session),
            turn_ref: Arc::clone(&context.step_context.turn),
            call_id: context.call_id.clone(),
            command: command.to_vec(),
            hook_command,
            cwd,
            process_id,
            transcript,
            started_at,
            network_denial_monitor,
            backgrounded,
            notified,
            output_file,
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open_session_with_exec_env(
        &self,
        process_id: i32,
        tool_ctx: &ToolCtx,
        command: SandboxCommand,
        options: ExecOptions,
        attempt: &SandboxAttempt<'_>,
        network: Option<&NetworkProxy>,
        network_proxy_launch: Option<codex_network_proxy::RemoteNetworkProxyLaunchConfig>,
        environment_id: Option<&str>,
        exec_server_env_config: Option<ExecServerEnvConfig>,
        shell_snapshot: Option<codex_exec_server::ShellSnapshotRequest>,
        windows_sandbox_proxy_settings_mode: codex_sandboxing::WindowsSandboxProxySettingsMode,
        tty: bool,
        spawn_lifecycle: SpawnLifecycleHandle,
        environment: &codex_exec_server::Environment,
    ) -> Result<UnifiedExecProcess, ToolError> {
        let mut request = if environment.is_remote() || shell_snapshot.is_some() {
            attempt.env_for_exec_server(command, options)
        } else {
            attempt.env_for(command, options, network, environment_id)
        }
        .map_err(ToolError::Codex)?;
        let network_policy_decider = network_proxy_launch
            .as_ref()
            .filter(|launch| launch.policy_decision_timeout_ms.is_some())
            .and_then(|_| network.and_then(NetworkProxy::remote_policy_decider));
        if environment.is_remote() && network.is_some() && network_proxy_launch.is_none() {
            request.exec_server_enforce_managed_network = false;
        }
        request.exec_server_network_proxy = network_proxy_launch;
        request.exec_server_env_config = exec_server_env_config;
        request.exec_server_shell_snapshot = shell_snapshot;
        self.open_session_with_prepared_exec_env(
            process_id,
            &request,
            Some(tool_ctx),
            windows_sandbox_proxy_settings_mode,
            network_policy_decider,
            tty,
            spawn_lifecycle,
            environment,
        )
        .await
        .map_err(|err| match err {
            UnifiedExecError::SandboxDenied { output, .. } => {
                ToolError::Codex(CodexErr::Sandbox(SandboxErr::Denied {
                    output: Box::new(output),
                    network_policy_decision: None,
                }))
            }
            other => ToolError::Rejected(other.to_string()),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open_session_with_prepared_exec_env(
        &self,
        process_id: i32,
        request: &ExecRequest,
        tool_ctx: Option<&ToolCtx>,
        windows_sandbox_proxy_settings_mode: codex_sandboxing::WindowsSandboxProxySettingsMode,
        network_policy_decider: Option<Arc<dyn NetworkPolicyDecider>>,
        tty: bool,
        mut spawn_lifecycle: SpawnLifecycleHandle,
        environment: &codex_exec_server::Environment,
    ) -> Result<UnifiedExecProcess, UnifiedExecError> {
        let inherited_fds = spawn_lifecycle.inherited_fds();

        if environment.is_remote() || request.exec_server_shell_snapshot.is_some() {
            if !inherited_fds.is_empty() {
                return Err(UnifiedExecError::create_process(
                    "remote exec-server does not support inherited file descriptors".to_string(),
                ));
            }

            let backend = environment.get_exec_backend();
            let params = exec_server_params_for_request(
                process_id,
                request,
                tool_ctx,
                windows_sandbox_proxy_settings_mode,
                tty,
            );
            let started = match network_policy_decider {
                Some(decider) => {
                    backend
                        .start_with_network_policy_decider(params, decider)
                        .await
                }
                None => backend.start(params).await,
            }
            .map_err(|err| UnifiedExecError::create_process(err.to_string()))?;
            spawn_lifecycle.after_spawn();
            return UnifiedExecProcess::from_exec_server_started(started).await;
        }

        // TODO(anp): Keep PathUri through the local PTY/process launch boundary.
        let native_cwd = request
            .cwd
            .to_abs_path()
            .map_err(|_| UnifiedExecError::ForeignPath {
                path: request.cwd.clone(),
            })?;

        if request.command.is_empty() {
            return Err(UnifiedExecError::MissingCommandLine);
        }
        let network_proxy_restricting_sid = {
            #[cfg(target_os = "windows")]
            {
                if request.sandbox == codex_sandboxing::SandboxType::WindowsRestrictedToken {
                    request
                        .network
                        .as_ref()
                        .map(|network| {
                            network
                                .network_proxy_restricting_sid(
                                    request.network_environment_id.as_deref(),
                                )
                                .ok_or_else(|| {
                                    UnifiedExecError::create_process(
                                        "managed Windows proxy route is missing its restricting SID"
                                            .to_string(),
                                    )
                                })
                        })
                        .transpose()?
                } else {
                    None
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                None::<String>
            }
        };
        let windows_sandbox =
            if request.sandbox == codex_sandboxing::SandboxType::WindowsRestrictedToken {
                Some(codex_sandboxing::WindowsSandboxSpawnRequest {
                    permission_profile: &request.permission_profile,
                    workspace_roots: &request.windows_sandbox_workspace_roots,
                    windows_sandbox_level: request.windows_sandbox_level,
                    proxy_enforced: request.network.is_some(),
                    network_proxy_restricting_sid: network_proxy_restricting_sid.as_deref(),
                    proxy_settings_mode: windows_sandbox_proxy_settings_mode,
                    filesystem_overrides: request.windows_sandbox_filesystem_overrides.as_ref(),
                    use_private_desktop: request.windows_sandbox_private_desktop,
                })
            } else {
                None
            };
        let mxc_sandbox_policy_cwd = if request.sandbox == codex_sandboxing::SandboxType::Mxc {
            Some(
                request
                    .windows_sandbox_policy_cwd
                    .to_abs_path()
                    .map_err(|err| {
                        UnifiedExecError::create_process(format!(
                            "invalid sandbox policy cwd: {err}"
                        ))
                    })?,
            )
        } else {
            None
        };
        let mxc_network_proxy_url = if request.sandbox == codex_sandboxing::SandboxType::Mxc {
            let loopback_ports = request
                .exec_server_managed_network
                .as_ref()
                .map(|ctx| ctx.loopback_ports.as_slice())
                .unwrap_or(&[]);
            if let Some(network) = request.network.as_ref() {
                Some(
                    codex_mxc_sandbox::resolve_network_proxy_url(&request.env, loopback_ports)
                        .unwrap_or_else(|| format!("http://{}", network.http_addr())),
                )
            } else if request.exec_server_enforce_managed_network
                || request.exec_server_managed_network.is_some()
            {
                codex_mxc_sandbox::resolve_network_proxy_url(&request.env, loopback_ports)
            } else {
                None
            }
        } else {
            None
        };
        let mxc_sandbox = mxc_sandbox_policy_cwd.as_ref().map(|sandbox_policy_cwd| {
            codex_sandboxing::MxcSandboxSpawnRequest {
                permission_profile: &request.permission_profile,
                sandbox_policy_cwd: sandbox_policy_cwd.as_path(),
                workspace_roots: &request.windows_sandbox_workspace_roots,
                network_proxy_url: mxc_network_proxy_url.as_deref(),
                wrapper_exe: None,
            }
        });
        let spawn_result = codex_sandboxing::spawn_process(codex_sandboxing::SpawnRequest {
            command: &request.command,
            cwd: native_cwd.as_path(),
            env: &request.env,
            arg0: &request.arg0,
            sandbox: request.sandbox,
            windows_sandbox,
            mxc_sandbox,
            tty,
            stdin_open: tty,
            inherited_fds: &inherited_fds,
        })
        .await;
        spawn_lifecycle.after_spawn();
        let spawned =
            spawn_result.map_err(|err| UnifiedExecError::create_process(err.to_string()))?;
        UnifiedExecProcess::from_spawned(spawned, request.sandbox, spawn_lifecycle).await
    }

    pub(super) async fn open_session_with_sandbox(
        &self,
        request: &ExecCommandRequest,
        cwd: PathUri,
        context: &UnifiedExecContext,
    ) -> Result<(UnifiedExecAttempt, Option<DeferredNetworkApproval>), UnifiedExecError> {
        let turn = &context.step_context.turn;
        let shell_environment_policy = request.turn_environment.shell_environment_policy();
        let local_policy_env = create_env(shell_environment_policy, /*thread_id*/ None);
        let mut env = local_policy_env.clone();
        if cfg!(windows)
            && !request.turn_environment.environment.is_remote()
            && request.turn_environment.config().windows_sandbox_level
                == codex_protocol::config_types::WindowsSandboxLevel::Disabled
            && crate::file_deletion::is_strict_read_only_profile(
                request.turn_environment.permission_profile(),
            )
        {
            // `git status` should not opportunistically refresh the index on disk.
            env.insert("GIT_OPTIONAL_LOCKS".into(), "0".into());
        }
        env.insert(
            CODEX_THREAD_ID_ENV_VAR.to_string(),
            context.session.thread_id.to_string(),
        );
        inject_session_env(&mut env, context.session.session_id());
        inject_apply_patch_env(&mut env, &turn.config.features);
        let active_permission_profile = request.turn_environment.active_permission_profile();
        inject_permission_profile_env(&mut env, active_permission_profile.as_ref());
        let env = apply_unified_exec_env(env);
        let explicit_env_overrides = shell_environment_policy.r#set.clone();
        let exec_server_env_config = ExecServerEnvConfig {
            policy: exec_env_policy_from_shell_policy(shell_environment_policy),
            local_policy_env,
        };
        let shell_snapshot = shell_snapshot_request(request, &cwd, context);
        let mut orchestrator = ToolOrchestrator::new();
        let mut runtime = UnifiedExecRuntime::new(self, request.shell_mode.clone());
        let session_shell = context.session.user_shell();
        let configured_shell = request
            .turn_environment
            .shell
            .as_ref()
            .unwrap_or(session_shell.as_ref());
        // Legacy executors omit the platform. Unknown reported platforms use the
        // more conservative Windows rules rather than silently weakening checks.
        let command_platform = match request.turn_environment.executor_platform_os.as_deref() {
            Some("linux" | "macos") => DangerousCommandPlatform::Posix,
            Some("windows") | Some(_) => DangerousCommandPlatform::Windows,
            None => DangerousCommandPlatform::host(),
        };
        let exec_approval_requirement = context
            .session
            .services
            .exec_policy
            .create_exec_approval_requirement_for_shell(
                ExecApprovalRequest {
                    command: &request.command,
                    approval_policy: context.step_context.settings.approval_policy(),
                    permission_profile: request.turn_environment.permission_profile().clone(),
                    environment_policy: request.turn_environment.config().exec_policy.as_ref(),
                    windows_sandbox_level: request.turn_environment.config().windows_sandbox_level,
                    sandbox_permissions: if request.additional_permissions_preapproved {
                        crate::sandboxing::SandboxPermissions::UseDefault
                    } else {
                        request.sandbox_permissions
                    },
                    prefix_rule: request.prefix_rule.clone(),
                    allow_prefix_rules: context.step_context.turn.allow_prefix_rules(),
                },
                configured_shell,
                &request.shell_mode,
                command_platform,
                crate::file_deletion::DeletionApprovalMode::from_bypass(
                    context.step_context.turn.config.bypass_deletion_approval,
                ),
            )
            .await;
        let req = UnifiedExecToolRequest {
            command: request.command.clone(),
            shell_type: request.shell_type,
            hook_command: request.hook_command.clone(),
            process_id: request.process_id,
            cwd,
            sandbox_cwd: request.sandbox_cwd.clone(),
            turn_environment: request.turn_environment.clone(),
            env,
            exec_server_env_config: Some(exec_server_env_config),
            shell_snapshot,
            explicit_env_overrides,
            network: request.network.clone(),
            tty: request.tty,
            sandbox_permissions: request.sandbox_permissions,
            additional_permissions: request.additional_permissions.clone(),
            #[cfg(unix)]
            additional_permissions_preapproved: request.additional_permissions_preapproved,
            justification: request.justification.clone(),
            exec_approval_requirement,
        };
        let tool_ctx = ToolCtx {
            session: context.session.clone(),
            step_context: Arc::clone(&context.step_context),
            cancellation_token: context.cancellation_token.clone(),
            call_id: context.call_id.clone(),
            tool_name: ToolName::plain("exec_command"),
        };
        orchestrator
            .run(&mut runtime, &req, &tool_ctx)
            .await
            .map(|result| (result.output, result.deferred_network_approval))
            .map_err(|err| match err {
                ToolError::Codex(err) => match err.details() {
                    CodexErrorDetails::Sandbox(SandboxErr::Denied { output, .. }) => {
                        let output = output.as_ref().clone();
                        let message = if output.aggregated_output.text.is_empty() {
                            let exit_code = output.exit_code;
                            format!("Process exited with code {exit_code}")
                        } else {
                            output.aggregated_output.text.clone()
                        };
                        UnifiedExecError::sandbox_denied(message, output)
                    }
                    _ => UnifiedExecError::create_process(format!("{err:?}")),
                },
                other => UnifiedExecError::create_process(format!("{other:?}")),
            })
    }

    pub(super) async fn collect_output_until_deadline<const MAX_BYTES: usize>(
        output: &OutputHandles<MAX_BYTES>,
        pause_state: Option<watch::Receiver<bool>>,
        deadline: Instant,
    ) -> HeadTailBuffer<MAX_BYTES> {
        Self::collect_output_until_deadline_or_background(
            output,
            pause_state,
            deadline,
            /*background_signal*/ None,
        )
        .await
    }

    async fn collect_output_until_deadline_or_background<const MAX_BYTES: usize>(
        output: &OutputHandles<MAX_BYTES>,
        mut pause_state: Option<watch::Receiver<bool>>,
        mut deadline: Instant,
        background_signal: Option<(&AtomicBool, &Notify)>,
    ) -> HeadTailBuffer<MAX_BYTES> {
        const POST_EXIT_CLOSE_WAIT_CAP: Duration = Duration::from_millis(50);

        let OutputHandles {
            output_buffer,
            output_notify,
            output_closed,
            output_closed_notify,
            cancellation_token,
        } = output;
        let mut collected = HeadTailBuffer::default();
        let mut exit_signal_received = cancellation_token.is_cancelled();
        let mut post_exit_deadline: Option<Instant> = None;
        loop {
            Self::extend_deadlines_while_paused(
                &mut pause_state,
                &mut deadline,
                &mut post_exit_deadline,
            )
            .await;
            let drained_output: HeadTailBuffer<MAX_BYTES>;
            let has_drained_output: bool;
            let mut wait_for_output = None;
            {
                let mut guard = output_buffer.lock().await;
                drained_output = std::mem::take(&mut *guard);
                has_drained_output =
                    drained_output.retained_bytes() > 0 || drained_output.omitted_bytes() > 0;
                if !has_drained_output {
                    wait_for_output = Some(output_notify.notified());
                }
            }

            if !has_drained_output {
                exit_signal_received |= cancellation_token.is_cancelled();
                if exit_signal_received && output_closed.load(std::sync::atomic::Ordering::Acquire)
                {
                    break;
                }
                if !exit_signal_received
                    && background_signal.is_some_and(|(flag, _)| flag.load(Ordering::Acquire))
                {
                    break;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining == Duration::ZERO {
                    break;
                }

                if exit_signal_received {
                    let now = Instant::now();
                    let close_wait_deadline = *post_exit_deadline
                        .get_or_insert_with(|| now + remaining.min(POST_EXIT_CLOSE_WAIT_CAP));
                    let close_wait_remaining = close_wait_deadline.saturating_duration_since(now);
                    if close_wait_remaining == Duration::ZERO {
                        break;
                    }
                    let notified = wait_for_output.unwrap_or_else(|| output_notify.notified());
                    let closed = output_closed_notify.notified();
                    tokio::pin!(notified);
                    tokio::pin!(closed);
                    tokio::select! {
                        _ = &mut notified => {}
                        _ = &mut closed => {}
                        _ = tokio::time::sleep(close_wait_remaining) => break,
                        _ = Self::wait_for_pause_change(pause_state.as_ref()) => {}
                    }
                    continue;
                }

                let notified = wait_for_output.unwrap_or_else(|| output_notify.notified());
                tokio::pin!(notified);
                let exit_notified = cancellation_token.cancelled();
                tokio::pin!(exit_notified);
                let wait_background = async {
                    match background_signal {
                        Some((flag, notify)) => {
                            let bg = notify.notified();
                            tokio::pin!(bg);
                            bg.as_mut().enable();
                            if flag.load(Ordering::Acquire) {
                                return;
                            }
                            bg.await;
                        }
                        None => std::future::pending::<()>().await,
                    }
                };
                tokio::select! {
                    _ = &mut notified => {}
                    _ = &mut exit_notified => exit_signal_received = true,
                    _ = wait_background => {
                        let final_drained = {
                            let mut guard = output_buffer.lock().await;
                            std::mem::take(&mut *guard)
                        };
                        if final_drained.retained_bytes() > 0 || final_drained.omitted_bytes() > 0 {
                            collected.push_buffer(final_drained);
                        }
                        break;
                    }
                    _ = tokio::time::sleep(remaining) => break,
                    _ = Self::wait_for_pause_change(pause_state.as_ref()) => {}
                }
                continue;
            }

            collected.push_buffer(drained_output);

            exit_signal_received |= cancellation_token.is_cancelled();
            if (!exit_signal_received
                && background_signal.is_some_and(|(flag, _)| flag.load(Ordering::Acquire)))
                || Instant::now() >= deadline
            {
                break;
            }
        }

        collected
    }

    async fn extend_deadlines_while_paused(
        pause_state: &mut Option<watch::Receiver<bool>>,
        deadline: &mut Instant,
        post_exit_deadline: &mut Option<Instant>,
    ) {
        let Some(receiver) = pause_state.as_mut() else {
            return;
        };
        if !*receiver.borrow() {
            return;
        }

        let paused_at = Instant::now();
        while *receiver.borrow() {
            if receiver.changed().await.is_err() {
                break;
            }
        }

        let paused_for = paused_at.elapsed();
        *deadline += paused_for;
        if let Some(post_exit_deadline) = post_exit_deadline.as_mut() {
            *post_exit_deadline += paused_for;
        }
    }

    async fn wait_for_pause_change(pause_state: Option<&watch::Receiver<bool>>) {
        match pause_state {
            Some(pause_state) => {
                let mut receiver = pause_state.clone();
                let _ = receiver.changed().await;
            }
            None => std::future::pending::<()>().await,
        }
    }

    fn prune_processes_if_needed(store: &mut ProcessStore) -> Option<ProcessEntry> {
        if store.processes.len() < MAX_UNIFIED_EXEC_PROCESSES {
            return None;
        }

        let mut meta: Vec<(i32, Instant, bool)> = store
            .processes
            .iter()
            .map(|(id, entry)| (*id, entry.last_used, entry.process.has_exited()))
            .collect();
        let mut found_locked_exited_process = false;

        while let Some(process_id) = Self::process_id_to_prune_from_meta(&meta) {
            let candidate_process = store
                .processes
                .get(&process_id)
                .map(|entry| Arc::clone(&entry.process));
            let candidate_has_exited = candidate_process
                .as_ref()
                .is_some_and(|process| process.has_exited());
            if found_locked_exited_process && !candidate_has_exited {
                // The store may temporarily exceed its soft cap while an exited
                // process is publishing its terminal event. Do not evict a live
                // process just because that exited process is briefly locked.
                return None;
            }

            // Do not prune processes while write_stdin or terminal event
            // publication holds their interaction lock.
            if let Some(interaction_lock) = candidate_process
                .as_ref()
                .map(|process| process.interaction_lock())
                && let Ok(_interaction_guard) = interaction_lock.try_lock_owned()
            {
                return store.remove(process_id);
            }
            found_locked_exited_process |= candidate_has_exited
                || candidate_process.is_some_and(|process| process.has_exited());
            meta.retain(|(id, _, _)| *id != process_id);
        }

        None
    }

    // Centralized pruning policy so we can easily swap strategies later.
    fn process_id_to_prune_from_meta(meta: &[(i32, Instant, bool)]) -> Option<i32> {
        if meta.is_empty() {
            return None;
        }

        let mut by_recency = meta.to_vec();
        by_recency.sort_by_key(|(_, last_used, _)| Reverse(*last_used));
        let protected: HashSet<i32> = by_recency
            .iter()
            .take(8)
            .map(|(process_id, _, _)| *process_id)
            .collect();

        let mut lru = meta.to_vec();
        lru.sort_by_key(|(_, last_used, _)| *last_used);

        if let Some((process_id, _, _)) = lru
            .iter()
            .find(|(process_id, _, exited)| !protected.contains(process_id) && *exited)
        {
            return Some(*process_id);
        }

        lru.into_iter()
            .find(|(process_id, _, _)| !protected.contains(process_id))
            .map(|(process_id, _, _)| process_id)
    }

    pub(crate) async fn terminate_all_processes(&self) {
        self.terminate_matching_processes(|_| true).await;
    }

    pub(crate) async fn terminate_foreground_processes(&self) {
        self.terminate_matching_processes(|entry| !entry.backgrounded.load(Ordering::Acquire))
            .await;
    }

    async fn terminate_matching_processes(&self, matches: impl Fn(&ProcessEntry) -> bool) {
        let entries: Vec<ProcessEntry> = {
            let mut processes = self.process_store.lock().await;
            let ids = processes
                .processes
                .iter()
                .filter_map(|(&id, entry)| matches(entry).then_some(id))
                .collect::<Vec<_>>();
            let mut entries = Vec::with_capacity(ids.len());
            for id in ids {
                if let Some(entry) = processes.remove(id) {
                    entry.notified.store(true, Ordering::Release);
                    entries.push(entry);
                }
            }
            entries
        };

        futures::future::join_all(entries.into_iter().map(|entry| async move {
            unregister_network_approval_for_entry(&entry).await;
            if !entry.process.has_exited()
                && let Err(error) = entry.process.terminate_confirmed().await
            {
                tracing::warn!(%error, "failed to confirm terminal termination");
                entry.process.terminate();
            }
        }))
        .await;
    }

    pub(crate) async fn read_process_tail(
        &self,
        process_id: i32,
        max_bytes: usize,
    ) -> Option<crate::codex_thread::BackgroundTerminalOutputTail> {
        let info = self.process_store.lock().await.terminal_info(process_id)?;

        let (output, total_bytes, truncated) = if let Some(path) = info.output_file.as_ref() {
            crate::mcp_background_tasks::read_file_tail(path, max_bytes)
                .await
                .unwrap_or_default()
        } else {
            (String::new(), 0, false)
        };

        Some(crate::codex_thread::BackgroundTerminalOutputTail {
            terminal: info,
            output,
            total_bytes,
            truncated,
        })
    }

    pub(crate) async fn terminate_process(&self, process_id: i32) -> bool {
        let (process, already_exited) = {
            let store = self.process_store.lock().await;
            let Some(entry) = store.processes.get(&process_id) else {
                return false;
            };
            entry.notified.store(true, Ordering::Release);
            (Arc::clone(&entry.process), entry.process.has_exited())
        };

        if !already_exited && process.terminate_confirmed().await.is_err() {
            return false;
        }

        let entry = {
            let mut store = self.process_store.lock().await;
            let Some(entry) = store.processes.get(&process_id) else {
                return true;
            };
            if !Arc::ptr_eq(&entry.process, &process) {
                return true;
            }
            if entry.initial_exec_command_active.load(Ordering::Acquire) {
                return true;
            }
            let Some(entry) = store.remove(process_id) else {
                return false;
            };
            entry
        };

        unregister_network_approval_for_entry(&entry).await;
        true
    }
}

struct StoreProcessParams<'a> {
    process: Arc<UnifiedExecProcess>,
    context: &'a UnifiedExecContext,
    command: &'a [String],
    hook_command: String,
    cwd: PathUri,
    environment_id: String,
    permissions: super::TerminalPermissions,
    started_at: Instant,
    process_id: i32,
    tty: bool,
    network_approval: Option<DeferredNetworkApproval>,
    network_denial_monitor: Option<tokio::task::JoinHandle<()>>,
    transcript: Arc<tokio::sync::Mutex<HeadTailBuffer>>,
    can_background: bool,
    initial_exec_command_active: Arc<AtomicBool>,
    user_background_requested: Arc<AtomicBool>,
    user_background_notify: Arc<Notify>,
    backgrounded: Arc<AtomicBool>,
    notified: Arc<AtomicBool>,
    backgrounded_notify: Arc<Notify>,
    output_file: Option<PathBuf>,
    disk_stats: Arc<DiskOutputStats>,
}

enum ProcessStatus {
    Alive {
        exit_code: Option<i32>,
        call_id: String,
        process_id: i32,
        output_file: Option<PathBuf>,
    },
    Exited {
        exit_code: Option<i32>,
        entry: Box<ProcessEntry>,
    },
    Unknown,
}
