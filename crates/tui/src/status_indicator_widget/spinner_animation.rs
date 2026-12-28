//! Claude Code-aligned spinner glyph frames, directional shimmer, tool-use
//! breathing flash, system-blue compaction palette, and stall-to-red animation.

use std::time::Duration;
use std::time::Instant;

use ratatui::style::Color;
use ratatui::style::Style;
use ratatui::text::Span;
use unicode_segmentation::UnicodeSegmentation;

use crate::terminal_palette::default_bg;
use crate::width::display_width;

use super::banner_metrics::BannerSpinnerMode;

#[cfg(target_os = "macos")]
const SPINNER_BASE_FRAMES: &[char] = &['·', '✢', '✳', '✶', '✻', '✽'];
#[cfg(not(target_os = "macos"))]
const SPINNER_BASE_FRAMES: &[char] = &['·', '✢', '*', '✶', '✻', '✽'];

const SPINNER_FRAME_MS: u128 = 120;
const REQUESTING_GLIMMER_SPEED_MS: u128 = 50;
const RECEIVING_GLIMMER_SPEED_MS: u128 = 200;
const GLIMMER_PADDING: isize = 10;

const STALL_GRACE: Duration = Duration::from_secs(10);
const STALL_FADE_SECS: f32 = 10.0;
const STALL_SMOOTH_STEP_MS: u128 = 50;

/// Claude Code coral-orange spinner colors (`theme.ts`: `claude` / `claudeShimmer`).
pub(crate) const CLAUDE_BASE_RGB: (u8, u8, u8) = (215, 119, 87);
pub(crate) const CLAUDE_SHIMMER_RGB: (u8, u8, u8) = (245, 149, 117);

/// Claude Code system-spinner blue colors (`claudeBlue_FOR_SYSTEM_SPINNER`).
const COMPACT_DARK_BASE_RGB: (u8, u8, u8) = (147, 165, 255);
const COMPACT_DARK_SHIMMER_RGB: (u8, u8, u8) = (177, 195, 255);
const COMPACT_LIGHT_BASE_RGB: (u8, u8, u8) = (87, 105, 247);
const COMPACT_LIGHT_SHIMMER_RGB: (u8, u8, u8) = (117, 135, 255);

/// Claude Code stalled error red (`SpinnerGlyph.tsx` / `GlimmerMessage.tsx`: `ERROR_RED`).
pub(crate) const STALLED_ERROR_RGB: (u8, u8, u8) = (171, 43, 63);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SpinnerPalette {
    pub(crate) base_rgb: (u8, u8, u8),
    pub(crate) shimmer_rgb: (u8, u8, u8),
    pub(crate) base_ansi: Color,
    pub(crate) shimmer_ansi: Color,
}

impl SpinnerPalette {
    pub(crate) fn for_mode(mode: BannerSpinnerMode) -> Self {
        match mode {
            BannerSpinnerMode::Compacting => {
                if is_light_terminal_bg() {
                    Self {
                        base_rgb: COMPACT_LIGHT_BASE_RGB,
                        shimmer_rgb: COMPACT_LIGHT_SHIMMER_RGB,
                        base_ansi: Color::Blue,
                        shimmer_ansi: Color::LightBlue,
                    }
                } else {
                    Self {
                        base_rgb: COMPACT_DARK_BASE_RGB,
                        shimmer_rgb: COMPACT_DARK_SHIMMER_RGB,
                        base_ansi: Color::LightBlue,
                        shimmer_ansi: Color::Cyan,
                    }
                }
            }
            BannerSpinnerMode::Requesting
            | BannerSpinnerMode::Responding
            | BannerSpinnerMode::Thinking
            | BannerSpinnerMode::ToolInput
            | BannerSpinnerMode::ToolUse => Self {
                base_rgb: CLAUDE_BASE_RGB,
                shimmer_rgb: CLAUDE_SHIMMER_RGB,
                base_ansi: Color::LightRed,
                shimmer_ansi: Color::LightYellow,
            },
        }
    }
}

pub(crate) fn is_light_terminal_bg() -> bool {
    default_bg().is_some_and(|(r, g, b)| {
        let luminance = 0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b);
        luminance > 140.0
    })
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

fn fg_color_style(rgb: (u8, u8, u8), ansi_fallback: Color, has_true_color: bool) -> Style {
    if has_true_color {
        #[allow(clippy::disallowed_methods)]
        {
            Style::default().fg(Color::Rgb(rgb.0, rgb.1, rgb.2))
        }
    } else {
        Style::default().fg(ansi_fallback)
    }
}

pub(crate) fn stdout_has_true_color() -> bool {
    supports_color::on_cached(supports_color::Stream::Stdout)
        .map(|level| level.has_16m)
        .unwrap_or(false)
}

/// Returns the ping-pong star spinner frame at `elapsed`.
pub(crate) fn spinner_frame_char(elapsed: Duration) -> char {
    let base_len = SPINNER_BASE_FRAMES.len();
    let total_frames = base_len * 2;
    let idx = ((elapsed.as_millis() / SPINNER_FRAME_MS) as usize) % total_frames;
    if idx < base_len {
        SPINNER_BASE_FRAMES[idx]
    } else {
        SPINNER_BASE_FRAMES[total_frames - 1 - idx]
    }
}

