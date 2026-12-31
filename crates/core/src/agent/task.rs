//! Live task state, progress tracking, and activity formatting for subagents.

use super::worktree::RetainedWorktree;
use super::worktree::SubagentWorktree;
use codex_protocol::ThreadId;
use codex_protocol::items::TurnItem;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::SubagentTaskSnapshot;
use codex_protocol::protocol::SubagentTaskStatus;
use codex_utils_string::truncate_middle_chars;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const MAX_RECENT_ACTIVITIES: usize = 5;
const MAX_ACTIVITY_CHARS: usize = 100;
const MAX_RESULT_PREVIEW_CHARS: usize = 240;

/// Incremental progress state computed from a subagent's live event stream.
#[derive(Debug, Default)]
pub(crate) struct SubagentProgressTracker {
    pub(crate) tool_use_count: u32,
    latest_input_tokens: u64,
    latest_output_tokens: u64,
    recent_activities: VecDeque<String>,
    seen_call_ids: HashSet<String>,
    pub(crate) last_assistant_text: Option<String>,
}

impl SubagentProgressTracker {
    pub(crate) fn total_tokens(&self) -> u64 {
        self.latest_input_tokens
            .saturating_add(self.latest_output_tokens)
    }

    pub(crate) fn last_activity(&self) -> Option<String> {
        self.recent_activities.back().cloned()
    }

    pub(crate) fn recent_activities(&self) -> Vec<String> {
        self.recent_activities.iter().cloned().collect()
    }

    /// Updates progress metrics from a single child protocol event.
    ///
    /// Returns `true` when user-visible progress (tool count, tokens, or activity) changed.
    pub(crate) fn observe_event(&mut self, msg: &EventMsg) -> bool {
        match msg {
            EventMsg::TokenCount(token_count) => {
                let Some(info) = token_count.info.as_ref() else {
                    return false;
                };
                // Match Claude Code's subagent token counter (`latestInputTokens + latestOutputTokens`
                // from the latest API response) so multi-step tool loops report current context +
                // output size instead of N× cumulative input tokens across every request.
                // In Codex's `TokenUsage`, `input_tokens` already includes `cached_input_tokens`
                // and `output_tokens` already includes `reasoning_output_tokens`.
                let last = &info.last_token_usage;
                let last_input = u64::try_from(last.input_tokens.max(0)).unwrap_or(0);
                let last_output = u64::try_from(last.output_tokens.max(0)).unwrap_or(0);
                let prev = self.total_tokens();
                if last_input > 0 || last_output > 0 {
                    if last_input > 0 {
                        self.latest_input_tokens = last_input;
                    }
                    self.latest_output_tokens = last_output;
                } else if prev == 0 {
                    let total = &info.total_token_usage;
                    self.latest_input_tokens =
                        u64::try_from(total.input_tokens.max(0)).unwrap_or(0);
                    self.latest_output_tokens =
                        u64::try_from(total.output_tokens.max(0)).unwrap_or(0);
                }
                self.total_tokens() != prev
            }
            EventMsg::AgentMessage(ev) => {
                let trimmed = ev.message.trim();
                if !trimmed.is_empty() {
                    self.last_assistant_text = Some(trimmed.to_string());
                }
                false
            }
            EventMsg::ItemCompleted(ev) => {
                if let TurnItem::AgentMessage(msg) = &ev.item {
                    let text: String = msg
                        .content
                        .iter()
                        .map(|c| match c {
                            codex_protocol::items::AgentMessageContent::Text { text } => {
                                text.as_str()
                            }
                        })
                        .collect();
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        self.last_assistant_text = Some(trimmed.to_string());
                    }
                }
                false
            }
            EventMsg::ItemStarted(ev) => {
                if let Some(activity) = format_activity_from_turn_item(&ev.item) {
                    self.record_tool_activity(Some(&ev.item.id()), activity)
                } else {
                    false
                }
            }
            EventMsg::ExecCommandBegin(ev) => {
                let cmd = ev.command.join(" ");
                let label = format!("Shell: {}", truncate_middle_chars(cmd.trim(), 70));
                self.record_tool_activity(Some(ev.call_id.as_str()), label)
            }
            EventMsg::PatchApplyBegin(ev) => {
                let label = match ev.changes.len() {
                    0 => "Edit files".to_string(),
                    1 => ev
                        .changes
                        .keys()
                        .next()
                        .map(|path| format!("Edit: {}", path.display()))
                        .unwrap_or_else(|| "Edit file".to_string()),
                    n => format!("Edit {n} files"),
                };
                self.record_tool_activity(Some(ev.call_id.as_str()), label)
            }
            EventMsg::McpToolCallBegin(ev) => self.record_tool_activity(
                Some(ev.call_id.as_str()),
                format!("MCP: {}/{}", ev.invocation.server, ev.invocation.tool),
            ),
            EventMsg::WebSearchBegin(ev) => {
                self.record_tool_activity(Some(ev.call_id.as_str()), "Web search".to_string())
            }
            _ => false,
        }
    }

    fn record_tool_activity(&mut self, call_id: Option<&str>, raw: String) -> bool {
        if let Some(id) = call_id
            && !id.is_empty()
            && !self.seen_call_ids.insert(id.to_string())
        {
            return false;
        }
        let bounded = truncate_middle_chars(raw.trim(), MAX_ACTIVITY_CHARS);
        self.tool_use_count = self.tool_use_count.saturating_add(1);
        if self.recent_activities.len() >= MAX_RECENT_ACTIVITIES {
            self.recent_activities.pop_front();
        }
        self.recent_activities.push_back(bounded);
        true
    }
}

