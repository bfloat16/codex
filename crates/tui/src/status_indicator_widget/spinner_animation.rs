//! Claude Code-aligned spinner glyph frames, directional shimmer, tool-use
//! breathing flash, system-blue compaction palette, and stall-to-red animation.

use std::time::Duration;

use codex_terminal_detection::TerminalName;
use codex_terminal_detection::terminal_info;
use ratatui::style::Color;
use ratatui::style::Style;
use ratatui::style::Stylize;
use ratatui::text::Span;
use unicode_segmentation::UnicodeSegmentation;

use crate::color::is_light;
use crate::motion::MotionMode;
use crate::terminal_palette::StdoutColorLevel;
use crate::terminal_palette::best_color_for_level;
use crate::width::display_width;

use super::banner_metrics::BannerSpinnerMode;

const SPINNER_BASE_FRAMES: &[char] = &['·', '✢', '*', '✶', '✻', '✽'];
const GHOSTTY_FRAMES: &[char] = &['·', '✢', '✳', '✶', '✻', '✻'];
const REQUESTING_GLIMMER_SPEED_MS: u128 = 50;
const RECEIVING_GLIMMER_SPEED_MS: u128 = 200;
const GLIMMER_PADDING: isize = 10;

const FADE_DELAY: Duration = Duration::from_secs(10);
const FADE_SECS: f32 = 10.0;
const SMOOTH_STEP_MS: u128 = 50;

/// Claude Code coral-orange spinner colors (`theme.ts`: `claude` / `claudeShimmer`).
pub(crate) const CLAUDE_BASE_RGB: (u8, u8, u8) = (215, 119, 87);
const DARK_SHIMMER_RGB: (u8, u8, u8) = (235, 159, 127);
const LIGHT_SHIMMER_RGB: (u8, u8, u8) = (245, 149, 117);

/// Claude Code system-spinner blue colors (`claudeBlue_FOR_SYSTEM_SPINNER`).
const COMPACT_DARK_BASE_RGB: (u8, u8, u8) = (147, 165, 255);
const COMPACT_DARK_SHIMMER_RGB: (u8, u8, u8) = (177, 195, 255);
const COMPACT_LIGHT_BASE_RGB: (u8, u8, u8) = (87, 105, 247);
const COMPACT_LIGHT_SHIMMER_RGB: (u8, u8, u8) = (117, 135, 255);

/// Color transitions in the spinner use eight equal steps per channel range.
fn quantize(value: f32) -> f32 {
    (value * 8.0).round() / 8.0
}

