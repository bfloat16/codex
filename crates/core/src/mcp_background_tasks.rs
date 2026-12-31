//! Session-scoped tracker for active and backgrounded MCP tool calls.
//!
//! Mirrors `UnifiedExecProcessManager` and `AgentControl` so long-running MCP
//! tool calls can be moved to the background (`Ctrl+B`), inspected from the
//! unified background-tasks TUI, and stopped individually without aborting the
//! whole turn.

use std::collections::HashMap;
use std::io::SeekFrom;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use codex_protocol::protocol::Event;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::McpTaskSnapshot;
use codex_protocol::protocol::McpTaskStatus;
use tokio::fs::File;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncSeekExt;
use tokio::sync::Mutex;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

mod monitor;

const MAX_TERMINAL_MCP_TASKS: usize = 32;
const MAX_ARGUMENTS_PREVIEW_CHARS: usize = 200;
const MAX_RESULT_PREVIEW_CHARS: usize = 4_000;

/// Full detail snapshot returned when inspecting an MCP task in the TUI or RPC.
#[derive(Debug, Clone, PartialEq)]
pub struct McpTaskDetail {
    pub task: McpTaskSnapshot,
    pub output: String,
    pub total_bytes: u64,
    pub truncated: bool,
}

/// Handle returned to `handle_approved_mcp_tool_call` for coordinating
/// cancellation, shutdown, and level-triggered `Ctrl+B` background promotion.
#[derive(Clone, Default)]
pub(crate) struct RegisteredMcpTask {
    pub(crate) abort_token: CancellationToken,
    pub(crate) background_token: CancellationToken,
    pub(crate) shutdown_token: CancellationToken,
}

struct McpTaskEntry {
    snapshot: McpTaskSnapshot,
    registration: RegisteredMcpTask,
    updates: Option<broadcast::Sender<monitor::Update>>,
    output_file: Option<PathBuf>,
}

/// Session-scoped registry of in-flight and recently completed MCP tool calls.
#[derive(Clone, Default)]
pub(crate) struct McpBackgroundTaskManager {
    tasks: Arc<Mutex<HashMap<String, McpTaskEntry>>>,
}

impl McpTaskEntry {
    fn new(
        task_id: String,
        server: String,
        tool: String,
        arguments_preview: Option<String>,
    ) -> Self {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let snapshot = McpTaskSnapshot {
            task_id,
            server,
            tool,
            arguments_preview: arguments_preview
                .map(|raw| truncate_chars(&raw, MAX_ARGUMENTS_PREVIEW_CHARS)),
            status: McpTaskStatus::Running,
            is_backgrounded: false,
            started_at_ms: now_ms,
            ended_at_ms: None,
            progress: None,
            total: None,
            progress_message: None,
            result_preview: None,
            error: None,
            output_file: None,
        };
        Self {
            snapshot,
            registration: RegisteredMcpTask::default(),
            updates: None,
            output_file: None,
        }
    }

    fn finish(&mut self, status: McpTaskStatus) {
        self.snapshot.status = status;
        self.snapshot.ended_at_ms = Some(chrono::Utc::now().timestamp_millis());
        if let Some(updates) = self.updates.take() {
            let _ = updates.send(monitor::Update::Finished(status));
        }
    }
}

impl McpBackgroundTaskManager {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Observe progress at the owning MCP runtime. A child may have only a lifecycle
    /// observer, with no frontend draining `CodexThread::next_event`.
    pub(crate) fn event_sender(
        &self,
        frontend: async_channel::Sender<Event>,
    ) -> async_channel::Sender<Event> {
        let (tx, rx) = async_channel::bounded::<Event>(/*cap*/ 128);
        let tasks = self.clone();
        tokio::spawn(async move {
            while let Ok(event) = rx.recv().await {
                if let EventMsg::McpToolCallProgress(progress) = &event.msg {
                    tasks
                        .record_progress(
                            &progress.call_id,
                            progress.message.clone(),
                            progress.progress,
                            progress.total,
                        )
                        .await;
                }
                if frontend.send(event).await.is_err() {
                    break;
                }
            }
        });
        tx
    }

    pub(crate) async fn running_background_count(&self) -> usize {
        self.tasks
            .lock()
            .await
            .values()
            .filter(|entry| {
                entry.snapshot.is_backgrounded && entry.snapshot.status == McpTaskStatus::Running
            })
            .count()
    }

    pub(crate) async fn register_running(
        &self,
        task_id: String,
        server: String,
        tool: String,
        arguments_preview: Option<String>,
    ) -> RegisteredMcpTask {
        let entry = McpTaskEntry::new(task_id.clone(), server, tool, arguments_preview);
        let registration = entry.registration.clone();
        self.tasks.lock().await.insert(task_id, entry);
        registration
    }

    /// Promotes all running foreground MCP tool calls to background execution.
    pub(crate) async fn background_foreground_tasks(&self) -> Vec<McpTaskSnapshot> {
        let mut tasks = self.tasks.lock().await;
        let mut promoted = Vec::new();
        for entry in tasks.values_mut() {
            if entry.snapshot.status == McpTaskStatus::Running && !entry.snapshot.is_backgrounded {
                entry.snapshot.is_backgrounded = true;
                entry.registration.background_token.cancel();
                promoted.push(entry.snapshot.clone());
            }
        }
        promoted
    }

