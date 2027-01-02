//! Status indicator and terminal-title state for `ChatWidget`.

use std::collections::HashMap;
use std::collections::HashSet;
use std::time::Instant;

use codex_app_server_protocol::ModelRequestProgressPhase;

use crate::status_indicator_widget::BANNER_BYTES_PER_TOKEN;
use crate::status_indicator_widget::BannerSpinnerMode;
use crate::status_indicator_widget::BannerStatusSnapshot;
use crate::status_indicator_widget::STATUS_DETAILS_DEFAULT_MAX_LINES;
use crate::status_indicator_widget::ThinkingPhase;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CompactionStatusKind {
    Local,
    RemoteV1,
    RemoteV2,
}

impl CompactionStatusKind {
    pub(super) fn header(self) -> &'static str {
        match self {
            Self::Local => "Compacting locally",
            Self::RemoteV1 => "Compacting remotely (v1)",
            Self::RemoteV2 => "Compacting remotely (v2)",
        }
    }
}

/// Tracks live turn output tokens, spinner animation mode, transfer direction
/// (`↑`/`↓`), and thinking phase across OpenAI-style and Anthropic-style streams.
#[derive(Debug, Default)]
struct BannerMetricsTracker {
    mode: BannerSpinnerMode,
    compacting: bool,
    yielding: bool,
    active_tools: HashSet<String>,
    request_has_content: bool,
    last_seen_total_output_tokens: Option<i64>,
    turn_confirmed_output_tokens: u64,
    carried_unconfirmed_units: u64,
    request_text_bytes: u64,
    /// Per-reasoning-item `(summary_bytes, raw_bytes)`. Using `max(summary, raw)`
    /// prevents double-counting Anthropic `thinking_delta` (which emits both
    /// summary and raw deltas) while covering OpenAI summary-only, raw-only, and
    /// dual-stream reasoning models.
    request_reasoning_item_bytes: HashMap<String, (u64, u64)>,
    request_patch_item_bytes: HashMap<String, u64>,
    high_water_units: u64,
    cumulative_received_bytes: u64,
    request_received_bytes: u64,
    thinking: Option<ThinkingPhase>,
}

impl BannerMetricsTracker {
    fn current_request_live_units(&self) -> u64 {
        let reasoning_bytes: u64 = self
            .request_reasoning_item_bytes
            .values()
            .map(|&(summary, raw)| summary.max(raw))
            .sum();
        let patch_bytes: u64 = self.request_patch_item_bytes.values().copied().sum();
        self.request_text_bytes
            .saturating_add(reasoning_bytes)
            .saturating_add(patch_bytes)
    }

    fn recompute_high_water(&mut self) {
        let base_units = self
            .turn_confirmed_output_tokens
            .saturating_mul(BANNER_BYTES_PER_TOKEN)
            .saturating_add(self.carried_unconfirmed_units);
        let candidate = base_units.saturating_add(self.current_request_live_units());
        self.high_water_units = self.high_water_units.max(candidate);
    }

    fn finish_active_thinking(&mut self, now: Instant) {
        if let Some(ThinkingPhase::Active { started_at }) = self.thinking {
            self.thinking = Some(ThinkingPhase::Finished {
                started_at,
                ended_at: now,
            });
        }
    }

    fn ensure_thinking_active(&mut self, now: Instant) {
        if !matches!(self.thinking, Some(ThinkingPhase::Active { .. })) {
            self.thinking = Some(ThinkingPhase::Active { started_at: now });
        }
    }

    fn on_model_request_progress(
        &mut self,
        phase: ModelRequestProgressPhase,
        received_bytes: u64,
        now: Instant,
    ) -> BannerStatusSnapshot {
        match phase {
            ModelRequestProgressPhase::YieldStarted => {
                self.finish_active_thinking(now);
                self.yielding = true;
            }
            ModelRequestProgressPhase::YieldEnded => self.yielding = false,
            ModelRequestProgressPhase::Sending => {
                self.yielding = false;
                // Fold any unconfirmed streaming estimate if the prior request
                // did not report `TokenCount` (e.g., providers omitting usage).
                let live_units = self.current_request_live_units();
                if live_units > 0 {
                    self.carried_unconfirmed_units =
                        self.carried_unconfirmed_units.saturating_add(live_units);
                    self.request_text_bytes = 0;
                    self.request_reasoning_item_bytes.clear();
                    self.request_patch_item_bytes.clear();
                }
                self.finish_active_thinking(now);
                self.cumulative_received_bytes = self
                    .cumulative_received_bytes
                    .saturating_add(self.request_received_bytes);
                self.request_received_bytes = 0;
                self.request_has_content = false;
                self.mode = BannerSpinnerMode::Requesting;
            }
            ModelRequestProgressPhase::Receiving => {
                self.request_received_bytes = self.request_received_bytes.max(received_bytes);
                if received_bytes > 0 || self.request_has_content {
                    if self.mode == BannerSpinnerMode::Requesting {
                        self.mode = BannerSpinnerMode::Responding;
                    }
                } else {
                    self.mode = BannerSpinnerMode::Requesting;
                }
            }
        }
        self.recompute_high_water();
        self.snapshot()
    }

