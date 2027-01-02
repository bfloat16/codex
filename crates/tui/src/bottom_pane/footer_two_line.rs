//! Two-line footer layout and background-task status presentation.
//!
//! Aligns the bottom composer footer with a two-row layout while preserving
//! Codex's visual styling:
//! - Row 1: configurable statusline telemetry (`model · dir · thread · context`)
//!   and optional active-agent label.
//! - Row 2: active permission/collaboration mode badge, live foreground
//!   backgrounding (`ctrl+b to background`) and running background terminal
//!   status (`1 background shell (↓ to manage)`), plus contextual
//!   action hints (`← for agents`, `tab to queue message`, `? for shortcuts`).

use std::time::Instant;

use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;

use super::footer::CollaborationModeIndicator;
use super::footer::FooterMode;
use super::footer::FooterProps;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;

const MODE_CYCLE_HINT: &str = "shift+tab to cycle";

/// Returns `true` when `CODEX_DISABLE_BACKGROUND_TASKS` is set to a truthy value.
pub(crate) fn is_background_tasks_disabled() -> bool {
    std::env::var("CODEX_DISABLE_BACKGROUND_TASKS")
        .ok()
        .is_some_and(|raw| {
            matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
}

/// Runtime background-task presentation state surfaced in the composer footer.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct BackgroundTasksFooterState {
    /// Live background unified_exec terminals (excluding foreground commands
    /// still blocking the active tool call).
    pub(crate) background_terminal_count: usize,
    /// Live background subagents running in this session.
    pub(crate) background_agent_count: usize,
    /// Live background MCP tool call tasks running in this session.
    pub(crate) background_mcp_count: usize,
    pub(crate) background_workflow_count: usize,
    /// Terminal and MCP monitors have their own label and are counted only here.
    pub(crate) background_monitor_count: usize,
    pub(crate) latest_task_end_ms: Option<i64>,
    /// The inline agent list already identifies the agents managed with Down.
    pub(crate) agent_panel_visible: bool,
    /// Earliest time to offer Ctrl+B for an active foreground task.
    pub(crate) background_hint_at: Option<Instant>,
}

impl BackgroundTasksFooterState {
    pub(crate) fn total_background_count(self) -> usize {
        self.background_terminal_count
            + self.background_agent_count
            + self.background_mcp_count
            + self.background_workflow_count
            + self.background_monitor_count
    }

    // Let the user reopen a recent completion without permanently taking
    // Shift+Down away from the reasoning shortcut.
    pub(super) fn has_recent_tasks(self) -> bool {
        self.latest_task_end_ms.is_some_and(|end| {
            chrono::Utc::now().timestamp_millis().saturating_sub(end)
                < super::agent_panel::KEEP_FINISHED_MS
        })
    }

    pub(super) fn has_tasks(self) -> bool {
        self.total_background_count() > 0 || self.has_recent_tasks()
    }

    fn show_background_hint(self) -> bool {
        self.background_hint_at
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    pub(crate) fn is_empty(self) -> bool {
        !self.agent_panel_visible && !self.has_tasks() && !self.show_background_hint()
    }
}

/// Active permission/collaboration mode shown at the start of footer Row 2.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PermissionModeBadge {
    Plan,
    FullAccess,
    Manual,
    AskForApproval,
    ApprovalForMe,
    ReadOnly,
    Workspace,
    Custom(String),
}

impl PermissionModeBadge {
    pub(crate) fn from_label(label: &str) -> Self {
        match label.trim() {
            "Plan Mode" | "Plan mode" => Self::Plan,
            "Full Access" => Self::FullAccess,
            "Manual Mode" | "Manual mode" => Self::Manual,
            "Ask For Approval" => Self::AskForApproval,
            "Approval For Me" => Self::ApprovalForMe,
            "Read Only" => Self::ReadOnly,
            "Workspace" => Self::Workspace,
            other => Self::Custom(other.to_string()),
        }
    }

    pub(crate) fn styled_spans(&self, show_cycle_hint: bool) -> Vec<Span<'static>> {
        let primary = match self {
            Self::Plan => "⏵ Plan mode".magenta(),
            Self::FullAccess => "⏵⏵ Full Access".light_red(),
            Self::Manual => "⏵ Manual Mode".light_magenta(),
            Self::AskForApproval => "⏵ Ask For Approval".light_magenta(),
            Self::ApprovalForMe => "⏵ Approval For Me".cyan(),
            Self::ReadOnly => "Read Only".dim(),
            Self::Workspace => "⏵ Workspace".cyan(),
            Self::Custom(name) => Span::from(name.clone()).cyan(),
        };
        let mut spans = vec![primary];
        if show_cycle_hint {
            spans.push(format!(" ({MODE_CYCLE_HINT})").dim());
        }
        spans
    }
}