    pub(crate) async fn record_progress(
        &self,
        task_id: &str,
        message: String,
        progress: Option<f64>,
        total: Option<f64>,
    ) -> Option<McpTaskSnapshot> {
        let mut tasks = self.tasks.lock().await;
        let entry = tasks.get_mut(task_id)?;
        if entry.snapshot.status != McpTaskStatus::Running {
            return None;
        }
        entry.snapshot.progress = progress;
        entry.snapshot.total = total;
        entry.snapshot.progress_message =
            Some(truncate_chars(&message, MAX_ARGUMENTS_PREVIEW_CHARS));
        if let Some(updates) = &entry.updates {
            let _ = updates.send(monitor::Update::Progress {
                message: truncate_chars(&message, MAX_RESULT_PREVIEW_CHARS),
                progress,
                total,
            });
        }
        Some(entry.snapshot.clone())
    }

    /// Transitions a running task to a terminal status. Returns `Some(snapshot)`
    /// only on the first terminal transition so callers never emit duplicate
    /// completion notifications.
    pub(crate) async fn complete_task(
        &self,
        task_id: &str,
        status: McpTaskStatus,
        result_preview: Option<String>,
        error: Option<String>,
        output_file: Option<PathBuf>,
    ) -> Option<McpTaskSnapshot> {
        let mut tasks = self.tasks.lock().await;
        let snapshot = {
            let entry = tasks.get_mut(task_id)?;
            if entry.snapshot.status != McpTaskStatus::Running {
                return None;
            }
            entry.finish(status);
            entry.snapshot.result_preview =
                result_preview.map(|raw| truncate_chars(&raw, MAX_RESULT_PREVIEW_CHARS));
            entry.snapshot.error = error;
            entry.snapshot.output_file = output_file
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned());
            entry.output_file = output_file;
            entry.snapshot.clone()
        };
        prune_terminal_tasks(&mut tasks);
        Some(snapshot)
    }

    /// Atomically finishes a foreground MCP call under a single lock:
    /// - If it was never backgrounded, removes it so routine foreground calls
    ///   do not clutter `/tasks` and returns `None`.
    /// - If a concurrent `Ctrl+B` promoted it right before completion/stop,
    ///   transitions it to `status` and returns `Some(snapshot)` so the caller
    ///   emits a matching `McpTaskUpdated` instead of leaving a zombie `Running` row.
    pub(crate) async fn finish_foreground_call(
        &self,
        task_id: &str,
        status: McpTaskStatus,
        result_preview: Option<String>,
        error: Option<String>,
    ) -> Option<McpTaskSnapshot> {
        let mut tasks = self.tasks.lock().await;
        let is_backgrounded = tasks
            .get(task_id)
            .is_some_and(|entry| entry.snapshot.is_backgrounded);
        if !is_backgrounded {
            if let Some(mut entry) = tasks.remove(task_id) {
                entry.finish(status);
            }
            return None;
        }
        let snapshot = {
            let entry = tasks.get_mut(task_id)?;
            if entry.snapshot.status != McpTaskStatus::Running {
                return None;
            }
            entry.finish(status);
            entry.snapshot.result_preview =
                result_preview.map(|raw| truncate_chars(&raw, MAX_RESULT_PREVIEW_CHARS));
            entry.snapshot.error = error;
            entry.snapshot.clone()
        };
        prune_terminal_tasks(&mut tasks);
        Some(snapshot)
    }

    /// Cancels a running MCP task (foreground or background) by `task_id`.
    pub(crate) async fn stop_task(&self, task_id: &str) -> Option<McpTaskSnapshot> {
        let mut tasks = self.tasks.lock().await;
        let entry = tasks.get_mut(task_id)?;
        if entry.snapshot.status != McpTaskStatus::Running {
            return None;
        }
        entry.finish(McpTaskStatus::Killed);
        entry.registration.abort_token.cancel();
        let snapshot = entry.snapshot.clone();
        prune_terminal_tasks(&mut tasks);
        Some(snapshot)
    }

    /// Cancels all running MCP tasks on session shutdown without triggering
    /// background wake-ups or orphan disk writes.
    pub(crate) async fn stop_all_tasks(&self) {
        let mut tasks = self.tasks.lock().await;
        for entry in tasks.values_mut() {
            // Interrupts also stop all tasks. Later turns need fresh shutdown tokens.
            entry.registration.shutdown_token.cancel();
            if entry.snapshot.status == McpTaskStatus::Running {
                entry.finish(McpTaskStatus::Killed);
                entry.registration.abort_token.cancel();
            }
        }
    }

    /// Lists backgrounded and currently-running MCP tasks (running first, newest first).
    pub(crate) async fn list_tasks(&self) -> Vec<McpTaskSnapshot> {
        let tasks = self.tasks.lock().await;
        let mut snapshots: Vec<McpTaskSnapshot> = tasks
            .values()
            .filter(|entry| {
                entry.snapshot.is_backgrounded || entry.snapshot.status == McpTaskStatus::Running
            })
            .map(|entry| entry.snapshot.clone())
            .collect();
        snapshots.sort_by(|a, b| {
            let a_running = a.status == McpTaskStatus::Running;
            let b_running = b.status == McpTaskStatus::Running;
            b_running
                .cmp(&a_running)
                .then_with(|| b.started_at_ms.cmp(&a.started_at_ms))
        });
        snapshots
    }

    /// Reads task snapshot and output tail (from disk if written, else inline preview).
    pub(crate) async fn read_task(&self, task_id: &str, max_bytes: usize) -> Option<McpTaskDetail> {
        let (snapshot, output_file) = {
            let tasks = self.tasks.lock().await;
            let entry = tasks.get(task_id)?;
            (entry.snapshot.clone(), entry.output_file.clone())
        };

        if let Some(path) = output_file
            && let Ok((output, total_bytes, truncated)) = read_file_tail(&path, max_bytes).await
        {
            return Some(McpTaskDetail {
                task: snapshot,
                output,
                total_bytes,
                truncated,
            });
        }

        let inline = snapshot
            .result_preview
            .clone()
            .or_else(|| snapshot.error.clone())
            .or_else(|| snapshot.progress_message.clone())
            .unwrap_or_default();
        let total_bytes = inline.len() as u64;
        Some(McpTaskDetail {
            task: snapshot,
            output: inline,
            total_bytes,
            truncated: false,
        })
    }
}

