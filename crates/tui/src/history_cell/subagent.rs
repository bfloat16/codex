//! Claude Code-aligned subagent tool call transcript cells.
//!
//! Renders both standalone subagent tool calls (`agent`, `send_message`, `task_stop`)
//! and grouped parallel `agent` calls (`Running N agents…` tree) with live progress
//! updates (tool uses, tokens, last activity, duration, backgrounded/done status).

use super::*;
use codex_app_server_protocol::SubagentToolCallStatus;
use codex_app_server_protocol::SubagentToolKind;

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Compact,
    Transcript,
    Group,
}

/// State of a single subagent tool call entry inside a single or grouped cell.
#[derive(Clone, Debug)]
pub(crate) struct SubagentCallEntry {
    pub(crate) item_id: String,
    pub(crate) tool: SubagentToolKind,
    pub(crate) agent_id: Option<String>,
    pub(crate) agent_type: String,
    pub(crate) description: String,
    pub(crate) status: SubagentToolCallStatus,
    pub(crate) is_background: bool,
    pub(crate) tool_use_count: u32,
    pub(crate) total_tokens: i64,
    pub(crate) duration_ms: i64,
    pub(crate) last_activity: Option<String>,
    pub(crate) recent_activities: Vec<String>,
    pub(crate) prompt: Option<String>,
    pub(crate) result_preview: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) started_at: Instant,
    pub(crate) completed_at: Option<Instant>,
}

impl SubagentCallEntry {
    pub(crate) fn is_running(&self) -> bool {
        self.status == SubagentToolCallStatus::InProgress
    }

    fn role(&self) -> &str {
        match self.agent_type.trim() {
            "" | "general-purpose" => "Agent",
            role => role,
        }
    }

    fn header_label(&self) -> String {
        match self.tool {
            SubagentToolKind::Agent => {
                if self.description.trim().is_empty() {
                    self.role().to_string()
                } else {
                    format!("{}({})", self.role(), self.description.trim())
                }
            }
            SubagentToolKind::SendMessage => {
                let target = if !self.description.is_empty() {
                    self.description.as_str()
                } else {
                    self.agent_id.as_deref().unwrap_or("agent")
                };
                format!("SendMessage({target})")
            }
            SubagentToolKind::TaskStop => {
                let target = self
                    .agent_id
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or((!self.description.is_empty()).then_some(self.description.as_str()))
                    .unwrap_or("task");
                format!("TaskStop({target})")
            }
        }
    }

    fn stats_summary(&self, view: View) -> Option<String> {
        let mut parts = Vec::new();
        if self.tool_use_count > 0 {
            let noun = if self.tool_use_count == 1 {
                "tool use"
            } else {
                "tool uses"
            };
            parts.push(format!("{} {noun}", self.tool_use_count));
        }
        if self.total_tokens > 0 {
            parts.push(format!(
                "{} tokens",
                format_compact_tokens(self.total_tokens).replace(".0", "")
            ));
        }
        if view != View::Group && self.status == SubagentToolCallStatus::Completed {
            let ms = if self.duration_ms > 0 {
                self.duration_ms
            } else if let Some(completed_at) = self.completed_at {
                i64::try_from(
                    completed_at
                        .saturating_duration_since(self.started_at)
                        .as_millis(),
                )
                .unwrap_or(i64::MAX)
            } else {
                0
            };
            if ms >= 60_000 {
                let seconds = ms.saturating_add(500) / 1_000;
                let minutes = seconds / 60;
                let hours = minutes / 60;
                parts.push(if hours >= 24 {
                    format!("{}d {}h {}m", hours / 24, hours % 24, minutes % 60)
                } else if hours > 0 {
                    format!("{hours}h {}m {}s", minutes % 60, seconds % 60)
                } else {
                    format!("{minutes}m {}s", seconds % 60)
                });
            } else if ms >= 1_000 {
                parts.push(format!("{}s", ms / 1_000));
            }
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    fn status_summary_spans(&self, view: View) -> Vec<Span<'static>> {
        match self.status {
            SubagentToolCallStatus::InProgress => {
                let status = match self.tool {
                    SubagentToolKind::Agent if self.is_background => "Launching in background…",
                    SubagentToolKind::Agent
                        if self.tool_use_count == 0 && self.total_tokens == 0 =>
                    {
                        "Initializing…"
                    }
                    SubagentToolKind::Agent => "In progress…",
                    SubagentToolKind::SendMessage => "Sending…",
                    SubagentToolKind::TaskStop => "Stopping…",
                };
                vec![status.dim()]
            }
            SubagentToolCallStatus::AsyncLaunched => match self.tool {
                SubagentToolKind::Agent => vec!["Backgrounded agent".cyan()],
                SubagentToolKind::SendMessage => vec!["Resumed agent in background".cyan()],
                SubagentToolKind::TaskStop => vec!["Stopped".dim()],
            },
            SubagentToolCallStatus::Completed => match self.tool {
                SubagentToolKind::Agent if view == View::Group => vec!["Done".dim()],
                SubagentToolKind::Agent => match self.stats_summary(view) {
                    Some(stats) => vec!["Done".green(), format!(" ({stats})").dim()],
                    None => vec!["Done".green()],
                },
                SubagentToolKind::SendMessage => vec!["Message queued".dim()],
                SubagentToolKind::TaskStop => vec!["Stopped background task".dim()],
            },
            SubagentToolCallStatus::Failed => {
                if view != View::Group
                    && let Some(err) = self
                        .error
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    let detail = sanitize_inline(err);
                    let detail = if view == View::Compact {
                        truncate_text(&detail, /*max_graphemes*/ 120)
                    } else {
                        detail
                    };
                    vec![format!("Failed: {detail}").red()]
                } else {
                    vec!["Failed".red()]
                }
            }
            SubagentToolCallStatus::Killed => vec!["Interrupted".dim()],
        }
    }

