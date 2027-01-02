//! Banner token counter animation, thinking-phase state, and progressive
//! width-gated suffix layout for [`super::StatusIndicatorWidget`].

use std::time::Duration;
use std::time::Instant;

use rand::seq::IndexedRandom;
use ratatui::text::Span;

use crate::motion::MotionMode;
use crate::width::display_width;

use super::spinner_animation::SpinnerPalette;

/// Display-only labels survive temporary removal of the row, without changing
/// the canonical status used by the terminal title and modal restoration.
#[derive(Default)]
pub(crate) struct BannerLabels {
    pub(crate) plan_step: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) fallback_title: Option<&'static str>,
}

impl BannerLabels {
    // A fallback can span several phases. Reserve specific actions for live status events.
    pub(super) const TURN_TITLES: [&'static str; 3] =
        ["Codex · Working", "Codex · Processing", "Codex · Computing"];

    pub(crate) fn for_turn(effort: Option<String>) -> Self {
        Self {
            fallback_title: Self::TURN_TITLES.choose(&mut rand::rng()).copied(),
            effort,
            plan_step: None,
        }
    }
}

/// Byte-units per estimated output token (4 UTF-8 bytes ≈ 1 token).
pub(crate) const BANNER_BYTES_PER_TOKEN: u64 = 4;

const COUNTER_STEP_INTERVAL: Duration = Duration::from_millis(50);
const COUNTER_SNAP_GAP: u64 = 2_000;

const THINKING_MIN_DISPLAY: Duration = Duration::from_secs(2);
const THOUGHT_HOLD_DURATION: Duration = Duration::from_secs(2);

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
    Active { elapsed: Duration },
    Completed { duration_secs: u64 },
}