/// Layout options for building the Row 2 action bar.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ActionRowLayoutParams {
    pub(crate) collaboration_mode_indicator: Option<CollaborationModeIndicator>,
    pub(crate) show_cycle_hint: bool,
    pub(crate) show_shortcuts_hint: bool,
    pub(crate) show_queue_hint: bool,
    pub(crate) two_line_active: bool,
    pub(super) tasks_focused: bool,
}

/// Result of laying out the Row 2 left bar against an optional right-side indicator.
pub(crate) struct ActionRowLayout {
    pub(crate) left: Line<'static>,
    pub(crate) show_right: bool,
    pub(super) task_columns: Option<std::ops::Range<usize>>,
}

/// Returns the Row 1 status-line content (telemetry + optional active agent label).
pub(crate) fn status_line_row(props: &FooterProps) -> Option<Line<'static>> {
    if !matches!(
        props.mode,
        FooterMode::ComposerEmpty | FooterMode::ComposerHasDraft | FooterMode::QuitShortcutReminder
    ) {
        return None;
    }

    let mut line = if props.status_line_enabled {
        props.status_line_value.clone()
    } else {
        None
    };

    if let Some(active_agent_label) = props.active_agent_label.as_ref() {
        if let Some(existing) = line.as_mut() {
            existing.spans.push(" · ".dim());
            existing.spans.push(active_agent_label.clone().dim());
        } else {
            line = Some(Line::from(active_agent_label.clone()).dim());
        }
    }

    line
}

/// Whether the composer should render the two-line footer (Row 1 statusline, Row 2 action bar).
pub(crate) fn uses_two_line_footer(props: &FooterProps) -> bool {
    props.status_line_enabled
        && matches!(
            props.mode,
            FooterMode::ComposerEmpty
                | FooterMode::ComposerHasDraft
                | FooterMode::QuitShortcutReminder
        )
        && status_line_row(props).is_some()
}

