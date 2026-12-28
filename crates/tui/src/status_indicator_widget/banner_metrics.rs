//! Banner token counter animation, thinking-phase state, and progressive
//! width-gated suffix layout for [`super::StatusIndicatorWidget`].

use std::time::Duration;
use std::time::Instant;

use ratatui::style::Color;
use ratatui::style::Style;
use ratatui::style::Stylize;
use ratatui::text::Span;

use crate::width::display_width;

use super::spinner_animation::interpolate_rgb;
use super::spinner_animation::is_light_terminal_bg;
use super::spinner_animation::stdout_has_true_color;

/// Byte-units per estimated output token (4 UTF-8 bytes ≈ 1 token).
pub(crate) const BANNER_BYTES_PER_TOKEN: u64 = 4;

const COUNTER_STEP_INTERVAL: Duration = Duration::from_millis(50);
const COUNTER_MAX_STEPS_PER_FRAME: u32 = 20;

const THINKING_MIN_DISPLAY: Duration = Duration::from_secs(2);
const THOUGHT_HOLD_DURATION: Duration = Duration::from_secs(2);
const THINKING_SHIMMER_DELAY: Duration = Duration::from_secs(3);
const THINKING_SHIMMER_PERIOD_SECS: f32 = 2.0;

const THINKING_STILL_AFTER: Duration = Duration::from_secs(15);
const THINKING_MORE_AFTER: Duration = Duration::from_secs(30);
const THINKING_SOME_MORE_AFTER: Duration = Duration::from_secs(45);
const THINKING_ALMOST_DONE_AFTER: Duration = Duration::from_secs(60);

const THINKING_DARK_INACTIVE_RGB: (u8, u8, u8) = (153, 153, 153);
const THINKING_DARK_SHIMMER_RGB: (u8, u8, u8) = (185, 185, 185);
const THINKING_LIGHT_INACTIVE_RGB: (u8, u8, u8) = (120, 120, 120);
const THINKING_LIGHT_SHIMMER_RGB: (u8, u8, u8) = (88, 88, 88);

const STATUS_SEPARATOR: &str = " · ";

/// Active spinner mode matching Claude Code's `SpinnerMode` state machine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum BannerSpinnerMode {
    #[default]
    Requesting,
    Responding,
    Thinking,
    ToolInput,
    ToolUse,
    Compacting,
}

impl BannerSpinnerMode {
    pub(crate) const fn direction(self) -> BannerTransferDirection {
        match self {
            Self::Requesting => BannerTransferDirection::Sending,
            Self::Responding
            | Self::Thinking
            | Self::ToolInput
            | Self::ToolUse
            | Self::Compacting => BannerTransferDirection::Receiving,
        }
    }

