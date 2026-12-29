//! Two-line footer layout and background-task status presentation.
//!
//! Aligns the bottom composer footer with a two-row layout while preserving
//! Codex's visual styling:
//! - Row 1: configurable statusline telemetry (`model · dir · thread · context`)
//!   and optional active-agent label.
//! - Row 2: active permission/collaboration mode badge, live foreground
//!   backgrounding (`ctrl+b to background`) and running background terminal
//!   status (`1 background terminal · /ps · esc to stop`), plus contextual
//!   action hints (`← for agents`, `tab to queue message`, `? for shortcuts`).

use std::time::Instant;

use crossterm::event::KeyCode;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;

use super::footer::CollaborationModeIndicator;
use super::footer::FooterMode;
use super::footer::FooterProps;
use crate::key_hint;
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
    /// Earliest time to offer Ctrl+B for an active foreground task.
    pub(crate) background_hint_at: Option<Instant>,
}

impl BackgroundTasksFooterState {
    pub(crate) fn total_background_count(self) -> usize {
        self.background_terminal_count + self.background_agent_count + self.background_mcp_count
    }

    fn show_background_hint(self) -> bool {
        self.background_hint_at
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    pub(crate) fn is_empty(self) -> bool {
        self.total_background_count() == 0 && !self.show_background_hint()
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
}

/// Result of laying out the Row 2 left bar against an optional right-side indicator.
pub(crate) struct ActionRowLayout {
    pub(crate) left: Line<'static>,
    pub(crate) show_right: bool,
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
    show_cycle_hint: bool,
    show_ps_hint: bool,
    show_stop_hint: bool,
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
    if let Some(max_left) = max_left_for_right
        && let Some(line) = try_fit_action_row(props, params, max_left)
    {
        return ActionRowLayout {
            left: line,
            show_right: true,
        };
    }

    ActionRowLayout {
        left: build_action_row_left(props, params, available_width),
        show_right: false,
    }
}

/// Builds the Row 2 left-side action bar, progressively compacting optional
/// hints so mode and background-task status remain visible on narrow terminals.
pub(crate) fn build_action_row_left(
    props: &FooterProps,
    params: ActionRowLayoutParams,
    max_width: usize,
) -> Line<'static> {
    if let Some(line) = try_fit_action_row(props, params, max_width) {
        return line;
    }

    let badge = effective_badge(props, params.collaboration_mode_indicator);
    let minimal = render_action_row_candidate(
        props,
        badge.as_ref(),
        ActionRowOptions {
            show_cycle_hint: false,
            show_ps_hint: false,
            show_stop_hint: false,
            show_agents_hint: false,
            show_shortcuts_hint: false,
            queue_mode: QueueHintMode::None,
        },
    );
    truncate_line_with_ellipsis_if_overflow(minimal, max_width)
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
) -> Option<Line<'static>> {
    let badge = effective_badge(props, params.collaboration_mode_indicator);
    let bg = props.background_tasks;
    let primary_item_count = usize::from(badge.is_some())
        + usize::from(bg.total_background_count() > 0)
        + usize::from(bg.show_background_hint());

    // Mirror Claude Code: hide the `(shift+tab to cycle)` parenthetical once
    // two or more primary items share the row so background task status stays clear.
    let allow_cycle_hint = params.show_cycle_hint && primary_item_count < 2;
    let base_queue_mode = if params.show_queue_hint {
        QueueHintMode::Full
    } else {
        QueueHintMode::None
    };
    let allow_agents_hint = props.mode == FooterMode::ComposerEmpty
        && !props.is_task_running
        && props.key_hints.agents.is_some();
    let allow_shortcuts_hint = !params.two_line_active
        && params.show_shortcuts_hint
        && bg.is_empty()
        && props.key_hints.toggle_shortcuts.is_some();