    fn progress_line(&self) -> Vec<Span<'static>> {
        if self.is_running()
            && let Some(activity) = self
                .last_activity
                .as_deref()
                .filter(|s| !s.trim().is_empty())
        {
            return vec![sanitize_inline(activity).dim()];
        }
        self.status_summary_spans(View::Group)
    }
}

/// Transcript cell displaying one or more subagent tool calls (`agent`, `send_message`, `task_stop`).
///
/// When multiple `agent` calls are launched in parallel during a single turn, they collapse into
/// a Claude Code-style grouped tree (`Running N agents…` / `N agents finished`).
#[derive(Debug)]
pub(crate) struct SubagentCell {
    entries: Vec<SubagentCallEntry>,
    animations_enabled: bool,
    background_tasks_enabled: bool,
}

impl SubagentCell {
    pub(crate) fn new(
        entry: SubagentCallEntry,
        animations_enabled: bool,
        background_tasks_enabled: bool,
    ) -> Self {
        Self {
            entries: vec![entry],
            animations_enabled,
            background_tasks_enabled,
        }
    }

    /// Returns `true` if this cell can absorb another `agent` tool call into a parallel group.
    pub(crate) fn can_group_agent_call(&self) -> bool {
        self.entries
            .iter()
            .all(|entry| entry.tool == SubagentToolKind::Agent)
            && self.entries.iter().any(SubagentCallEntry::is_running)
    }

    /// Adds or updates an entry by `item_id`.
    pub(crate) fn upsert_entry(&mut self, next: SubagentCallEntry) {
        if let Some(existing) = self.entries.iter_mut().find(|e| e.item_id == next.item_id) {
            let started_at = existing.started_at;
            let mut next = next;
            if next.prompt.is_none() {
                next.prompt = existing.prompt.take();
            }
            if next.recent_activities.is_empty() {
                next.recent_activities = std::mem::take(&mut existing.recent_activities);
            }
            let last_activity = next.last_activity.or_else(|| existing.last_activity.take());
            let tool_use_count = next.tool_use_count.max(existing.tool_use_count);
            let total_tokens = next.total_tokens.max(existing.total_tokens);
            *existing = SubagentCallEntry {
                started_at,
                last_activity,
                tool_use_count,
                total_tokens,
                ..next
            };
        } else {
            self.entries.push(next);
        }
    }

