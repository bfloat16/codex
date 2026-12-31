//! Session-local completion records. Output stays in the original task file.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::time::Duration;
use tokio::time::Instant;

use super::ProcessEntry;
use super::ProcessStore;
use super::UnifiedExecProcess;
use super::UnifiedExecProcessManager;
use crate::codex_thread::BackgroundTerminalInfo;

const HISTORY_LIMIT: usize = 30;
const HISTORY_RETENTION: Duration = Duration::from_secs(30 * 60);

pub(super) struct CompletedTerminal {
    pub(super) process_id: i32,
    completed: Instant,
    info: BackgroundTerminalInfo,
}

impl ProcessEntry {
    fn terminal_info(&self) -> BackgroundTerminalInfo {
        BackgroundTerminalInfo {
            item_id: self.call_id.clone(),
            process_id: self.process_id.to_string(),
            command: self.hook_command.clone(),
            monitor_description: self.monitor_description.clone(),
            cwd: self.cwd.clone(),
            output_file: self.output_file.clone(),
            started_at_ms: self.started_at_ms,
            ended_at_ms: None,
            exit_code: None,
            is_backgrounded: self.backgrounded.load(Ordering::Acquire),
        }
    }
}

impl ProcessStore {
    pub(super) fn expire_history(&mut self) {
        let now = Instant::now();
        self.history
            .retain(|record| now.duration_since(record.completed) < HISTORY_RETENTION);
    }

    fn archive(&mut self, process_id: i32, exit_code: Option<i32>) {
        let Some(entry) = self.processes.get_mut(&process_id) else {
            return;
        };
        // The watcher can publish completion while notification delivery still
        // needs the live entry. Its later removal must not refresh retention.
        if entry.archived || !entry.backgrounded.load(Ordering::Acquire) {
            return;
        }
        entry.archived = true;
        let mut info = entry.terminal_info();
        info.ended_at_ms = Some(chrono::Utc::now().timestamp_millis());
        info.exit_code = exit_code.or_else(|| entry.process.exit_code());
        self.expire_history();
        self.history.push_front(CompletedTerminal {
            process_id,
            completed: Instant::now(),
            info,
        });
        self.history.truncate(HISTORY_LIMIT);
    }

    pub(super) fn take_process(&mut self, process_id: i32) -> Option<ProcessEntry> {
        // A stdin poll, stop, or cleanup may remove the entry before the watcher.
        self.archive(process_id, /*exit_code*/ None);
        self.processes.remove(&process_id)
    }

    pub(super) fn terminal_info(&mut self, process_id: i32) -> Option<BackgroundTerminalInfo> {
        if let Some(entry) = self.processes.get(&process_id)
            && !entry.archived
        {
            return Some(entry.terminal_info());
        }
        self.expire_history();
        self.history
            .iter()
            .find(|record| record.process_id == process_id)
            .map(|record| record.info.clone())
    }

    fn active_processes(&self) -> Vec<&ProcessEntry> {
        let mut entries = self
            .processes
            .values()
            .filter(|entry| {
                !entry.process.has_exited()
                    || (entry.backgrounded.load(Ordering::Acquire)
                        && !entry.notified.load(Ordering::Acquire))
            })
            .collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.process_id);
        entries
    }
}

impl UnifiedExecProcessManager {
    /// A watch or interactive terminal may intentionally outlive the work being reported.
    pub(crate) async fn has_pending_commands(&self) -> bool {
        self.process_store
            .lock()
            .await
            .processes
            .values()
            .any(|entry| {
                !entry.tty
                    && entry.monitor_description.is_none()
                    && entry.backgrounded.load(Ordering::Acquire)
                    && !entry.notified.load(Ordering::Acquire)
            })
    }

    pub(crate) async fn running_background_count(&self) -> usize {
        self.process_store
            .lock()
            .await
            .processes
            .values()
            .filter(|entry| {
                entry.backgrounded.load(Ordering::Acquire)
                    && !entry.notified.load(Ordering::Acquire)
            })
            .count()
    }

    pub(crate) async fn archive_background_process(
        &self,
        process_id: i32,
        expected: &Arc<UnifiedExecProcess>,
        exit_code: i32,
    ) {
        let mut store = self.process_store.lock().await;
        if store
            .processes
            .get(&process_id)
            .is_some_and(|entry| Arc::ptr_eq(&entry.process, expected))
        {
            store.archive(process_id, Some(exit_code));
        }
    }

    pub(crate) async fn list_processes(&self) -> Vec<BackgroundTerminalInfo> {
        self.process_store
            .lock()
            .await
            .active_processes()
            .into_iter()
            .map(ProcessEntry::terminal_info)
            .collect()
    }

    pub(crate) async fn list_processes_with_history(&self) -> Vec<BackgroundTerminalInfo> {
        let mut store = self.process_store.lock().await;
        store.expire_history();
        store
            .active_processes()
            .into_iter()
            .filter(|entry| !entry.archived)
            .map(ProcessEntry::terminal_info)
            .chain(store.history.iter().map(|record| record.info.clone()))
            .collect()
    }
}