    let candidates = [
        ActionRowOptions {
            show_cycle_hint: allow_cycle_hint,
            show_ps_hint: true,
            show_stop_hint: true,
            show_agents_hint: allow_agents_hint,
            show_shortcuts_hint: allow_shortcuts_hint,
            queue_mode: base_queue_mode,
        },
        ActionRowOptions {
            show_cycle_hint: false,
            show_ps_hint: true,
            show_stop_hint: true,
            show_agents_hint: allow_agents_hint,
            show_shortcuts_hint: allow_shortcuts_hint,
            queue_mode: base_queue_mode,
        },
        ActionRowOptions {
            show_cycle_hint: false,
            show_ps_hint: false,
            show_stop_hint: true,
            show_agents_hint: allow_agents_hint,
            show_shortcuts_hint: false,
            queue_mode: if params.show_queue_hint {
                QueueHintMode::Short
            } else {
                QueueHintMode::None
            },
        },
        ActionRowOptions {
            show_cycle_hint: false,
            show_ps_hint: false,
            show_stop_hint: false,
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
        if max_width == 0 || line.width() <= max_width {
            return Some(line);
        }
    }
    None
}

fn render_action_row_candidate(
    props: &FooterProps,
    badge: Option<&PermissionModeBadge>,
    options: ActionRowOptions,
) -> Line<'static> {
    let mut segments: Vec<Vec<Span<'static>>> = Vec::new();

    if let Some(badge) = badge {
        segments.push(badge.styled_spans(options.show_cycle_hint));
    }

    if props.background_tasks.show_background_hint() {
        segments.push(vec![
            key_hint::ctrl(KeyCode::Char('b')).into(),
            " to background".dim(),
        ]);
    }

    let term_count = props.background_tasks.background_terminal_count;
    let agent_count = props.background_tasks.background_agent_count;
    let mcp_count = props.background_tasks.background_mcp_count;
    let total_bg = term_count + agent_count + mcp_count;
    let active_kinds =
        usize::from(term_count > 0) + usize::from(agent_count > 0) + usize::from(mcp_count > 0);
    let manage_key: Span<'static> = if props.mode == FooterMode::ComposerHasDraft {
        key_hint::shift(KeyCode::Down).into()
    } else {
        key_hint::plain(KeyCode::Down).into()
    };
    if active_kinds > 1 {
        let mut parts = Vec::new();
        if term_count > 0 {
            let noun = if term_count == 1 { "shell" } else { "shells" };
            parts.push(format!("{term_count} {noun}"));
        }
        if agent_count > 0 {
            let noun = if agent_count == 1 { "agent" } else { "agents" };
            parts.push(format!("{agent_count} {noun}"));
        }
        if mcp_count > 0 {
            parts.push(format!("{mcp_count} MCP"));
        }
        segments.push(vec![
            Span::from(format!(
                "{total_bg} background tasks ({})",
                parts.join(", ")
            ))
            .cyan(),
        ]);
        if options.show_ps_hint {
            segments.push(vec![manage_key, " to manage".dim()]);
        }
    } else if agent_count > 0 {
        let label = if agent_count == 1 {
            "1 local agent".to_string()
        } else {
            format!("{agent_count} local agents")
        };
        segments.push(vec![Span::from(label).cyan()]);
        if options.show_ps_hint {
            segments.push(vec![manage_key, " to manage".dim()]);
        }
    } else if mcp_count > 0 {
        let label = if mcp_count == 1 {
            "1 MCP task".to_string()
        } else {
            format!("{mcp_count} MCP tasks")
        };
        segments.push(vec![Span::from(label).cyan()]);
        if options.show_ps_hint {
            segments.push(vec![manage_key, " to manage".dim()]);
        }
    } else if term_count > 0 {
        let label = if term_count == 1 {
            "1 background terminal".to_string()
        } else {
            format!("{term_count} background terminals")
        };
        segments.push(vec![Span::from(label).cyan()]);
        if options.show_ps_hint {
            segments.push(vec![manage_key, " to manage".dim()]);
        }
        if options.show_stop_hint && !props.is_task_running {
            segments.push(vec![key_hint::plain(KeyCode::Esc).into(), " to stop".dim()]);
        }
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
    for (idx, spans) in segments.into_iter().enumerate() {
        if idx > 0 {
            line.push_span(" · ".dim());
        }
        line.extend(spans);
    }
    line
}

#[cfg(test)]
#[path = "../../test/bottom_pane/footer_two_line_tests.rs"]
mod tests;