    /// Updates live progress counters and activity for a running entry.
    ///
    /// Prioritizes matching by `item_id` (so a resumed `agent_id` never mutates an
    /// earlier completed entry), ignores non-running entries, and clamps counters
    /// monotonically.
    pub(crate) fn apply_progress(
        &mut self,
        item_id: &str,
        agent_id: &str,
        tool_use_count: u32,
        total_tokens: i64,
        last_activity: Option<String>,
        recent_activities: &[String],
    ) -> bool {
        let entry = if let Some(found) = self.entries.iter_mut().find(|e| e.item_id == item_id) {
            Some(found)
        } else {
            self.entries
                .iter_mut()
                .find(|e| e.is_running() && e.agent_id.as_deref() == Some(agent_id))
        };
        let Some(entry) = entry else {
            return false;
        };
        if !entry.is_running() {
            return false;
        }
        if entry.agent_id.is_none() && !agent_id.is_empty() {
            entry.agent_id = Some(agent_id.to_string());
        }
        if tool_use_count >= entry.tool_use_count {
            if !recent_activities.is_empty() {
                let start = recent_activities.len().saturating_sub(5);
                entry.recent_activities = recent_activities[start..].to_vec();
                entry.last_activity = entry.recent_activities.last().cloned();
            } else if let Some(activity) = last_activity.filter(|value| !value.trim().is_empty())
                && (tool_use_count > entry.tool_use_count
                    || entry.last_activity.as_ref() != Some(&activity))
            {
                if entry.recent_activities.is_empty()
                    && let Some(previous) = entry.last_activity.take()
                {
                    entry.recent_activities.push(previous);
                }
                entry.recent_activities.push(activity.clone());
                let excess = entry.recent_activities.len().saturating_sub(5);
                entry.recent_activities.drain(..excess);
                entry.last_activity = Some(activity);
            }
        }
        entry.tool_use_count = entry.tool_use_count.max(tool_use_count);
        entry.total_tokens = entry.total_tokens.max(total_tokens);
        true
    }

    /// Marks the matching running entry as backgrounded.
    pub(crate) fn mark_entry_backgrounded(&mut self, item_id: &str, agent_id: &str) -> bool {
        let entry = if let Some(found) = self.entries.iter_mut().find(|e| e.item_id == item_id) {
            Some(found)
        } else {
            self.entries
                .iter_mut()
                .find(|e| e.is_running() && e.agent_id.as_deref() == Some(agent_id))
        };
        if let Some(entry) = entry
            && entry.is_running()
            && !entry.is_background
        {
            entry.is_background = true;
            return true;
        }
        false
    }