    fn on_text_delta(&mut self, bytes: usize, now: Instant) -> BannerStatusSnapshot {
        if bytes > 0 {
            self.finish_active_thinking(now);
            self.request_has_content = true;
            self.mode = BannerSpinnerMode::Responding;
            self.request_text_bytes = self.request_text_bytes.saturating_add(bytes as u64);
            self.recompute_high_water();
        }
        self.snapshot()
    }

    fn on_reasoning_started(&mut self, now: Instant) -> BannerStatusSnapshot {
        self.request_has_content = true;
        self.mode = BannerSpinnerMode::Thinking;
        self.ensure_thinking_active(now);
        self.snapshot()
    }

    fn on_reasoning_summary_delta(
        &mut self,
        item_id: &str,
        bytes: usize,
        now: Instant,
    ) -> BannerStatusSnapshot {
        self.request_has_content = true;
        self.mode = BannerSpinnerMode::Thinking;
        self.ensure_thinking_active(now);
        if bytes > 0 {
            let entry = self
                .request_reasoning_item_bytes
                .entry(item_id.to_string())
                .or_default();
            entry.0 = entry.0.saturating_add(bytes as u64);
            self.recompute_high_water();
        }
        self.snapshot()
    }

    fn on_reasoning_raw_delta(
        &mut self,
        item_id: &str,
        bytes: usize,
        now: Instant,
    ) -> BannerStatusSnapshot {
        self.request_has_content = true;
        self.mode = BannerSpinnerMode::Thinking;
        self.ensure_thinking_active(now);
        if bytes > 0 {
            let entry = self
                .request_reasoning_item_bytes
                .entry(item_id.to_string())
                .or_default();
            entry.1 = entry.1.saturating_add(bytes as u64);
            self.recompute_high_water();
        }
        self.snapshot()
    }

    fn on_reasoning_completed(&mut self, now: Instant) -> BannerStatusSnapshot {
        self.finish_active_thinking(now);
        if self.mode == BannerSpinnerMode::Thinking {
            self.mode = BannerSpinnerMode::Responding;
        }
        self.snapshot()
    }

    fn on_file_change_patch_updated(
        &mut self,
        item_id: &str,
        total_diff_bytes: usize,
        now: Instant,
    ) -> BannerStatusSnapshot {
        self.finish_active_thinking(now);
        self.request_has_content = true;
        self.mode = BannerSpinnerMode::ToolInput;
        let entry = self
            .request_patch_item_bytes
            .entry(item_id.to_string())
            .or_insert(0);
        *entry = (*entry).max(total_diff_bytes as u64);
        self.recompute_high_water();
        self.snapshot()
    }

    fn on_tool_activity_started(&mut self, id: &str, now: Instant) -> BannerStatusSnapshot {
        self.active_tools.insert(id.to_owned());
        self.finish_active_thinking(now);
        self.mode = BannerSpinnerMode::ToolUse;
        self.snapshot()
    }

    fn set_compacting(&mut self, compacting: bool) -> BannerStatusSnapshot {
        self.compacting = compacting;
        self.snapshot()
    }

    fn on_token_usage_updated(
        &mut self,
        total_output_tokens: i64,
        last_output_tokens: i64,
    ) -> BannerStatusSnapshot {
        let delta = match self.last_seen_total_output_tokens {
            Some(prev) => total_output_tokens.saturating_sub(prev).max(0) as u64,
            None => last_output_tokens.max(0) as u64,
        };
        self.last_seen_total_output_tokens = Some(total_output_tokens);
        if delta > 0 {
            self.turn_confirmed_output_tokens =
                self.turn_confirmed_output_tokens.saturating_add(delta);
            self.carried_unconfirmed_units = 0;
            self.request_text_bytes = 0;
            self.request_reasoning_item_bytes.clear();
            self.request_patch_item_bytes.clear();
            self.recompute_high_water();
        }
        self.snapshot()
    }