/// Computes the on-disk output path for a backgrounded MCP task result.
pub(crate) fn mcp_task_output_path(codex_home: &Path, session_id: &str, task_id: &str) -> PathBuf {
    let safe_session = crate::unified_exec::disk_output::sanitize_path_component(session_id, 64);
    let safe_task = crate::unified_exec::disk_output::sanitize_path_component(task_id, 48);
    codex_home
        .join("tmp")
        .join("tasks")
        .join(safe_session)
        .join(format!("mcp-{safe_task}.output"))
}

/// Writes full text output for a backgrounded MCP task to disk (best-effort).
pub(crate) async fn write_mcp_task_output(
    codex_home: &Path,
    session_id: &str,
    task_id: &str,
    content: &str,
) -> Option<PathBuf> {
    let path = mcp_task_output_path(codex_home, session_id, task_id);
    if let Some(parent) = path.parent()
        && let Err(err) = tokio::fs::create_dir_all(parent).await
    {
        tracing::warn!(%err, path = %parent.display(), "failed to create MCP task output dir");
        return None;
    }
    if let Err(err) = tokio::fs::write(&path, content.as_bytes()).await {
        tracing::warn!(%err, path = %path.display(), "failed to write MCP task output file");
        return None;
    }
    Some(path)
}

/// Reads at most `max_bytes` from the tail of `path`, preserving UTF-8 and line boundaries.
pub(crate) async fn read_file_tail(
    path: &Path,
    max_bytes: usize,
) -> std::io::Result<(String, u64, bool)> {
    let mut file = File::open(path).await?;
    let total_bytes = file.metadata().await?.len();
    if max_bytes == 0 {
        return Ok((String::new(), total_bytes, total_bytes > 0));
    }
    let max_u64 = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    let start = total_bytes.saturating_sub(max_u64);
    let truncated = start > 0;
    if truncated {
        file.seek(SeekFrom::Start(start)).await?;
    }
    let mut buf = Vec::with_capacity(usize::try_from(total_bytes.min(max_u64)).unwrap_or(0));
    file.take(max_u64).read_to_end(&mut buf).await?;

    let slice = if truncated {
        // Drop partial leading line when newlines exist, otherwise skip leading UTF-8
        // continuation bytes so single-line truncated UTF-8 does not emit leading U+FFFD.
        if let Some(nl_pos) = buf.iter().position(|&b| b == b'\n') {
            &buf[nl_pos + 1..]
        } else {
            let mut offset = 0;
            while offset < buf.len() && (buf[offset] & 0xC0) == 0x80 {
                offset += 1;
            }
            &buf[offset..]
        }
    } else {
        buf.as_slice()
    };

    Ok((
        String::from_utf8_lossy(slice).into_owned(),
        total_bytes,
        truncated,
    ))
}

fn prune_terminal_tasks(tasks: &mut HashMap<String, McpTaskEntry>) {
    let mut terminal: Vec<(String, i64)> = tasks
        .iter()
        .filter(|(_, entry)| entry.snapshot.status != McpTaskStatus::Running)
        .map(|(id, entry)| {
            (
                id.clone(),
                entry
                    .snapshot
                    .ended_at_ms
                    .unwrap_or(entry.snapshot.started_at_ms),
            )
        })
        .collect();
    if terminal.len() <= MAX_TERMINAL_MCP_TASKS {
        return;
    }
    terminal.sort_by_key(|(_, ts)| *ts);
    let excess = terminal.len() - MAX_TERMINAL_MCP_TASKS;
    for (id, _) in terminal.into_iter().take(excess) {
        tasks.remove(&id);
    }
}

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in raw.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}