fn pulse(elapsed: Duration) -> f32 {
    let phase = (elapsed.as_millis() % 2000) as f64 / 1000.0;
    quantize(((phase * std::f64::consts::PI).sin() * 0.5 + 0.5) as f32)
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SpinnerPalette {
    level: StdoutColorLevel,
    light: bool,
    pub(super) thinking_intensity: f32,
    pub(crate) base_rgb: (u8, u8, u8),
    pub(crate) shimmer_rgb: (u8, u8, u8),
    pub(crate) base_ansi: Color,
    pub(crate) shimmer_ansi: Color,
}

impl SpinnerPalette {
    pub(super) fn for_mode(
        mode: BannerSpinnerMode,
        level: StdoutColorLevel,
        background: Option<(u8, u8, u8)>,
    ) -> Self {
        let light = background.is_some_and(is_light);
        match mode {
            BannerSpinnerMode::Compacting => {
                if light {
                    Self {
                        level,
                        light,
                        thinking_intensity: 0.0,
                        base_rgb: COMPACT_LIGHT_BASE_RGB,
                        shimmer_rgb: COMPACT_LIGHT_SHIMMER_RGB,
                        base_ansi: Color::Blue,
                        shimmer_ansi: Color::LightBlue,
                    }
                } else {
                    Self {
                        level,
                        light,
                        thinking_intensity: 0.0,
                        base_rgb: COMPACT_DARK_BASE_RGB,
                        shimmer_rgb: COMPACT_DARK_SHIMMER_RGB,
                        base_ansi: Color::LightBlue,
                        shimmer_ansi: Color::LightBlue,
                    }
                }
            }
            BannerSpinnerMode::Requesting
            | BannerSpinnerMode::Responding
            | BannerSpinnerMode::Thinking
            | BannerSpinnerMode::ToolInput
            | BannerSpinnerMode::ToolUse => Self {
                level,
                light,
                thinking_intensity: 0.0,
                base_rgb: CLAUDE_BASE_RGB,
                shimmer_rgb: if light {
                    LIGHT_SHIMMER_RGB
                } else {
                    DARK_SHIMMER_RGB
                },
                base_ansi: Color::LightRed,
                shimmer_ansi: Color::LightYellow,
            },
        }
    }

    fn style(self, rgb: (u8, u8, u8), ansi: Color) -> Style {
        let color = match self.level {
            StdoutColorLevel::TrueColor | StdoutColorLevel::Ansi256 => {
                best_color_for_level(rgb, self.level)
            }
            StdoutColorLevel::Ansi16 | StdoutColorLevel::Unknown => ansi,
        };
        Style::default().fg(color)
    }

    pub(super) fn inactive(self) -> Style {
        if self.light {
            self.style((102, 102, 102), Color::DarkGray)
        } else {
            self.style((153, 153, 153), Color::Gray)
        }
    }

    pub(super) fn thinking(self, elapsed: Duration, motion: MotionMode) -> Style {
        let (warning, ansi) = crate::style::warning_colors(self.light);
        if motion == MotionMode::Reduced {
            return if self.thinking_intensity > 0.0 {
                self.style(warning, ansi)
            } else {
                self.inactive()
            };
        }
        if matches!(
            self.level,
            StdoutColorLevel::Ansi16 | StdoutColorLevel::Unknown
        ) {
            return if self.thinking_intensity > 0.5 {
                Style::default().fg(ansi)
            } else {
                self.inactive()
            };
        }
        let glow = elapsed
            .checked_sub(Duration::from_secs(3))
            .map_or(0.0, pulse);
        let gray = if self.light { 102 } else { 153 } + (40.0 * glow) as u8;
        self.style(
            interpolate_rgb(
                (gray, gray, gray),
                warning,
                quantize(self.thinking_intensity),
            ),
            ansi,
        )
    }

    pub(super) fn base(self, stalled: f32) -> Style {
        let (target, ansi, amount) = if stalled > 0.0 {
            if self.light {
                ((171, 43, 63), Color::Red, stalled)
            } else {
                ((255, 107, 128), Color::LightRed, stalled)
            }
        } else {
            let (warning, ansi) = crate::style::warning_colors(self.light);
            (warning, ansi, self.thinking_intensity)
        };
        self.style(
            interpolate_rgb(self.base_rgb, target, quantize(amount)),
            if amount > 0.5 { ansi } else { self.base_ansi },
        )
    }
}

pub(crate) fn interpolate_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let lerp = |c1: u8, c2: u8| -> u8 {
        (f32::from(c1) + (f32::from(c2) - f32::from(c1)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    (lerp(a.0, b.0), lerp(a.1, b.1), lerp(a.2, b.2))
}

/// Returns the ping-pong star spinner frame at `elapsed`.
pub(crate) fn spinner_frame_char(elapsed: Duration, terminal: TerminalName) -> char {
    let frames = if terminal == TerminalName::Ghostty {
        GHOSTTY_FRAMES
    } else {
        SPINNER_BASE_FRAMES
    };
    let phase = (elapsed.as_millis() % 2000) as f64 * std::f64::consts::PI / 1000.0;
    let position = (1.0 - phase.cos()) * 0.5;
    frames[(position * (frames.len() - 1) as f64).round() as usize]
}

pub(super) fn render_spinner_glyph(
    elapsed: Duration,
    palette: SpinnerPalette,
    stalled_intensity: f32,
    motion: MotionMode,
) -> Span<'static> {
    let glyph = match motion {
        MotionMode::Animated => Span::styled(
            spinner_frame_char(elapsed, terminal_info().name).to_string(),
            palette.base(stalled_intensity),
        ),
        MotionMode::Reduced => {
            let style = if palette.thinking_intensity > 0.0 {
                let (warning, ansi) = crate::style::warning_colors(palette.light);
                palette.style(warning, ansi)
            } else {
                palette.style(palette.base_rgb, palette.base_ansi)
            };
            Span::styled("●", style)
        }
    };
    if stalled_intensity == 0.0 && palette.thinking_intensity >= 0.5 {
        glyph.bold()
    } else {
        glyph
    }
}

/// Render the status header verb using Claude Code's mode-aware animation:
/// - long reasoning or a stalled request: a uniform amber or error tint, no shimmer
/// - `ToolUse`: 2s sine-wave breathing flash between `base` and `shimmer`
/// - `Requesting`: 50ms/step left-to-right 3-column shimmer band
/// - `Responding` / `Thinking` / `ToolInput` / `Compacting`: 200ms/step right-to-left band
pub(crate) fn render_glimmer_header(
    header: &str,
    elapsed: Duration,
    mode: BannerSpinnerMode,
    stalled_intensity: f32,
    palette: SpinnerPalette,
) -> Vec<Span<'static>> {
    if header.is_empty() {
        return Vec::new();
    }
    if stalled_intensity > 0.0 || palette.thinking_intensity > 0.0 {
        return vec![Span::styled(
            header.to_string(),
            palette.base(stalled_intensity),
        )];
    }

    if mode == BannerSpinnerMode::ToolUse {
        let flash_opacity = pulse(elapsed);
        let rgb = interpolate_rgb(palette.base_rgb, palette.shimmer_rgb, flash_opacity);
        let ansi = if flash_opacity > 0.5 {
            palette.shimmer_ansi
        } else {
            palette.base_ansi
        };
        return vec![Span::styled(header.to_string(), palette.style(rgb, ansi))];
    }

    let message_width = display_width(header) as isize;
    let glimmer_index = compute_glimmer_index(elapsed, mode, message_width);
    let shimmer_start = glimmer_index - 1;
    let shimmer_end = glimmer_index + 1;

    let base_style = palette.base(/*stalled*/ 0.0);
    if shimmer_start >= message_width || shimmer_end < 0 {
        return vec![Span::styled(header.to_string(), base_style)];
    }

    let shimmer_style = palette.style(palette.shimmer_rgb, palette.shimmer_ansi);
    let clamped_start = shimmer_start.max(0);
    let mut col_pos: isize = 0;
    let mut before = String::new();
    let mut shim = String::new();
    let mut after = String::new();
    for grapheme in header.graphemes(/*is_extended*/ true) {
        let width = display_width(grapheme) as isize;
        if col_pos + width <= clamped_start {
            before.push_str(grapheme);
        } else if col_pos > shimmer_end {
            after.push_str(grapheme);
        } else {
            shim.push_str(grapheme);
        }
        col_pos += width;
    }

    let mut spans = Vec::with_capacity(3);
    if !before.is_empty() {
        spans.push(Span::styled(before, base_style));
    }
    if !shim.is_empty() {
        spans.push(Span::styled(shim, shimmer_style));
    }
    if !after.is_empty() {
        spans.push(Span::styled(after, base_style));
    }
    spans
}

pub(crate) fn compute_glimmer_index(
    elapsed: Duration,
    mode: BannerSpinnerMode,
    message_width: isize,
) -> isize {
    let speed_ms = if mode == BannerSpinnerMode::Requesting {
        REQUESTING_GLIMMER_SPEED_MS
    } else {
        RECEIVING_GLIMMER_SPEED_MS
    };
    let cycle_len = (message_width + GLIMMER_PADDING * 2).max(1) as u128;
    let cycle_pos = ((elapsed.as_millis() / speed_ms) % cycle_len) as isize;
    if mode == BannerSpinnerMode::Requesting {
        cycle_pos - GLIMMER_PADDING
    } else {
        (message_width + GLIMMER_PADDING) - cycle_pos
    }
}

/// Shared 10–20 second ramp for long reasoning and stalled streams. Each
/// animation has its own clock origin and resets independently.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Fade {
    value: f32,
    last_step: Duration,
}