    fn snapshot(&self) -> BannerStatusSnapshot {
        let effective_mode = if self.compacting {
            BannerSpinnerMode::Compacting
        } else {
            self.mode
        };
        let total_received = self
            .cumulative_received_bytes
            .saturating_add(self.request_received_bytes);
        BannerStatusSnapshot {
            mode: effective_mode,
            yielding: self.yielding,
            has_active_tools: !self.active_tools.is_empty(),
            direction: effective_mode.direction(),
            target_output_units: self.high_water_units,
            progress_signal: self.high_water_units.saturating_add(total_received),
            thinking: self.thinking,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StatusIndicatorState {
    pub(super) header: String,
    pub(super) details: Option<String>,
    pub(super) details_max_lines: usize,
}

impl StatusIndicatorState {
    pub(super) fn working() -> Self {
        Self {
            header: String::from("Working"),
            details: None,
            details_max_lines: STATUS_DETAILS_DEFAULT_MAX_LINES,
        }
    }

    pub(super) fn is_guardian_review(&self) -> bool {
        self.header == "Reviewing approval request" || self.header.starts_with("Reviewing ")
    }
}

/// Compact runtime states that can be rendered into the terminal title.
///
/// This is intentionally smaller than the full status-header vocabulary. The
/// title needs short, stable labels, so callers map richer lifecycle events
/// onto one of these buckets before rendering.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum TerminalTitleStatusKind {
    Working,
    #[default]
    Thinking,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PendingGuardianReviewStatus {
    entries: Vec<PendingGuardianReviewStatusEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingGuardianReviewStatusEntry {
    id: String,
    detail: String,
}

impl PendingGuardianReviewStatus {
    pub(super) fn start_or_update(&mut self, id: String, detail: String) {
        if let Some(existing) = self.entries.iter_mut().find(|entry| entry.id == id) {
            existing.detail = detail;
        } else {
            self.entries
                .push(PendingGuardianReviewStatusEntry { id, detail });
        }
    }

    pub(super) fn finish(&mut self, id: &str) -> bool {
        let original_len = self.entries.len();
        self.entries.retain(|entry| entry.id != id);
        self.entries.len() != original_len
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    // Guardian review status is derived from the full set of currently pending
    // review entries. The generic status cache on `ChatWidget` stores whichever
    // footer is currently rendered; this helper computes the guardian-specific
    // footer snapshot that should replace it while reviews remain in flight.
    pub(super) fn status_indicator_state(&self) -> Option<StatusIndicatorState> {
        let details = if self.entries.len() == 1 {
            self.entries.first().map(|entry| entry.detail.clone())
        } else if self.entries.is_empty() {
            None
        } else {
            let mut lines = self
                .entries
                .iter()
                .take(3)
                .map(|entry| format!("• {}", entry.detail))
                .collect::<Vec<_>>();
            let remaining = self.entries.len().saturating_sub(3);
            if remaining > 0 {
                lines.push(format!("+{remaining} more"));
            }
            Some(lines.join("\n"))
        };
        let details = details?;
        let header = if self.entries.len() == 1 {
            String::from("Reviewing approval request")
        } else {
            format!("Reviewing {} approval requests", self.entries.len())
        };
        let details_max_lines = if self.entries.len() == 1 { 1 } else { 4 };
        Some(StatusIndicatorState {
            header,
            details: Some(details),
            details_max_lines,
        })
    }
}

#[derive(Debug)]
pub(super) struct StatusState {
    pub(super) compaction: Option<super::compaction::ActiveCompaction>,
    pub(super) current_status: StatusIndicatorState,
    pub(super) active_compaction: Option<CompactionStatusKind>,
    pub(super) pre_compaction_status: Option<StatusIndicatorState>,
    pub(super) pending_guardian_review_status: PendingGuardianReviewStatus,
    pub(super) waiting_status: Option<StatusIndicatorState>,
    pub(super) terminal_title_status_kind: TerminalTitleStatusKind,
    pub(super) retry_status_header: Option<String>,
    pub(super) pending_status_indicator_restore: bool,
    pub(super) thread_title_generation_pending: bool,
    banner_metrics: BannerMetricsTracker,
}

impl Default for StatusState {
    fn default() -> Self {
        Self {
            compaction: None,
            current_status: StatusIndicatorState::working(),
            active_compaction: None,
            pre_compaction_status: None,
            pending_guardian_review_status: PendingGuardianReviewStatus::default(),
            waiting_status: None,
            terminal_title_status_kind: TerminalTitleStatusKind::Working,
            retry_status_header: None,
            pending_status_indicator_restore: false,
            thread_title_generation_pending: false,
            banner_metrics: BannerMetricsTracker::default(),
        }
    }
}

impl StatusState {
    pub(super) fn is_yielding(&self) -> bool {
        self.banner_metrics.yielding
    }

    pub(super) fn set_status(&mut self, status: StatusIndicatorState) {
        if self.waiting_status.is_some() && status.header != "Waiting" {
            self.waiting_status = Some(status);
        } else if self.waiting_status.is_none() {
            self.current_status = status;
        }
    }

    pub(super) fn begin_waiting(&mut self) -> StatusIndicatorState {
        if self.waiting_status.is_none() {
            self.waiting_status = Some(self.current_status.clone());
        }
        self.current_status = StatusIndicatorState {
            header: String::from("Waiting"),
            details: None,
            details_max_lines: STATUS_DETAILS_DEFAULT_MAX_LINES,
        };
        self.current_status.clone()
    }

    pub(super) fn finish_waiting(&mut self) -> Option<StatusIndicatorState> {
        let previous = self.waiting_status.take()?;
        self.current_status = previous.clone();
        Some(previous)
    }

    pub(super) fn begin_compaction(&mut self, kind: CompactionStatusKind) -> BannerStatusSnapshot {
        if self.active_compaction.is_none() {
            self.pre_compaction_status = Some(self.current_status.clone());
        }
        self.active_compaction = Some(kind);
        self.banner_metrics.set_compacting(/*compacting*/ true)
    }

    pub(super) fn finish_compaction(
        &mut self,
    ) -> Option<(StatusIndicatorState, BannerStatusSnapshot)> {
        self.active_compaction = None;
        let snapshot = self.banner_metrics.set_compacting(/*compacting*/ false);
        self.pre_compaction_status
            .take()
            .map(|status| (status, snapshot))
    }

    pub(super) fn take_retry_status_header(&mut self) -> Option<String> {
        self.retry_status_header.take()
    }

    pub(super) fn remember_retry_status_header(&mut self) {
        if self.retry_status_header.is_none() {
            self.retry_status_header = Some(self.current_status.header.clone());
        }
    }

    pub(super) fn reset_banner_metrics(
        &mut self,
        baseline_total_output_tokens: Option<i64>,
    ) -> BannerStatusSnapshot {
        // Manual /compact starts before turn/started. Reset counters without
        // reverting to the request spinner while waiting for item/started.
        self.banner_metrics = BannerMetricsTracker {
            compacting: self.active_compaction.is_some(),
            last_seen_total_output_tokens: baseline_total_output_tokens,
            ..BannerMetricsTracker::default()
        };
        self.banner_metrics.snapshot()
    }

    pub(super) fn on_model_request_progress(
        &mut self,
        phase: ModelRequestProgressPhase,
        received_bytes: u64,
        now: Instant,
    ) -> BannerStatusSnapshot {
        self.banner_metrics
            .on_model_request_progress(phase, received_bytes, now)
    }

    pub(super) fn on_banner_text_delta(
        &mut self,
        bytes: usize,
        now: Instant,
    ) -> BannerStatusSnapshot {
        self.banner_metrics.on_text_delta(bytes, now)
    }

    pub(super) fn on_banner_reasoning_started(&mut self, now: Instant) -> BannerStatusSnapshot {
        self.banner_metrics.on_reasoning_started(now)
    }

    pub(super) fn on_banner_reasoning_summary_delta(
        &mut self,
        item_id: &str,
        bytes: usize,
        now: Instant,
    ) -> BannerStatusSnapshot {
        self.banner_metrics
            .on_reasoning_summary_delta(item_id, bytes, now)
    }

    pub(super) fn on_banner_reasoning_raw_delta(
        &mut self,
        item_id: &str,
        bytes: usize,
        now: Instant,
    ) -> BannerStatusSnapshot {
        self.banner_metrics
            .on_reasoning_raw_delta(item_id, bytes, now)
    }

    pub(super) fn on_banner_reasoning_completed(&mut self, now: Instant) -> BannerStatusSnapshot {
        self.banner_metrics.on_reasoning_completed(now)
    }

    pub(super) fn on_banner_file_change_patch_updated(
        &mut self,
        item_id: &str,
        total_diff_bytes: usize,
        now: Instant,
    ) -> BannerStatusSnapshot {
        self.banner_metrics
            .on_file_change_patch_updated(item_id, total_diff_bytes, now)
    }

    pub(super) fn on_banner_tool_activity_started(
        &mut self,
        id: &str,
        now: Instant,
    ) -> BannerStatusSnapshot {
        self.banner_metrics.on_tool_activity_started(id, now)
    }

    pub(super) fn on_banner_tool_completed(&mut self, id: &str) -> Option<BannerStatusSnapshot> {
        let tracker = &mut self.banner_metrics;
        if !tracker.active_tools.remove(id) {
            return None;
        }
        if tracker.active_tools.is_empty()
            && matches!(
                tracker.mode,
                BannerSpinnerMode::ToolUse | BannerSpinnerMode::ToolInput
            )
        {
            tracker.mode = BannerSpinnerMode::Responding;
        }
        Some(tracker.snapshot())
    }

    pub(super) fn on_banner_token_usage_updated(
        &mut self,
        total_output_tokens: i64,
        last_output_tokens: i64,
    ) -> BannerStatusSnapshot {
        self.banner_metrics
            .on_token_usage_updated(total_output_tokens, last_output_tokens)
    }
}

#[cfg(test)]
#[path = "status_state_tests.rs"]
mod tests;