#[derive(Clone, Copy, Debug)]
struct ActionRowOptions {
    tasks_focused: bool,
    show_cycle_hint: bool,
    show_manage_hint: bool,
    show_agents_hint: bool,
    show_shortcuts_hint: bool,
    queue_mode: QueueHintMode,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum QueueHintMode {
    None,
    Full,
    Short,
}

/// Lays out the Row 2 left action bar together with a right-side indicator.
///
/// Primary left items (mode badge + background task status / `ctrl+b` hint /
/// queue hint) always take precedence over right-side indicators so narrowing
/// the terminal drops the right side smoothly instead of truncating the left
/// side down to `"…"` before jumping back.
pub(crate) fn layout_action_row_with_right(
    props: &FooterProps,
    params: ActionRowLayoutParams,
    available_width: usize,
    max_left_for_right: Option<usize>,
) -> ActionRowLayout {
    if !params.tasks_focused
        && let Some(max_left) = max_left_for_right
        && let Some(mut layout) = try_fit_action_row(props, params, max_left)
    {
        layout.show_right = true;
        return layout;
    }
    if let Some(layout) = try_fit_action_row(props, params, available_width) {
        return layout;
    }

    let badge = effective_badge(props, params.collaboration_mode_indicator);
    // The hit area is highlighted independently, so drop the pointer before
    // sacrificing either the permission label or the count on narrow screens.
    let compact = ActionRowOptions {
        tasks_focused: false,
        show_cycle_hint: false,
        show_manage_hint: false,
        show_agents_hint: false,
        show_shortcuts_hint: false,
        queue_mode: QueueHintMode::None,
    };
    let mut minimal = render_action_row_candidate(props, badge.as_ref(), compact);
    if params.tasks_focused
        && let Some(columns) = &minimal.task_columns
        && columns.start + 3 > available_width
    {
        // Even the count would be clipped. Keep the selected target visible.
        minimal = render_action_row_candidate(props, None, compact);
    }
    if let Some(columns) = minimal.task_columns.as_mut() {
        columns.end = columns.end.min(available_width);
    }
    minimal.left = truncate_line_with_ellipsis_if_overflow(minimal.left, available_width);
    minimal
}

fn effective_badge(
    props: &FooterProps,
    collaboration_mode_indicator: Option<CollaborationModeIndicator>,
) -> Option<PermissionModeBadge> {
    match collaboration_mode_indicator {
        Some(CollaborationModeIndicator::Plan) => Some(PermissionModeBadge::Plan),
        None => props.permission_mode_badge.clone(),
    }
}

fn try_fit_action_row(
    props: &FooterProps,
    params: ActionRowLayoutParams,
    max_width: usize,
) -> Option<ActionRowLayout> {
    let badge = effective_badge(props, params.collaboration_mode_indicator);
    let bg = props.background_tasks;
    let primary_item_count = usize::from(badge.is_some())
        + usize::from(bg.has_tasks() || bg.agent_panel_visible)
        + usize::from(bg.show_background_hint());

    // Mirror Claude Code: hide the `(shift+tab to cycle)` parenthetical once
    // two or more primary items share the row so background task status stays clear.
    let allow_cycle_hint = params.show_cycle_hint && primary_item_count < 2;
    let base_queue_mode = if params.show_queue_hint {
        QueueHintMode::Full
    } else {
        QueueHintMode::None
    };
    let allow_agents_hint = bg.is_empty()
        && props.mode == FooterMode::ComposerEmpty
        && !props.is_task_running
        && props.key_hints.agents.is_some();
    let allow_shortcuts_hint = !params.two_line_active
        && params.show_shortcuts_hint
        && bg.is_empty()
        && props.key_hints.toggle_shortcuts.is_some();

    let candidates = [
        ActionRowOptions {
            tasks_focused: params.tasks_focused,
            show_cycle_hint: allow_cycle_hint,
            show_manage_hint: true,
            show_agents_hint: allow_agents_hint,
            show_shortcuts_hint: allow_shortcuts_hint,
            queue_mode: base_queue_mode,
        },
        ActionRowOptions {
            tasks_focused: params.tasks_focused,
            show_cycle_hint: false,
            show_manage_hint: true,
            show_agents_hint: allow_agents_hint,
            show_shortcuts_hint: allow_shortcuts_hint,
            queue_mode: base_queue_mode,
        },
        ActionRowOptions {
            tasks_focused: params.tasks_focused,
            show_cycle_hint: false,
            show_manage_hint: false,
            show_agents_hint: allow_agents_hint,
            show_shortcuts_hint: false,
            queue_mode: if params.show_queue_hint {
                QueueHintMode::Short
            } else {
                QueueHintMode::None
            },
        },
        ActionRowOptions {
            tasks_focused: params.tasks_focused,
            show_cycle_hint: false,
            show_manage_hint: false,
            show_agents_hint: false,
            show_shortcuts_hint: false,
            queue_mode: if params.show_queue_hint {
                QueueHintMode::Short
            } else {
                QueueHintMode::None
            },
        },
    ];

    for options in candidates {
        let line = render_action_row_candidate(props, badge.as_ref(), options);
        if line.left.width() <= max_width {
            return Some(line);
        }
    }
    None
}

fn render_action_row_candidate(
    props: &FooterProps,
    badge: Option<&PermissionModeBadge>,
    options: ActionRowOptions,
) -> ActionRowLayout {
    let mut segments: Vec<Vec<Span<'static>>> = Vec::new();

    if let Some(badge) = badge {
        segments.push(badge.styled_spans(options.show_cycle_hint));
    }

    let bg = props.background_tasks;
    let count = bg.total_background_count();
    let mut task_index = None;
    if bg.has_tasks() {
        let label = if count == 0 {
            "Recent tasks".to_string()
        } else {
            let kind = if bg.background_terminal_count == count {
                "shell"
            } else if bg.background_agent_count == count {
                "agent"
            } else if bg.background_monitor_count == count {
                "monitor"
            } else if bg.background_workflow_count == count {
                "workflow"
            } else if bg.background_mcp_count == count {
                "MCP task"
            } else {
                "task"
            };
            let plural = if count == 1 { "" } else { "s" };
            format!("{count} background {kind}{plural}")
        };
        let mut task = if options.tasks_focused {
            vec![format!("❯ {label}").cyan().bold()]
        } else {
            vec![label.cyan()]
        };
        if options.show_manage_hint {
            let key = if options.tasks_focused {
                "Enter"
            } else if props.mode == FooterMode::ComposerHasDraft {
                "shift+↓"
            } else {
                "↓"
            };
            task.push(format!(" ({key} to manage)").dim());
        }
        task_index = Some(segments.len());
        segments.push(task);
    } else if bg.agent_panel_visible && options.show_manage_hint {
        segments.push(vec!["↓ to manage".dim()]);
    }

    if props.background_tasks.show_background_hint() {
        segments.push(vec!["ctrl+b".into(), " to background".dim()]);
    }

    match options.queue_mode {
        QueueHintMode::Full => {
            if let Some(key) = props.key_hints.queue {
                segments.push(vec![key.into(), " to queue message".dim()]);
            }
        }
        QueueHintMode::Short => {
            if let Some(key) = props.key_hints.queue {
                segments.push(vec![key.into(), " to queue".dim()]);
            }
        }
        QueueHintMode::None => {}
    }

    if options.show_agents_hint
        && let Some(key) = props.key_hints.agents
    {
        segments.push(vec![key.into(), " for agents".dim()]);
    }

    if (options.show_shortcuts_hint
        || (segments.is_empty()
            && props.mode == FooterMode::ComposerEmpty
            && !props.is_task_running))
        && let Some(key) = props.key_hints.toggle_shortcuts
    {
        segments.push(vec![key.into(), " for shortcuts".dim()]);
    }

    let mut line = Line::from("");
    let mut task_columns = None;
    for (idx, spans) in segments.into_iter().enumerate() {
        if idx > 0 {
            line.push_span(" · ".dim());
        }
        let start = line.width();
        line.extend(spans);
        if task_index == Some(idx) {
            task_columns = Some(start..line.width());
        }
    }
    ActionRowLayout {
        left: line,
        show_right: false,
        task_columns,
    }
}
