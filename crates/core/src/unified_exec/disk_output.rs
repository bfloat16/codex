//! Disk-backed output persistence and interactive-prompt detection for unified exec.
//!
//! Every unified exec process streams output losslessly to a user-private,
//! session-scoped output file under `<codex_home>/tmp/tasks/<session>/` so
//! backgrounded commands retain full logs on disk without bloating model context.

use codex_exec_server::ExecOutputStream;
use std::io::SeekFrom;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use regex_lite::Regex;
use tokio::fs::File;
use tokio::fs::OpenOptions;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncSeekExt;
use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tracing::warn;

use super::process::UnifiedExecProcess;

/// Maximum on-disk output size for a single task (5 GiB).
pub(crate) const MAX_TASK_OUTPUT_BYTES: u64 = 5 * 1024 * 1024 * 1024;

/// Polling interval for the background interactive-prompt stall watchdog.
pub(crate) const STALL_CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// Silence threshold before inspecting the output tail for an interactive prompt.
pub(crate) const STALL_THRESHOLD: Duration = Duration::from_secs(45);

/// Maximum tail bytes read when inspecting a stalled background command.
pub(crate) const STALL_TAIL_BYTES: usize = 1024;

/// Outcome of appending a chunk to a task's disk output file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiskWriteOutcome {
    Written,
    SizeCapExceeded,
}

/// Monotonic output growth metrics shared with the stall watchdog.
#[derive(Debug)]
pub(crate) struct DiskOutputStats {
    started_at: Instant,
    bytes_written: AtomicU64,
    last_growth_elapsed_ms: AtomicU64,
}

impl DiskOutputStats {
    pub(crate) fn new() -> Self {
        Self {
            started_at: Instant::now(),
            bytes_written: AtomicU64::new(0),
            last_growth_elapsed_ms: AtomicU64::new(0),
        }
    }

    pub(crate) fn bytes_written(&self) -> u64 {
        self.bytes_written.load(Ordering::Acquire)
    }

    pub(crate) fn elapsed_since_last_growth(&self) -> Duration {
        let now_ms = self.elapsed_ms();
        let last_ms = self.last_growth_elapsed_ms.load(Ordering::Acquire);
        Duration::from_millis(now_ms.saturating_sub(last_ms))
    }

    pub(crate) fn reset_quiet_timer(&self) {
        self.last_growth_elapsed_ms
            .store(self.elapsed_ms(), Ordering::Release);
    }

    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn record_write(&self, len: u64) {
        if len == 0 {
            return;
        }
        self.bytes_written.fetch_add(len, Ordering::AcqRel);
        self.reset_quiet_timer();
    }
}

/// Returns a user-private, unique output path under `<codex_home>/tmp/tasks/<session>/`.
///
/// Including `call_id` prevents process-ID reuse from clobbering an earlier
/// background command's log file within the same session.
pub(crate) fn task_output_path(
    codex_home: &Path,
    session_id: &str,
    process_id: i32,
    call_id: &str,
) -> PathBuf {
    let safe_session = sanitize_path_component(session_id, /*max_len*/ 64);
    let safe_call_id = sanitize_path_component(call_id, /*max_len*/ 48);
    codex_home
        .join("tmp")
        .join("tasks")
        .join(safe_session)
        .join(format!("proc-{process_id}-{safe_call_id}.output"))
}

pub(crate) fn sanitize_path_component(raw: &str, max_len: usize) -> String {
    let sanitized: String = raw
        .chars()
        .take(max_len)
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "default".to_string()
    } else {
        sanitized
    }
}

/// Streaming file writer that appends process output chunks to disk under a hard byte cap.
pub(crate) struct DiskOutputWriter {
    path: PathBuf,
    file: Option<File>,
    io_failed: bool,
    bytes_written: u64,
    max_bytes: u64,
    capped: bool,
    stats: Arc<DiskOutputStats>,
}

impl DiskOutputWriter {
    pub(crate) fn new(path: PathBuf, stats: Arc<DiskOutputStats>, max_bytes: u64) -> Self {
        Self {
            path,
            file: None,
            io_failed: false,
            bytes_written: 0,
            max_bytes,
            capped: false,
            stats,
        }
    }

    pub(crate) fn is_capped(&self) -> bool {
        self.capped
    }

    pub(crate) fn max_bytes_display(&self) -> String {
        format_byte_cap(self.max_bytes)
    }

    async fn ensure_open(&mut self) -> bool {
        if self.file.is_some() {
            return true;
        }
        if self.io_failed {
            return false;
        }
        if let Some(parent) = self.path.parent()
            && let Err(err) = create_private_dir_all(parent).await
        {
            warn!(path = %self.path.display(), %err, "failed to create task output directory");
            self.io_failed = true;
            return false;
        }
        match open_private_output_file(&self.path, /*truncate*/ true).await {
            Ok(file) => {
                self.file = Some(file);
                true
            }
            Err(err) => {
                warn!(path = %self.path.display(), %err, "failed to open task output file");
                self.io_failed = true;
                false
            }
        }
    }