    /// Returns item IDs of all entries still in progress (for `running_tool_cells` tracking).
    pub(crate) fn running_item_ids(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|e| e.is_running())
            .map(|e| e.item_id.clone())
            .collect()
    }

    /// Turn cleanup interrupts unfinished calls. Explicit tool failures arrive via `upsert_entry`.
    pub(crate) fn mark_failed(&mut self) {
        let now = Instant::now();
        for entry in &mut self.entries {
            if entry.is_running() {
                entry.status = SubagentToolCallStatus::Killed;
                entry.completed_at = Some(now);
            }
        }
    }

    pub(crate) fn contains_item_id(&self, item_id: &str) -> bool {
        self.entries.iter().any(|e| e.item_id == item_id)
    }

    pub(crate) fn has_running_entries(&self) -> bool {
        self.entries.iter().any(SubagentCallEntry::is_running)
    }

    fn bullet_span(&self, status: SubagentToolCallStatus) -> Span<'static> {
        match status {
            SubagentToolCallStatus::InProgress => activity_indicator(
                self.entries.first().map(|entry| entry.started_at),
                MotionMode::from_animations_enabled(self.animations_enabled),
                ReducedMotionIndicator::StaticBullet,
            )
            .unwrap_or_else(|| "●".dim()),
            SubagentToolCallStatus::Failed | SubagentToolCallStatus::Killed => "●".red().bold(),
            SubagentToolCallStatus::Completed => "●".green().bold(),
            SubagentToolCallStatus::AsyncLaunched => "●".cyan(),
        }
    }

    fn render_single(
        &self,
        entry: &SubagentCallEntry,
        width: u16,
        view: View,
    ) -> Vec<Line<'static>> {
        let mut header = vec![sanitize_inline(&entry.header_label()).bold()];
        let show_activity = matches!(
            entry.status,
            SubagentToolCallStatus::InProgress
                | SubagentToolCallStatus::Failed
                | SubagentToolCallStatus::Killed
        );
        if show_activity && let Some(stats) = entry.stats_summary(view) {
            header.push(format!(" · {stats}").dim());
        }
        let mut lines = PrefixedWrappedHistoryCell::new(
            Line::from(header),
            vec![self.bullet_span(entry.status), " ".into()],
            "  ",
        )
        .display_lines(width);

        let mut details = Vec::new();
        if view == View::Transcript
            && let Some(prompt) = entry
                .prompt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            details.push(Line::from("Prompt".bold()));
            details.extend(prompt.lines().map(|line| Line::from(line.to_string())));
        }
        if show_activity
            || (view == View::Transcript && entry.status == SubagentToolCallStatus::Completed)
        {
            let activities = if entry.recent_activities.is_empty() {
                entry.last_activity.as_slice()
            } else {
                entry.recent_activities.as_slice()
            };
            let limit = if view == View::Compact { 3 } else { 5 };
            details.extend(
                activities
                    .iter()
                    .skip(activities.len().saturating_sub(limit))
                    .map(|activity| Line::from(sanitize_inline(activity).dim())),
            );
        }
        if view == View::Transcript
            && let Some(preview) = entry
                .result_preview
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            let label = if entry.status == SubagentToolCallStatus::Failed {
                "Partial response"
            } else {
                "Response"
            };
            details.push(Line::from(label.bold()));
            details.extend(preview.lines().map(|line| Line::from(line.to_string())));
        }
        if !entry.is_running() || entry.is_background || details.is_empty() {
            let mut status = entry.status_summary_spans(view);
            if entry.status == SubagentToolCallStatus::AsyncLaunched
                && view == View::Compact
                && self.background_tasks_enabled
            {
                status.push(" · /tasks to manage".dim());
            }
            details.push(Line::from(status));
        }
        lines.extend(
            PrefixedWrappedHistoryCell::new(Text::from(details), "  └ ".dim(), "    ")
                .display_lines(width),
        );
        lines
    }

    fn render_group(&self, width: u16) -> Vec<Line<'static>> {
        let total = self.entries.len();
        let role = self.entries[0].role();
        let same_role = self.entries.iter().all(|entry| entry.role() == role);
        let agents = if same_role && role != "Agent" {
            format!("{} agents", sanitize_inline(role))
        } else {
            "agents".to_string()
        };
        let background = self.entries.iter().all(|entry| {
            entry.is_background || entry.status == SubagentToolCallStatus::AsyncLaunched
        });
        let launched = self
            .entries
            .iter()
            .filter(|entry| entry.status == SubagentToolCallStatus::AsyncLaunched)
            .count();
        let done = launched
            + self
                .entries
                .iter()
                .filter(|entry| entry.status == SubagentToolCallStatus::Completed)
                .count();
        let mut header = Vec::new();
        let status = if self.has_running_entries() {
            header.extend([
                "Running ".into(),
                total.to_string().bold(),
                format!(" {agents}…").into(),
            ]);
            SubagentToolCallStatus::InProgress
        } else {
            let count = if done == total {
                total.to_string()
            } else {
                format!("{done} of {total}")
            };
            header.push(count.bold());
            if background {
                header.push(" background agents launched".into());
                if self.background_tasks_enabled && done > 0 {
                    header.push(" · /tasks to manage".dim());
                }
            } else if launched > 0 {
                // A successful launch finishes the tool call while the agent continues working.
                header.push(" agent calls finished".into());
            } else {
                header.push(format!(" {agents} finished").into());
            }
            if done < total {
                SubagentToolCallStatus::Failed
            } else if background {
                SubagentToolCallStatus::AsyncLaunched
            } else {
                SubagentToolCallStatus::Completed
            }
        };
        let mut lines = PrefixedWrappedHistoryCell::new(
            Line::from(header),
            vec![self.bullet_span(status), " ".into()],
            "  ",
        )
        .display_lines(width);
        for (idx, entry) in self.entries.iter().enumerate() {
            let is_last = idx + 1 == total;
            let branch = if is_last { "  └─ " } else { "  ├─ " };
            let pad = if is_last { "     " } else { "  │  " };
            let description = sanitize_inline(&entry.description);
            let mut row = if same_role && !description.is_empty() {
                vec![description.bold()]
            } else {
                let mut spans = vec![sanitize_inline(entry.role()).bold()];
                if !description.is_empty() {
                    spans.push(format!(" ({description})").into());
                }
                spans
            };
            let launched = entry.status == SubagentToolCallStatus::AsyncLaunched;
            if !launched && let Some(stats) = entry.stats_summary(View::Group) {
                row.push(format!(" · {stats}").dim());
            }
            let row = Line::from(row);
            let row = if entry.is_running() { row.dim() } else { row };
            lines.extend(
                PrefixedWrappedHistoryCell::new(row, branch.dim(), pad.dim()).display_lines(width),
            );
            if !launched || !background {
                lines.extend(
                    PrefixedWrappedHistoryCell::new(
                        Line::from(entry.progress_line()),
                        format!("{pad}└ ").dim(),
                        format!("{pad}  ").dim(),
                    )
                    .display_lines(width),
                );
            }
        }
        lines
    }
}