fn format_activity_from_turn_item(item: &TurnItem) -> Option<String> {
    match item {
        TurnItem::CommandExecution(cmd) => {
            let text = cmd.command.join(" ");
            Some(format!("Shell: {}", truncate_middle_chars(text.trim(), 70)))
        }
        TurnItem::FileChange(change) => {
            let label = match change.changes.len() {
                0 => "Edit files".to_string(),
                1 => change
                    .changes
                    .keys()
                    .next()
                    .map(|p| format!("Edit: {}", p.display()))
                    .unwrap_or_else(|| "Edit file".to_string()),
                n => format!("Edit {n} files"),
            };
            Some(label)
        }
        TurnItem::McpToolCall(mcp) => Some(format!("MCP: {}/{}", mcp.server, mcp.tool)),
        TurnItem::DynamicToolCall(dyn_tool) => Some(format!("Tool: {}", dyn_tool.tool)),
        TurnItem::WebSearch(search) => Some(format!(
            "WebSearch: {}",
            truncate_middle_chars(search.query.trim(), 60)
        )),
        TurnItem::ImageView(img) => Some(format!("ViewImage: {}", img.path)),
        _ => None,
    }
}

/// Live runtime entry for a tracked subagent in `AgentControl`.
pub(crate) struct SubagentTaskEntry {
    pub(crate) snapshot: Mutex<SubagentTaskSnapshot>,
    pub(super) can_background: bool,
    pub(crate) background_notify: Arc<Notify>,
    pub(crate) abort_token: CancellationToken,
    pub(crate) notified: AtomicBool,
    pub(crate) worktree: Mutex<Option<SubagentWorktree>>,
}

impl SubagentTaskEntry {
    pub(crate) fn new(
        snapshot: SubagentTaskSnapshot,
        worktree: Option<SubagentWorktree>,
        can_background: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            snapshot: Mutex::new(snapshot),
            can_background,
            background_notify: Arc::new(Notify::new()),
            abort_token: CancellationToken::new(),
            notified: AtomicBool::new(false),
            worktree: Mutex::new(worktree),
        })
    }

    pub(crate) fn snapshot(&self) -> SubagentTaskSnapshot {
        self.snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn update_progress(
        &self,
        tracker: &SubagentProgressTracker,
    ) -> SubagentTaskSnapshot {
        let mut guard = self
            .snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.tool_use_count = tracker.tool_use_count;
        guard.total_tokens = tracker.total_tokens();
        guard.last_activity = tracker.last_activity();
        guard.recent_activities = tracker.recent_activities();
        guard.clone()
    }

    pub(crate) fn mark_backgrounded(&self) -> Option<SubagentTaskSnapshot> {
        let mut guard = self
            .snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.status != SubagentTaskStatus::Running || guard.is_backgrounded {
            return None;
        }
        guard.is_backgrounded = true;
        Some(guard.clone())
    }

    pub(crate) fn mark_terminal(
        &self,
        status: SubagentTaskStatus,
        result_text: Option<&str>,
        error: Option<String>,
        retained_worktree: Option<&RetainedWorktree>,
        tracker: &SubagentProgressTracker,
    ) -> SubagentTaskSnapshot {
        let mut guard = self
            .snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.status = status;
        guard.ended_at_ms = Some(chrono::Utc::now().timestamp_millis());
        guard.tool_use_count = tracker.tool_use_count;
        guard.total_tokens = tracker.total_tokens();
        guard.last_activity = tracker.last_activity();
        guard.recent_activities = tracker.recent_activities();
        guard.result_preview = result_text
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|text| truncate_middle_chars(text, MAX_RESULT_PREVIEW_CHARS));
        guard.error = error;
        if let Some(wt) = retained_worktree {
            guard.worktree_path = Some(wt.path.clone());
            guard.worktree_branch = wt.branch.clone();
        }
        guard.clone()
    }

    pub(crate) fn take_worktree(&self) -> Option<SubagentWorktree> {
        self.worktree
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

/// Final payload returned when a foreground `agent` tool call finishes synchronously.
#[derive(Debug, Clone)]
pub(crate) struct SubagentCompletedResult {
    pub(crate) agent_id: ThreadId,
    pub(crate) is_one_shot: bool,
    pub(crate) final_text: String,
    pub(crate) tool_use_count: u32,
    pub(crate) total_tokens: u64,
    pub(crate) duration_ms: u64,
    pub(crate) retained_worktree: Option<RetainedWorktree>,
}

/// Outcome returned by `AgentControl::run_agent` to the `agent` tool handler.
#[derive(Debug, Clone)]
pub(crate) enum SubagentRunOutcome {
    Completed(SubagentCompletedResult),
    AsyncLaunched {
        agent_id: ThreadId,
        description: String,
        output_file: Option<String>,
    },
    Failed {
        agent_id: ThreadId,
        error: String,
        partial_text: Option<String>,
        tool_use_count: u32,
        total_tokens: u64,
        duration_ms: u64,
    },
    Cancelled {
        agent_id: ThreadId,
        tool_use_count: u32,
        total_tokens: u64,
        duration_ms: u64,
    },
}

/// Builds a concise single-line preview of final output text.
pub(crate) fn preview_text(text: &str) -> String {
    let first_line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    truncate_middle_chars(first_line, MAX_RESULT_PREVIEW_CHARS)
}

#[cfg(test)]
#[path = "../../test/agent/task_tests.rs"]
mod tests;