    /// Appends `bytes` to disk, returning `SizeCapExceeded` once the cap is reached.
    pub(crate) async fn append(&mut self, bytes: &[u8]) -> DiskWriteOutcome {
        if bytes.is_empty() || self.io_failed {
            return if self.capped {
                DiskWriteOutcome::SizeCapExceeded
            } else {
                DiskWriteOutcome::Written
            };
        }
        if self.capped {
            return DiskWriteOutcome::SizeCapExceeded;
        }
        if !self.ensure_open().await {
            return DiskWriteOutcome::Written;
        }
        let Some(file) = self.file.as_mut() else {
            return DiskWriteOutcome::Written;
        };

        let chunk_len = bytes.len() as u64;
        let next_total = self.bytes_written.saturating_add(chunk_len);
        if next_total > self.max_bytes {
            let allowed = self.max_bytes.saturating_sub(self.bytes_written) as usize;
            if allowed > 0 {
                if let Err(err) = file.write_all(&bytes[..allowed]).await {
                    warn!(path = %self.path.display(), %err, "failed to write task output chunk");
                    self.io_failed = true;
                    return DiskWriteOutcome::Written;
                }
                self.bytes_written = self.max_bytes;
                self.stats.record_write(allowed as u64);
            }
            let cap_display = format_byte_cap(self.max_bytes);
            let notice = format!("\n[output truncated: exceeded {cap_display} disk cap]\n");
            let _ = file.write_all(notice.as_bytes()).await;
            let _ = file.flush().await;
            self.capped = true;
            return DiskWriteOutcome::SizeCapExceeded;
        }

        if let Err(err) = file.write_all(bytes).await {
            warn!(path = %self.path.display(), %err, "failed to write task output chunk");
            self.io_failed = true;
            return DiskWriteOutcome::Written;
        }
        if let Err(err) = file.flush().await {
            warn!(path = %self.path.display(), %err, "failed to flush task output chunk");
            self.io_failed = true;
            return DiskWriteOutcome::Written;
        }
        self.bytes_written = next_total;
        self.stats.record_write(chunk_len);
        DiskWriteOutcome::Written
    }

    pub(crate) async fn flush(&mut self) {
        if let Some(file) = self.file.as_mut()
            && let Err(err) = file.flush().await
        {
            warn!(path = %self.path.display(), %err, "failed to flush task output file");
            self.io_failed = true;
        }
    }
}

/// Spawns a lossless disk-output consumer fed directly from `UnifiedExecProcess`.
///
/// Signals `disk_drained` once all output has been flushed and the file handle
/// has been closed.
pub(super) fn spawn_disk_output_task(
    mut rx: mpsc::UnboundedReceiver<(ExecOutputStream, Vec<u8>)>,
    mut writer: DiskOutputWriter,
    backgrounded: Arc<AtomicBool>,
    backgrounded_notify: Arc<Notify>,
    process: Arc<UnifiedExecProcess>,
    mut monitor: Option<super::monitor::MonitorOutput>,
) {
    let (disk_drained, disk_drained_notify) = process.disk_drained_signal();
    tokio::spawn(async move {
        let mut killed_for_size = false;
        loop {
            let bg_notified = backgrounded_notify.notified();
            tokio::pin!(bg_notified);
            bg_notified.as_mut().enable();
            if !killed_for_size && writer.is_capped() && backgrounded.load(Ordering::Acquire) {
                killed_for_size = true;
                let cap_display = writer.max_bytes_display();
                process.mark_killed_for_size();
                process.fail_and_terminate(format!(
                    "Background command killed: output file exceeded {cap_display}"
                ));
            }
            tokio::select! {
                () = async { if let Some(output) = &monitor {output.events.wait().await;} }, if monitor.is_some() => {
                    if let Some(output) = &mut monitor && !output.stopped.load(Ordering::Acquire) && let Some(session) = output.session.upgrade() {
                        if let Err(reason) = output.events.flush(&session).await {
                            process.fail_and_terminate(reason.to_string());
                            monitor = None;
                        }
                    } else {
                        monitor = None;
                    }
                }
                maybe_chunk = rx.recv() => {
                    let Some((stream,chunk)) = maybe_chunk else {
                        break;
                    };
                    let outcome = writer.append(&chunk).await;
                    if stream == ExecOutputStream::Stdout && let Some(monitor) = &mut monitor {
                        monitor.consume(&chunk);
                    }
                    if outcome == DiskWriteOutcome::SizeCapExceeded
                        && backgrounded.load(Ordering::Acquire)
                        && !killed_for_size
                    {
                        killed_for_size = true;
                        let cap_display = writer.max_bytes_display();
                        process.mark_killed_for_size();
                        process.fail_and_terminate(format!(
                            "Background command killed: output file exceeded {cap_display}"
                        ));
                    }
                }
                _ = &mut bg_notified, if !killed_for_size => {
                    if writer.is_capped() && backgrounded.load(Ordering::Acquire) {
                        killed_for_size = true;
                        let cap_display = writer.max_bytes_display();
                        process.mark_killed_for_size();
                        process.fail_and_terminate(format!(
                            "Background command killed: output file exceeded {cap_display}"
                        ));
                    }
                }
            }
        }
        writer.flush().await;
        drop(writer);
        if let Some(monitor) = monitor {
            monitor.finish().await;
        }
        disk_drained.store(true, Ordering::Release);
        disk_drained_notify.notify_waiters();
    });
}