    pub(crate) const fn suppresses_stall(self) -> bool {
        matches!(self, Self::Thinking | Self::ToolUse | Self::Compacting)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum BannerTransferDirection {
    #[default]
    Sending,
    Receiving,
}

impl BannerTransferDirection {
    pub(crate) const fn arrow(self) -> &'static str {
        match self {
            Self::Sending => "↑",
            Self::Receiving => "↓",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThinkingPhase {
    Active {
        started_at: Instant,
    },
    Finished {
        started_at: Instant,
        ended_at: Instant,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThinkingDisplay {
    None,
    Active {
        label: &'static str,
        elapsed: Duration,
    },
    Completed {
        duration_secs: u64,
    },
}

impl ThinkingPhase {
    pub(crate) fn display_at(self, now: Instant) -> ThinkingDisplay {
        match self {
            Self::Active { started_at } => {
                let elapsed = now.saturating_duration_since(started_at);
                ThinkingDisplay::Active {
                    label: thinking_label_for_elapsed(elapsed),
                    elapsed,
                }
            }
            Self::Finished {
                started_at,
                ended_at,
            } => {
                let duration = ended_at.saturating_duration_since(started_at);
                let show_duration_at = started_at + THINKING_MIN_DISPLAY.max(duration);
                let clear_at = show_duration_at + THOUGHT_HOLD_DURATION;
                if now < show_duration_at {
                    let elapsed = now.saturating_duration_since(started_at);
                    ThinkingDisplay::Active {
                        label: thinking_label_for_elapsed(elapsed),
                        elapsed,
                    }
                } else if now < clear_at {
                    let rounded_secs = ((duration.as_millis() + 500) / 1000) as u64;
                    ThinkingDisplay::Completed {
                        duration_secs: rounded_secs.max(1),
                    }
                } else {
                    ThinkingDisplay::None
                }
            }
        }
    }
}

fn thinking_label_for_elapsed(elapsed: Duration) -> &'static str {
    if elapsed >= THINKING_ALMOST_DONE_AFTER {
        "almost done thinking"
    } else if elapsed >= THINKING_SOME_MORE_AFTER {
        "thinking some more"
    } else if elapsed >= THINKING_MORE_AFTER {
        "thinking more"
    } else if elapsed >= THINKING_STILL_AFTER {
        "still thinking"
    } else {
        "thinking"
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BannerStatusSnapshot {
    pub(crate) mode: BannerSpinnerMode,
    pub(crate) direction: BannerTransferDirection,
    /// Monotonic turn output volume in byte-units (`tokens = round(units / 4)`).
    pub(crate) target_output_units: u64,
    /// Monotonic progress counter (tokens + SSE bytes) used to reset stall detection.
    pub(crate) progress_signal: u64,
    pub(crate) thinking: Option<ThinkingPhase>,
}

/// Smoothly advances the displayed token counter toward the target byte-units
/// on a 50ms cadence, matching Claude Code's segmented catch-up curve.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TokenCounterAnimation {
    displayed_units: u64,
    last_step_at: Option<Instant>,
}

impl TokenCounterAnimation {
    pub(crate) fn advance(
        &mut self,
        target_units: u64,
        now: Instant,
        animations_enabled: bool,
    ) -> u64 {
        if target_units == 0 {
            self.displayed_units = 0;
            self.last_step_at = None;
            return 0;
        }
        if !animations_enabled || self.displayed_units > target_units {
            self.displayed_units = target_units;
            self.last_step_at = Some(now);
            return units_to_tokens(self.displayed_units);
        }
        let steps = match self.last_step_at {
            None => 1,
            Some(last) => {
                let elapsed = now.saturating_duration_since(last);
                let count = (elapsed.as_millis() / COUNTER_STEP_INTERVAL.as_millis()) as u32;
                count.min(COUNTER_MAX_STEPS_PER_FRAME)
            }
        };
        if steps > 0 {
            for _ in 0..steps {
                let gap = target_units.saturating_sub(self.displayed_units);
                if gap == 0 {
                    break;
                }
                let increment = if gap < 70 {
                    3
                } else if gap < 200 {
                    gap.saturating_mul(15).div_ceil(100).max(8)
                } else {
                    50
                };
                self.displayed_units = self
                    .displayed_units
                    .saturating_add(increment)
                    .min(target_units);
            }
            self.last_step_at = Some(now);
        }
        units_to_tokens(self.displayed_units)
    }

    pub(crate) fn current_tokens(self, target_units: u64, animations_enabled: bool) -> u64 {
        if target_units == 0 {
            return 0;
        }
        let units = if animations_enabled {
            self.displayed_units.min(target_units)
        } else {
            target_units
        };
        units_to_tokens(units)
    }
}

pub(crate) fn units_to_tokens(units: u64) -> u64 {
    units.saturating_add(BANNER_BYTES_PER_TOKEN / 2) / BANNER_BYTES_PER_TOKEN
}

/// Format a banner token count compactly (`420`, `1.0k`, `12.3k`, `1.2m`).
pub(crate) fn format_banner_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    if tokens < 1_000_000 {
        let tenths = (tokens.saturating_add(50)) / 100;
        if tenths >= 10_000 {
            return format!("{:.1}m", tokens as f64 / 1_000_000.0);
        }
        return format!("{}.{}k", tenths / 10, tenths % 10);
    }
    let tenths_m = (tokens.saturating_add(50_000)) / 100_000;
    format!("{}.{}m", tenths_m / 10, tenths_m % 10)
}

/// Build the parenthesized status suffix spans `({elapsed}[ · {arrow} {n} tokens][ · {thinking}])`
/// with progressive width gating so narrow terminals drop lower-priority segments cleanly.
pub(crate) fn build_status_suffix_spans(
    elapsed_text: &str,
    direction: BannerTransferDirection,
    displayed_tokens: u64,
    thinking: ThinkingDisplay,
    available_width: usize,
    animations_enabled: bool,
) -> Vec<Span<'static>> {
    let sep_width = display_width(STATUS_SEPARATOR);
    // Reserve 2 columns for the surrounding `(` and `)`.
    let inner_budget = available_width.saturating_sub(2);
    let elapsed_width = display_width(elapsed_text);
    let mut remaining = inner_budget.saturating_sub(elapsed_width);

    // Priority 1 (after elapsed): thinking status (shrinking verbose labels to bare "thinking").
    let thinking_span = match thinking {
        ThinkingDisplay::None => None,
        ThinkingDisplay::Active { label, elapsed } => {
            let full_cost = sep_width + display_width(label);
            let bare_cost = sep_width + display_width("thinking");
            if remaining >= full_cost {
                remaining -= full_cost;
                Some(thinking_active_span(label, elapsed, animations_enabled))
            } else if label != "thinking" && remaining >= bare_cost {
                remaining -= bare_cost;
                Some(thinking_active_span(
                    "thinking",
                    elapsed,
                    animations_enabled,
                ))
            } else {
                None
            }
        }
        ThinkingDisplay::Completed { duration_secs } => {
            let text = format!("thought for {duration_secs}s");
            let cost = sep_width + display_width(&text);
            if remaining >= cost {
                remaining -= cost;
                Some(text.dim())
            } else {
                None
            }
        }
    };

    // Priority 2: directional arrow + turn output token count.
    let token_text = (displayed_tokens > 0).then(|| {
        format!(
            "{} {} tokens",
            direction.arrow(),
            format_banner_tokens(displayed_tokens)
        )
    });
    let show_tokens = token_text
        .as_ref()
        .is_some_and(|text| remaining >= sep_width + display_width(text));

    let mut spans = Vec::with_capacity(7);
    spans.push(format!("({elapsed_text}").dim());
    if show_tokens && let Some(text) = token_text {
        spans.push(STATUS_SEPARATOR.dim());
        spans.push(text.dim());
    }
    if let Some(thinking_span) = thinking_span {
        spans.push(STATUS_SEPARATOR.dim());
        spans.push(thinking_span);
    }
    spans.push(")".dim());
    spans
}

fn thinking_active_span(
    label: &'static str,
    elapsed: Duration,
    animations_enabled: bool,
) -> Span<'static> {
    if !animations_enabled || elapsed < THINKING_SHIMMER_DELAY {
        return label.dim();
    }
    let phase_secs = elapsed.saturating_sub(THINKING_SHIMMER_DELAY).as_secs_f32();
    let opacity =
        ((phase_secs * std::f32::consts::TAU / THINKING_SHIMMER_PERIOD_SECS).sin() + 1.0) * 0.5;
    if stdout_has_true_color() {
        let (low, high) = if is_light_terminal_bg() {
            (THINKING_LIGHT_INACTIVE_RGB, THINKING_LIGHT_SHIMMER_RGB)
        } else {
            (THINKING_DARK_INACTIVE_RGB, THINKING_DARK_SHIMMER_RGB)
        };
        let (r, g, b) = interpolate_rgb(low, high, opacity);
        #[allow(clippy::disallowed_methods)]
        {
            Span::styled(label, Style::default().fg(Color::Rgb(r, g, b)))
        }
    } else if opacity > 0.5 {
        Span::from(label)
    } else {
        label.dim()
    }
}

#[cfg(test)]
#[path = "banner_metrics_tests.rs"]
mod tests;