impl ThinkingPhase {
    pub(crate) fn display_at(self, now: Instant) -> ThinkingDisplay {
        match self {
            Self::Active { started_at } => ThinkingDisplay::Active {
                elapsed: now.saturating_duration_since(started_at),
            },
            Self::Finished {
                started_at,
                ended_at,
            } => {
                let duration = ended_at.saturating_duration_since(started_at);
                let show_duration_at = started_at + THINKING_MIN_DISPLAY.max(duration);
                let clear_at = show_duration_at + THOUGHT_HOLD_DURATION;
                if now < show_duration_at {
                    ThinkingDisplay::Active {
                        elapsed: Duration::ZERO,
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
    match elapsed.as_secs() {
        0..10 => "thinking",
        10..20 => "still thinking",
        20..30 => "thinking more",
        30..45 => "thinking some more",
        _ => "deep in thought",
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BannerStatusSnapshot {
    pub(crate) mode: BannerSpinnerMode,
    pub(crate) has_active_tools: bool,
    pub(crate) yielding: bool,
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
        let Some(last) = self.last_step_at else {
            self.displayed_units = target_units;
            self.last_step_at = Some(now);
            return units_to_tokens(target_units);
        };
        if !animations_enabled || self.displayed_units.abs_diff(target_units) > COUNTER_SNAP_GAP {
            self.displayed_units = target_units;
            self.last_step_at = Some(now);
        } else {
            let steps =
                now.saturating_duration_since(last).as_millis() / COUNTER_STEP_INTERVAL.as_millis();
            // Keep the remainder when a 100ms frame advances two counter ticks.
            self.last_step_at =
                Some(last + COUNTER_STEP_INTERVAL * steps.min(u128::from(u32::MAX)) as u32);
            for _ in 0..steps {
                let gap = self.displayed_units.abs_diff(target_units);
                let increment = match gap {
                    0 => break,
                    1..70 => 3,
                    70..200 => (gap * 15).div_ceil(100).max(8),
                    _ => 50,
                }
                .min(gap);
                if target_units > self.displayed_units {
                    self.displayed_units += increment;
                } else {
                    self.displayed_units -= increment;
                }
            }
        }
        units_to_tokens(self.displayed_units)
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
    let mut scale = 1_000;
    for suffix in ["k", "m", "b", "t"] {
        let tenths = tokens.saturating_add(scale / 20) / (scale / 10);
        if tenths < 10_000 || suffix == "t" {
            return format!("{}.{}{suffix}", tenths / 10, tenths % 10);
        }
        scale *= 1000;
    }
    tokens.to_string()
}

pub(crate) fn format_banner_duration(elapsed: Duration) -> String {
    let mut seconds = elapsed.as_secs();
    if seconds >= 60 && elapsed.subsec_millis() >= 500 {
        seconds += 1;
    }
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {}s", seconds / 60, seconds % 60),
        3600..86400 => format!(
            "{}h {}m {}s",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        ),
        _ => format!(
            "{}d {}h {}m",
            seconds / 86400,
            seconds / 3600 % 24,
            seconds / 60 % 60
        ),
    }
}

/// The timer and pulse use turn time. The label uses the current reasoning burst.
pub(super) struct StatusSuffix<'a> {
    pub elapsed: Duration,
    pub timer_override: Option<String>,
    pub direction: BannerTransferDirection,
    pub tokens: u64,
    pub thinking: ThinkingDisplay,
    pub effort: Option<&'a str>,
    pub animations_enabled: bool,
}

impl StatusSuffix<'_> {
    pub(super) fn spans(self, width: usize, palette: SpinnerPalette) -> Vec<Span<'static>> {
        if self.timer_override.is_none()
            && self.tokens == 0
            && self.thinking == ThinkingDisplay::None
            && self.elapsed <= Duration::from_secs(16)
        {
            return Vec::new();
        }
        let timer = self
            .timer_override
            .unwrap_or_else(|| format_banner_duration(self.elapsed));
        // Keep two spare columns as in the reference, plus both parentheses.
        let mut remaining = width.saturating_sub(4);
        let inactive = palette.inactive();
        let thinking = match self.thinking {
            ThinkingDisplay::None => None,
            ThinkingDisplay::Active { elapsed } => {
                let label = thinking_label_for_elapsed(elapsed);
                let full = match self.effort {
                    Some(effort) => format!("{label} with {effort} effort"),
                    None => label.to_owned(),
                };
                let text = if display_width(&full) <= remaining {
                    full
                } else {
                    "thinking".to_owned()
                };
                let style = palette.thinking(
                    self.elapsed,
                    MotionMode::from_animations_enabled(self.animations_enabled),
                );
                Some(Span::styled(text, style))
            }
            ThinkingDisplay::Completed { duration_secs } => Some(Span::styled(
                format!("thought for {duration_secs}s"),
                inactive,
            )),
        };
        // Allocate space in priority order, then render timer, tokens, thinking.
        let mut fit = |part: Span<'static>| {
            let cost = display_width(&part.content);
            if cost > remaining || cost == 0 {
                return None;
            }
            remaining = remaining.saturating_sub(cost + display_width(STATUS_SEPARATOR));
            Some(part)
        };
        let thinking = thinking.and_then(&mut fit);
        let timer = fit(Span::styled(timer, inactive));
        let tokens = (self.tokens > 0)
            .then(|| {
                Span::styled(
                    format!(
                        "{} {} tokens",
                        self.direction.arrow(),
                        format_banner_tokens(self.tokens)
                    ),
                    inactive,
                )
            })
            .and_then(fit);
        let brackets = match (&timer, &tokens, &thinking) {
            (None, None, None) => return Vec::new(),
            (None, None, Some(span)) => span.style,
            _ => inactive,
        };
        let mut spans = vec![Span::styled("(", brackets)];
        for part in [timer, tokens, thinking].into_iter().flatten() {
            if spans.len() > 1 {
                spans.push(Span::styled(STATUS_SEPARATOR, inactive));
            }
            spans.push(part);
        }
        spans.push(Span::styled(")", brackets));
        spans
    }
}

#[cfg(test)]
#[path = "banner_metrics_tests.rs"]
mod tests;