/// Ensures an empty task output file exists so callers can read it immediately once backgrounded.
pub(crate) async fn ensure_task_output_file(path: &Path) {
    if let Some(parent) = path.parent()
        && let Err(err) = create_private_dir_all(parent).await
    {
        warn!(path = %path.display(), %err, "failed to create task output directory");
        return;
    }
    if let Err(err) = open_private_output_file(path, /*truncate*/ false).await {
        warn!(path = %path.display(), %err, "failed to touch task output file");
    }
}

/// Best-effort deletion of a redundant foreground task output file.
pub(crate) async fn remove_task_output_file(path: &Path) {
    let _ = tokio::fs::remove_file(path).await;
}

/// Reads up to the last `max_bytes` from `path` without loading the whole file
/// and aligns past any split leading UTF-8 codepoint.
pub(crate) async fn read_file_tail(path: &Path, max_bytes: usize) -> std::io::Result<String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path).await?;
    let len = file.metadata().await?.len();
    let read_len = len.min(max_bytes as u64);
    if read_len == 0 {
        return Ok(String::new());
    }
    let seek_offset = len - read_len;
    file.seek(SeekFrom::Start(seek_offset)).await?;
    let mut buf = vec![0u8; read_len as usize];
    file.read_exact(&mut buf).await?;

    // If we started mid-file, skip up to 3 UTF-8 continuation bytes so we don't
    // emit a leading replacement character.
    let mut start = 0;
    if seek_offset > 0 {
        while start < buf.len() && start < 3 && (buf[start] & 0xC0) == 0x80 {
            start += 1;
        }
    }
    Ok(String::from_utf8_lossy(&buf[start..]).into_owned())
}

/// Returns `true` when the last visible line of `tail` looks like an interactive prompt.
pub(crate) fn looks_like_interactive_prompt(tail: &str) -> bool {
    static ANSI_RE: OnceLock<Option<Regex>> = OnceLock::new();
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();

    let ansi_re = ANSI_RE.get_or_init(|| {
        Regex::new(r"\x1b(?:\[[0-9;?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\))").ok()
    });
    let patterns = PATTERNS.get_or_init(|| {
        [
            r"(?i)\(y/n\)",
            r"(?i)\[y/n\]",
            r"(?i)\(yes/no\)",
            r"(?i)\b(?:do you|would you|shall i|are you sure|ready to)\b.*\?\s*$",
            r"(?i)press (?:any key|enter)",
            r"(?i)continue\?",
            r"(?i)overwrite\?",
            r"(?i)\bpassword\b.*:\s*$",
            r"(?i)enter passphrase",
        ]
        .into_iter()
        .filter_map(|pattern| Regex::new(pattern).ok())
        .collect()
    });

    let stripped = match ansi_re {
        Some(re) => re.replace_all(tail, ""),
        None => std::borrow::Cow::Borrowed(tail),
    };
    let last_line = stripped
        .trim_end_matches(['\n', '\r'])
        .rsplit('\n')
        .next()
        .unwrap_or("");
    // Respect carriage-return progress overwrites (`prompt\rInstalling...`).
    let visible_segment = last_line
        .rsplit('\r')
        .find(|segment| !segment.trim().is_empty())
        .unwrap_or(last_line);
    patterns
        .iter()
        .any(|pattern| pattern.is_match(visible_segment))
}

pub(crate) async fn create_private_dir_all(path: &Path) -> std::io::Result<()> {
    tokio::fs::create_dir_all(path).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).await;
    }
    Ok(())
}

pub(crate) async fn open_private_new_output_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        options.mode(0o600);
        options.custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path).await
}

async fn open_private_output_file(path: &Path, truncate: bool) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).write(true);
    if truncate {
        options.truncate(true);
    } else {
        options.append(true);
    }
    #[cfg(unix)]
    {
        options.mode(0o600);
        options.custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path).await
}

fn format_byte_cap(bytes: u64) -> String {
    const GIB: u64 = 1024 * 1024 * 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= GIB && bytes.is_multiple_of(GIB) {
        format!("{} GiB", bytes / GIB)
    } else if bytes >= MIB && bytes.is_multiple_of(MIB) {
        format!("{} MiB", bytes / MIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
#[path = "../../test/unified_exec/disk_output_tests.rs"]
mod tests;