impl Fade {
    pub(super) fn advance(&mut self, now: Duration, elapsed: Duration, motion: MotionMode) -> f32 {
        let target = (elapsed.saturating_sub(FADE_DELAY).as_secs_f32() / FADE_SECS).min(1.0);
        if motion == MotionMode::Reduced || (target == 0.0 && self.value == 0.0) {
            self.value = target;
            self.last_step = now;
        } else {
            let steps = now.saturating_sub(self.last_step).as_millis() / SMOOTH_STEP_MS;
            if steps > 0 {
                // Even a full-range change converges to within 0.01 in 44 steps.
                for _ in 0..steps.min(45) {
                    let diff = target - self.value;
                    if diff.abs() < 0.01 {
                        self.value = target;
                        break;
                    }
                    self.value += diff * 0.1;
                }
                self.last_step = now;
            }
        }
        self.value
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct StallAnimationState {
    last_progress_value: u64,
    last_progress_at: Option<Duration>,
    fade: Fade,
}

impl StallAnimationState {
    pub(super) fn advance(
        &mut self,
        now: Duration,
        progress_value: u64,
        suppressed: bool,
        animations_enabled: bool,
    ) -> f32 {
        if progress_value > self.last_progress_value || self.last_progress_at.is_none() {
            self.last_progress_at = Some(now);
            self.fade = Fade::default();
        }
        self.last_progress_value = progress_value;
        if suppressed {
            self.last_progress_at = Some(now);
        }
        let elapsed = now.saturating_sub(self.last_progress_at.unwrap_or(now));
        self.fade.advance(
            now,
            elapsed,
            MotionMode::from_animations_enabled(animations_enabled),
        )
    }
}

#[cfg(test)]
#[path = "spinner_animation_tests.rs"]
mod tests;