impl HistoryCell for SubagentCell {
    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        if self.entries.len() == 1 {
            self.render_single(&self.entries[0], width, View::Compact)
        } else {
            self.render_group(width)
        }
    }

    fn transcript_lines(&self, width: u16) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for entry in &self.entries {
            if !lines.is_empty() {
                lines.push(Line::from(""));
            }
            lines.extend(self.render_single(entry, width, View::Transcript));
        }
        lines
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        plain_lines(self.transcript_lines(u16::MAX))
    }

    fn tool_activity(&self) -> Option<ToolActivity> {
        // Only a successful standalone run can be summarized as "Ran 1 agent".
        // Keep live activity, launch handoffs, interruptions and parallel trees visible.
        let [entry] = self.entries.as_slice() else {
            return None;
        };
        (entry.tool == SubagentToolKind::Agent && entry.status == SubagentToolCallStatus::Completed)
            .then_some(ToolActivity {
                call_count: 1,
                subagents: 1,
                ..ToolActivity::default()
            })
    }

    fn tool_group_preview_lines(&self) -> Vec<Line<'static>> {
        self.entries
            .iter()
            .map(|entry| {
                let mut spans = vec![sanitize_inline(&entry.header_label()).cyan(), " · ".dim()];
                if entry.is_running() {
                    spans.extend(entry.progress_line());
                } else {
                    spans.extend(entry.status_summary_spans(View::Compact));
                }
                spans.into()
            })
            .collect()
    }

    fn tool_group_previews(&self) -> Vec<ToolPreview> {
        self.entries
            .iter()
            .zip(self.tool_group_preview_lines())
            .map(|(entry, line)| ToolPreview {
                line,
                running: entry.is_running(),
                completed_at: entry.completed_at,
            })
            .collect()
    }

    fn tool_group_preview_is_active(&self) -> bool {
        self.has_running_entries()
    }

    fn tool_render_state(&self, now: Instant) -> ToolRenderState {
        ToolRenderState {
            running: self.has_running_entries(),
            next_expiry: self
                .entries
                .iter()
                .filter_map(|entry| entry.completed_at)
                .map(|at| at + TOOL_COMPLETION_RETENTION)
                .filter(|at| *at > now)
                .min(),
            ..ToolRenderState::default()
        }
    }

    fn transcript_animation_tick(&self) -> Option<u64> {
        (self.animations_enabled && self.has_running_entries()).then(|| {
            let elapsed_ms = self
                .entries
                .first()
                .map_or(0, |e| e.started_at.elapsed().as_millis() as u64);
            elapsed_ms / 150
        })
    }
}

fn sanitize_inline(text: &str) -> String {
    crate::text_formatting::collapse_inline(text)
}

/// Formats token counts compactly (`950`, `12.4k`, `1.2M`).
pub(crate) fn format_compact_tokens(tokens: i64) -> String {
    let tokens = tokens.max(0) as u64;
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

/// Formats a millisecond duration compactly (`420ms`, `4.3s`, `1m 12s`).
pub(crate) fn format_compact_duration_ms(ms: i64) -> String {
    let ms = ms.max(0) as u64;
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1_000.0)
    } else {
        let secs = ms / 1_000;
        let mins = secs / 60;
        let rem = secs % 60;
        format!("{mins}m {rem}s")
    }
}

#[cfg(test)]
#[path = "../../test/history_cell/subagent_tests.rs"]
mod tests;