/// Render the animated spinner glyph with base color or smooth stall-to-red interpolation.
pub(crate) fn render_spinner_glyph(
    elapsed: Duration,
    mode: BannerSpinnerMode,
    stalled_intensity: f32,
    has_true_color: bool,
) -> Span<'static> {
    let ch = spinner_frame_char(elapsed);
    let palette = SpinnerPalette::for_mode(mode);
    let style = if stalled_intensity > 0.0 {
        let rgb = interpolate_rgb(palette.base_rgb, STALLED_ERROR_RGB, stalled_intensity);
        let ansi = if stalled_intensity > 0.5 {
            Color::Red
        } else {
            palette.base_ansi
        };
        fg_color_style(rgb, ansi, has_true_color)
    } else {
        fg_color_style(palette.base_rgb, palette.base_ansi, has_true_color)
    };
    Span::styled(ch.to_string(), style)
}

/// Render the status header verb using Claude Code's mode-aware animation:
/// - stalled (`stalled_intensity > 0`): smooth fade to `STALLED_ERROR_RGB`, no shimmer
/// - `ToolUse`: 2s sine-wave breathing flash between `base` and `shimmer`
/// - `Requesting`: 50ms/step left-to-right 3-column shimmer band
/// - `Responding` / `Thinking` / `ToolInput` / `Compacting`: 200ms/step right-to-left band
pub(crate) fn render_glimmer_header(
    header: &str,
    elapsed: Duration,
    mode: BannerSpinnerMode,
    stalled_intensity: f32,
    has_true_color: bool,
) -> Vec<Span<'static>> {
    if header.is_empty() {
        return Vec::new();
    }
    let palette = SpinnerPalette::for_mode(mode);

    if stalled_intensity > 0.0 {
        let rgb = interpolate_rgb(palette.base_rgb, STALLED_ERROR_RGB, stalled_intensity);
        let ansi = if stalled_intensity > 0.5 {
            Color::Red
        } else {
            palette.base_ansi
        };
        return vec![Span::styled(
            header.to_string(),
            fg_color_style(rgb, ansi, has_true_color),
        )];
    }

    if mode == BannerSpinnerMode::ToolUse {
        let flash_opacity = ((elapsed.as_secs_f32() * std::f32::consts::PI).sin() + 1.0) * 0.5;
        let rgb = interpolate_rgb(palette.base_rgb, palette.shimmer_rgb, flash_opacity);
        let ansi = if flash_opacity > 0.5 {
            palette.shimmer_ansi
        } else {
            palette.base_ansi
        };
        return vec![Span::styled(
            header.to_string(),
            fg_color_style(rgb, ansi, has_true_color),
        )];
    }

    let message_width = display_width(header) as isize;
    let glimmer_index = compute_glimmer_index(elapsed, mode, message_width);
    let shimmer_start = glimmer_index - 1;
    let shimmer_end = glimmer_index + 1;

    let base_style = fg_color_style(palette.base_rgb, palette.base_ansi, has_true_color);
    if shimmer_start >= message_width || shimmer_end < 0 {
        return vec![Span::styled(header.to_string(), base_style)];
    }

    let shimmer_style = fg_color_style(palette.shimmer_rgb, palette.shimmer_ansi, has_true_color);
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

/// Tracks stream stall duration and smoothly interpolates `stalled_intensity`
/// from `0.0` to `1.0` after 10 seconds without new tokens/bytes (matching
/// Claude Code's `useStalledAnimation.ts`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct StallAnimationState {
    last_progress_value: u64,
    last_progress_at: Option<Instant>,
    stalled_intensity: f32,
    last_smooth_at: Option<Instant>,
}

impl StallAnimationState {
    pub(crate) fn advance(
        &mut self,
        now: Instant,
        progress_value: u64,
        suppressed: bool,
        animations_enabled: bool,
    ) -> f32 {
        if progress_value > self.last_progress_value || self.last_progress_at.is_none() {
            self.last_progress_value = progress_value;
            self.last_progress_at = Some(now);
            self.stalled_intensity = 0.0;
            self.last_smooth_at = Some(now);
        }

        if suppressed {
            self.last_progress_at = Some(now);
            self.stalled_intensity = 0.0;
            self.last_smooth_at = Some(now);
            return 0.0;
        }

        let since_last = self
            .last_progress_at
            .map_or(Duration::ZERO, |ts| now.saturating_duration_since(ts));
        let target = if since_last > STALL_GRACE {
            (since_last.saturating_sub(STALL_GRACE).as_secs_f32() / STALL_FADE_SECS).min(1.0)
        } else {
            0.0
        };

        if !animations_enabled {
            self.stalled_intensity = target;
            self.last_smooth_at = Some(now);
            return target;
        }

        if target > 0.0 || self.stalled_intensity > 0.0 {
            let dt = self
                .last_smooth_at
                .map_or(Duration::ZERO, |ts| now.saturating_duration_since(ts));
            if dt.as_millis() >= STALL_SMOOTH_STEP_MS {
                let steps = ((dt.as_millis() / STALL_SMOOTH_STEP_MS) as u32).min(40);
                let mut current = self.stalled_intensity;
                for _ in 0..steps {
                    let diff = target - current;
                    if diff.abs() < 0.01 {
                        current = target;
                        break;
                    }
                    current += diff * 0.1;
                }
                self.stalled_intensity = current;
                self.last_smooth_at = Some(now);
            }
        } else {
            self.stalled_intensity = 0.0;
            self.last_smooth_at = Some(now);
        }

        self.stalled_intensity
    }

    pub(crate) fn current_intensity(self) -> f32 {
        self.stalled_intensity
    }
}

#[cfg(test)]
#[path = "spinner_animation_tests.rs"]
mod tests;
