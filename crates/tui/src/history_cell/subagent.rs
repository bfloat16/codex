//! Claude Code-aligned subagent tool call transcript cells.
//!
//! Renders both standalone subagent tool calls (`agent`, `send_message`, `task_stop`)
//! and grouped parallel `agent` calls (`Running N agents…` tree) with live progress
//! updates (tool uses, tokens, last activity, duration, backgrounded/done status).

use super::*;
use codex_app_server_protocol::SubagentToolCallStatus;
use codex_app_server_protocol::SubagentToolKind;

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
    pub(crate) result_preview: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) started_at: Instant,
    pub(crate) completed_at: Option<Instant>,
}

impl SubagentCallEntry {
    pub(crate) fn is_running(&self) -> bool {
        self.status == SubagentToolCallStatus::InProgress
    }

    fn header_label(&self) -> String {
        match self.tool {
            SubagentToolKind::Agent => {
                if self.description.is_empty() {
                    self.agent_type.clone()
                } else {
                    format!("{}({})", self.agent_type, self.description)
                }
            }
            SubagentToolKind::SendMessage => {
                let target = if !self.description.is_empty() {
                    self.description.as_str()
                } else if let Some(id) = self.agent_id.as_deref() {
                    id
                } else {
                    "agent"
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

    fn stats_summary(&self) -> Option<String> {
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
                format_compact_tokens(self.total_tokens)
            ));
        }
        if !self.is_running() {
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
            if ms > 0 {
                parts.push(format_compact_duration_ms(ms));
            }
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    fn status_summary_spans(&self) -> Vec<Span<'static>> {
        match self.status {
            SubagentToolCallStatus::InProgress => {
                if let Some(stats) = self.stats_summary() {
                    vec![stats.dim()]
                } else {
                    vec!["Running…".dim()]
                }
            }
            SubagentToolCallStatus::AsyncLaunched => match self.tool {
                SubagentToolKind::Agent => {
                    vec!["Backgrounded agent".cyan(), " · /agents to manage".dim()]
                }
                SubagentToolKind::SendMessage => {
                    vec!["Resumed agent in background".cyan(), " · /agents".dim()]
                }
                SubagentToolKind::TaskStop => vec!["Stopped".dim()],
            },
            SubagentToolCallStatus::Completed => match self.tool {
                SubagentToolKind::Agent => match self.stats_summary() {
                    Some(stats) => vec!["Done".green(), format!(" ({stats})").dim()],
                    None => vec!["Done".green()],
                },
                SubagentToolKind::SendMessage => {
                    let preview = self
                        .result_preview
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("Delivered");
                    vec![truncate_text(preview, 80).dim()]
                }
                SubagentToolKind::TaskStop => {
                    let preview = self
                        .result_preview
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("Stopped background task");
                    vec![truncate_text(preview, 80).dim()]
                }
            },
            SubagentToolCallStatus::Failed => {
                let err = self
                    .error
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Failed");
                vec!["Failed: ".red(), truncate_text(err, 120).red()]
            }
            SubagentToolCallStatus::Killed => vec!["Stopped".dim()],
        }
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
            let last_activity = next
                .last_activity
                .or_else(|| existing.last_activity.clone());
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
        entry.tool_use_count = entry.tool_use_count.max(tool_use_count);
        entry.total_tokens = entry.total_tokens.max(total_tokens);
        if let Some(activity) = last_activity {
            let cleaned = sanitize_inline(&activity);
            if !cleaned.is_empty() {
                entry.last_activity = Some(cleaned);
            }
        }
        true
    }

    /// Marks the matching running entry as backgrounded (e.g. after `Ctrl+B`).
    pub(crate) fn mark_entry_backgrounded(&mut self, item_id: &str, agent_id: &str) -> bool {
        let entry = if let Some(found) = self.entries.iter_mut().find(|e| e.item_id == item_id) {
            Some(found)
        } else {
            self.entries
                .iter_mut()
                .find(|e| e.is_running() && e.agent_id.as_deref() == Some(agent_id))
        };
        if let Some(entry) = entry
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

    /// Transitions all in-progress entries to `Failed` when the turn aborts or errors.
    pub(crate) fn mark_failed(&mut self) {
        let now = Instant::now();
        for entry in &mut self.entries {
            if entry.is_running() {
                entry.status = SubagentToolCallStatus::Failed;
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

    pub(crate) fn has_foreground_running_agent(&self) -> bool {
        self.entries
            .iter()
            .any(|e| e.tool == SubagentToolKind::Agent && e.is_running() && !e.is_background)
    }

    fn bullet_span(&self, running: bool, failed: bool, completed: bool) -> Span<'static> {
        if running {
            let motion = MotionMode::from_animations_enabled(self.animations_enabled);
            activity_indicator(
                self.entries.first().map(|entry| entry.started_at),
                motion,
                ReducedMotionIndicator::StaticBullet,
            )
            .unwrap_or_else(|| "●".dim())
        } else if failed {
            "●".red().bold()
        } else if completed {
            "●".green().bold()
        } else {
            "●".cyan()
        }
    }

    fn render_single(&self, entry: &SubagentCallEntry) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        let bullet = self.bullet_span(
            entry.is_running(),
            entry.status == SubagentToolCallStatus::Failed,
            entry.status == SubagentToolCallStatus::Completed,
        );
        lines.push(Line::from(vec![
            bullet,
            " ".into(),
            sanitize_inline(&entry.header_label()).bold(),
        ]));

        let mut detail_spans = vec!["  └ ".dim()];
        detail_spans.extend(entry.status_summary_spans());
        if entry.is_running()
            && let Some(activity) = entry.last_activity.as_deref()
        {
            detail_spans.push(" · ".dim());
            detail_spans.push(truncate_text(&sanitize_inline(activity), 72).dim());
        }
        lines.push(Line::from(detail_spans));

        if entry.is_running()
            && entry.tool == SubagentToolKind::Agent
            && !entry.is_background
            && self.background_tasks_enabled
        {
            lines.push(Line::from(vec![
                "    ".into(),
                "ctrl+b to background".dim(),
            ]));
        } else if entry.status == SubagentToolCallStatus::Completed
            && entry.tool == SubagentToolKind::Agent
            && let Some(preview) = entry
                .result_preview
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            let first_line = preview.lines().next().unwrap_or(preview);
            lines.push(Line::from(vec![
                "    ".into(),
                truncate_text(first_line, 100).dim(),
            ]));
        }

        lines
    }

    fn render_group(&self) -> Vec<Line<'static>> {
        let total = self.entries.len();
        let running_count = self.entries.iter().filter(|e| e.is_running()).count();
        let failed_count = self
            .entries
            .iter()
            .filter(|e| e.status == SubagentToolCallStatus::Failed)
            .count();
        let async_count = self
            .entries
            .iter()
            .filter(|e| e.status == SubagentToolCallStatus::AsyncLaunched)
            .count();

        let header_text = if running_count == total {
            format!("Running {total} agents…")
        } else if running_count > 0 {
            format!("{running_count} of {total} agents running…")
        } else if async_count == total {
            format!("{total} background agents launched")
        } else if failed_count == 0 {
            format!("{total} agents finished")
        } else {
            format!("{total} agents finished ({failed_count} failed)")
        };

        let bullet = self.bullet_span(
            running_count > 0,
            running_count == 0 && failed_count > 0,
            running_count == 0 && failed_count == 0 && async_count < total,
        );
        let mut lines = vec![Line::from(vec![bullet, " ".into(), header_text.bold()])];

        for (idx, entry) in self.entries.iter().enumerate() {
            let is_last = idx + 1 == total;
            let branch = if is_last { "  └─ " } else { "  ├─ " };
            let child_pad = if is_last { "     " } else { "  │  " };

            let mut row_spans = vec![
                branch.dim(),
                sanitize_inline(&entry.header_label()).into(),
                " · ".dim(),
            ];
            row_spans.extend(entry.status_summary_spans());
            lines.push(Line::from(row_spans));

            if entry.is_running()
                && let Some(activity) = entry.last_activity.as_deref()
            {
                lines.push(Line::from(vec![
                    child_pad.dim(),
                    "└ ".dim(),
                    truncate_text(&sanitize_inline(activity), 72).dim(),
                ]));
            }
        }

        if self.has_foreground_running_agent() && self.background_tasks_enabled {
            lines.push(Line::from(vec!["  ".into(), "ctrl+b to background".dim()]));
        }

        lines
    }
}

impl HistoryCell for SubagentCell {
    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        let raw = if self.entries.len() == 1 {
            self.render_single(&self.entries[0])
        } else {
            self.render_group()
        };
        let wrap_width = usize::from(width.max(1));
        raw.into_iter()
            .flat_map(|line| {
                adaptive_wrap_line(
                    &line,
                    RtOptions::new(wrap_width)
                        .initial_indent("".into())
                        .subsequent_indent("    ".into()),
                )
                .into_iter()
                .map(|wrapped| line_to_static(&wrapped))
                .collect::<Vec<_>>()
            })
            .collect()
    }

    fn transcript_lines(&self, width: u16) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        let wrap_width = usize::from(width).saturating_sub(4).max(1);
        let multiple = self.entries.len() > 1;
        for (idx, entry) in self.entries.iter().enumerate() {
            if idx > 0 {
                lines.push(Line::from(""));
            }
            let bullet = self.bullet_span(
                entry.is_running(),
                entry.status == SubagentToolCallStatus::Failed,
                entry.status == SubagentToolCallStatus::Completed,
            );
            let mut header_spans = vec![
                bullet,
                " ".into(),
                sanitize_inline(&entry.header_label()).bold(),
                " · ".dim(),
            ];
            header_spans.extend(entry.status_summary_spans());
            let header_line = Line::from(header_spans);
            let wrapped_header = adaptive_wrap_line(
                &header_line,
                RtOptions::new(usize::from(width.max(1)))
                    .initial_indent("".into())
                    .subsequent_indent("  ".into()),
            );
            lines.extend(wrapped_header.iter().map(line_to_static));

            if let Some(preview) = entry
                .result_preview
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                let label = if multiple {
                    format!("{}: {preview}", sanitize_inline(&entry.header_label()))
                } else {
                    preview.to_string()
                };
                let preview_line = Line::from(label.dim());
                let wrapped = adaptive_wrap_line(
                    &preview_line,
                    RtOptions::new(wrap_width)
                        .initial_indent("".into())
                        .subsequent_indent("".into()),
                );
                lines.extend(prefix_lines(
                    wrapped.iter().map(line_to_static).collect(),
                    "  └ ".dim(),
                    "    ".into(),
                ));
            }
            if let Some(err) = entry.error.as_deref().filter(|s| !s.trim().is_empty()) {
                let err_line = Line::from(format!("Error: {err}").red());
                let wrapped = adaptive_wrap_line(
                    &err_line,
                    RtOptions::new(wrap_width)
                        .initial_indent("".into())
                        .subsequent_indent("".into()),
                );
                lines.extend(prefix_lines(
                    wrapped.iter().map(line_to_static).collect(),
                    "  └ ".dim(),
                    "    ".into(),
                ));
            }
        }
        lines
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        plain_lines(self.display_lines(u16::MAX))
    }

    fn tool_activity(&self) -> Option<ToolActivity> {
        let count = self.entries.len();
        let failed = self
            .entries
            .iter()
            .filter(|entry| entry.status == SubagentToolCallStatus::Failed)
            .count();
        (count > 0).then_some(ToolActivity {
            call_count: count,
            subagents: count,
            failed,
            ..ToolActivity::default()
        })
    }

    fn tool_group_preview_lines(&self) -> Vec<Line<'static>> {
        self.entries
            .iter()
            .map(|entry| {
                let mut spans = match entry.tool {
                    SubagentToolKind::Agent => vec![
                        "Agent".cyan(),
                        " ".into(),
                        sanitize_inline(&entry.header_label()).into(),
                    ],
                    SubagentToolKind::SendMessage => {
                        let target = if !entry.description.is_empty() {
                            entry.description.as_str()
                        } else if let Some(id) = entry.agent_id.as_deref() {
                            id
                        } else {
                            "agent"
                        };
                        vec![
                            "SendMessage".cyan(),
                            format!("({})", sanitize_inline(target)).into(),
                        ]
                    }
                    SubagentToolKind::TaskStop => {
                        let target = entry
                            .agent_id
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .or((!entry.description.is_empty())
                                .then_some(entry.description.as_str()))
                            .unwrap_or("task");
                        vec![
                            "TaskStop".cyan(),
                            format!("({})", sanitize_inline(target)).into(),
                        ]
                    }
                };
                if let Some(activity) = entry
                    .last_activity
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                {
                    spans.extend([" · ".dim(), sanitize_inline(activity).dim()]);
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
