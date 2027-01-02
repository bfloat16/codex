//! A live task status row rendered above the composer while the agent is busy.
//!
//! The row renders a separately owned clock and short inline
//! context (for example, the unified-exec background-process summary). Keeping
//! these pieces on one line avoids vertical layout churn in the bottom pane.
//! Hook activity uses the remaining space or its own line on overflow, so it
//! never displaces background-process status.

use std::cell::Cell;
use std::time::Duration;
use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::text::Text;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Widget;
use unicode_width::UnicodeWidthStr;

use crate::app_event_sender::AppEventSender;
use crate::line_truncation::line_width;
use crate::line_truncation::truncate_line_to_width;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::motion::MotionMode;
use crate::render::renderable::Renderable;
use crate::terminal_palette::default_bg;
use crate::terminal_palette::effective_stdout_color_level;
use crate::text_formatting::capitalize_first;
use crate::tui::FrameRequester;
use crate::width::display_width;
use crate::wrapping::RtOptions;
use crate::wrapping::word_wrap_lines;

mod banner_metrics;
mod spinner_animation;
mod timer;
pub(crate) use banner_metrics::BANNER_BYTES_PER_TOKEN;
pub(crate) use banner_metrics::BannerLabels;
pub(crate) use banner_metrics::BannerSpinnerMode;
pub(crate) use banner_metrics::BannerStatusSnapshot;
use banner_metrics::StatusSuffix;
use banner_metrics::ThinkingDisplay;
pub(crate) use banner_metrics::ThinkingPhase;
use banner_metrics::TokenCounterAnimation;
pub(crate) use banner_metrics::format_banner_duration;
pub(crate) use banner_metrics::format_banner_tokens;
use spinner_animation::Fade;
use spinner_animation::SpinnerPalette;
use spinner_animation::StallAnimationState;
use spinner_animation::render_glimmer_header;
use spinner_animation::render_spinner_glyph;
pub(crate) use timer::StatusTimer;

pub(crate) const STATUS_DETAILS_DEFAULT_MAX_LINES: usize = 3;
const DETAILS_PREFIX: &str = "  └ ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatusDetailsCapitalization {
    CapitalizeFirst,
    Preserve,
}

/// Displays a single-line in-progress status with optional wrapped details.
pub(crate) struct StatusIndicatorWidget {
    /// Animated header text (defaults to "Working").
    header: String,
    details: Option<String>,
    details_max_lines: usize,
    banner_metrics: BannerStatusSnapshot,
    token_animation: Cell<TokenCounterAnimation>,
    stall_animation: Cell<StallAnimationState>,
    thinking_fade: Cell<Fade>,
    /// Hook activity may move below the status row when it cannot fit in full.
    hook_status_message: Option<String>,
    app_event_tx: AppEventSender,
    frame_requester: FrameRequester,
    animations_enabled: bool,
    retry_animation: Option<(Instant, Duration)>,
}

// Format elapsed seconds into a compact human-friendly form used by the status line.
// Examples: 0s, 59s, 1m 00s, 59m 59s, 1h 00m 00s, 2h 03m 09s
pub fn fmt_elapsed_compact(elapsed_secs: u64) -> String {
    if elapsed_secs < 60 {
        return format!("{elapsed_secs}s");
    }
    if elapsed_secs < 3600 {
        let minutes = elapsed_secs / 60;
        let seconds = elapsed_secs % 60;
        return format!("{minutes}m {seconds:02}s");
    }
    let hours = elapsed_secs / 3600;
    let minutes = (elapsed_secs % 3600) / 60;
    let seconds = elapsed_secs % 60;
    format!("{hours}h {minutes:02}m {seconds:02}s")
}

impl StatusIndicatorWidget {
    pub(crate) fn new(
        app_event_tx: AppEventSender,
        frame_requester: FrameRequester,
        animations_enabled: bool,
    ) -> Self {
        Self {
            header: String::from("Working"),
            details: None,
            details_max_lines: STATUS_DETAILS_DEFAULT_MAX_LINES,
            banner_metrics: BannerStatusSnapshot::default(),
            token_animation: Cell::new(TokenCounterAnimation::default()),
            stall_animation: Cell::new(StallAnimationState::default()),
            thinking_fade: Cell::new(Fade::default()),
            hook_status_message: None,
            app_event_tx,
            frame_requester,
            animations_enabled,
            retry_animation: None,
        }
    }

    pub(crate) fn interrupt(&self) {
        self.app_event_tx.interrupt();
    }

    /// Update the animated header label (left of the brackets).
    pub(crate) fn update_header(&mut self, header: String) {
        self.retry_animation = None;
        self.header = header;
    }

    pub(crate) fn reset_api_error_animation(&mut self, duration: Duration) {
        self.retry_animation = Some((Instant::now(), duration));
        self.frame_requester.schedule_frame();
    }

    /// Update the details text shown below the header.
    pub(crate) fn update_details(
        &mut self,
        details: Option<String>,
        capitalization: StatusDetailsCapitalization,
        max_lines: usize,
    ) {
        self.details_max_lines = max_lines.max(1);
        self.details = details
            .filter(|details| !details.is_empty())
            .map(|details| {
                let trimmed = details.trim_start();
                match capitalization {
                    StatusDetailsCapitalization::CapitalizeFirst => capitalize_first(trimmed),
                    StatusDetailsCapitalization::Preserve => trimmed.to_string(),
                }
            });
    }

    pub(crate) fn update_banner_metrics(&mut self, metrics: BannerStatusSnapshot) {
        if metrics.target_output_units == 0 && metrics.progress_signal == 0 {
            self.token_animation.set(TokenCounterAnimation::default());
            self.stall_animation.set(StallAnimationState::default());
        }
        if self.banner_metrics.thinking != metrics.thinking
            || metrics.has_active_tools
            || metrics.mode != BannerSpinnerMode::Thinking
        {
            self.thinking_fade.set(Fade::default());
        }
        self.banner_metrics = metrics;
        self.frame_requester.schedule_frame();
    }

    pub(crate) fn set_animations_enabled(&mut self, enabled: bool) {
        self.animations_enabled = enabled;
        self.frame_requester.schedule_frame();
    }

    pub(crate) fn update_hook_status_message(&mut self, message: Option<String>) {
        self.hook_status_message = message;
    }

    #[cfg(test)]
    #[cfg_attr(test, allow(dead_code))]
    pub(crate) fn details(&self) -> Option<&str> {
        self.details.as_deref()
    }

    pub(crate) fn with_timer<'a>(
        &'a self,
        timer: &'a StatusTimer,
        labels: &'a BannerLabels,
    ) -> impl Renderable + 'a {
        StatusIndicator {
            row: self,
            timer,
            labels,
        }
    }

    /// Wrap the details text into a fixed width and return the lines, truncating if necessary.
    fn wrapped_details_lines(&self, width: u16) -> Vec<Line<'static>> {
        let Some(details) = self.details.as_deref() else {
            return Vec::new();
        };
        if width == 0 {
            return Vec::new();
        }

        let prefix_width = UnicodeWidthStr::width(DETAILS_PREFIX);
        let opts = RtOptions::new(usize::from(width))
            .initial_indent(Line::from(DETAILS_PREFIX.dim()))
            .subsequent_indent(Line::from(Span::from(" ".repeat(prefix_width)).dim()))
            .break_words(/*break_words*/ true);

        let mut out = word_wrap_lines(details.lines().map(|line| vec![line.dim()]), opts);

        if out.len() > self.details_max_lines {
            out.truncate(self.details_max_lines);
            if let Some(last) = out.last_mut() {
                let target_width = usize::from(width);
                let line = std::mem::take(last);
                let mut truncated = if line_width(&line) >= target_width {
                    truncate_line_to_width(line, target_width.saturating_sub(1))
                } else {
                    line
                };
                if truncated.spans.len() > 1
                    && let Some(span) = truncated.spans.last_mut()
                {
                    let mut text = span.content.as_ref().to_string();
                    text.push('…');
                    *span = Span::styled(text, span.style);
                } else {
                    truncated.push_span("…".dim());
                }
                *last = truncated;
            }
        }

        out
    }
}

struct StatusIndicator<'a> {
    row: &'a StatusIndicatorWidget,
    timer: &'a StatusTimer,
    labels: &'a BannerLabels,
}

impl StatusIndicator<'_> {
    // Share width decisions between height measurement and rendering, including
    // wide Unicode characters and elapsed-time text.
    fn lines(&self, width: u16, advance_animation: bool) -> Vec<Line<'static>> {
        self.lines_at(width, Instant::now(), advance_animation)
    }

    fn lines_at(&self, width: u16, now: Instant, advance_animation: bool) -> Vec<Line<'static>> {
        let row = self.row;
        let mut header = self.banner_line_at(width, now, advance_animation);
        let mut hook_overflow = None;
        if let Some(message) = &row.hook_status_message {
            if line_width(&header) + display_width(" · ") + display_width(message)
                <= usize::from(width)
            {
                header.spans.extend([" · ".dim(), message.clone().dim()]);
            } else {
                hook_overflow = Some(truncate_line_with_ellipsis_if_overflow(
                    Line::from(vec![DETAILS_PREFIX.dim(), message.clone().dim()]),
                    usize::from(width),
                ));
            }
        }
        let mut lines = Vec::new();
        lines.push(truncate_line_with_ellipsis_if_overflow(
            header,
            usize::from(width),
        ));
        lines.extend(hook_overflow);
        lines.extend(row.wrapped_details_lines(width));
        lines
    }

    fn banner_line_at(&self, width: u16, now: Instant, advance_animation: bool) -> Line<'static> {
        let row = self.row;
        let metrics = row.banner_metrics;
        let motion = MotionMode::from_animations_enabled(row.animations_enabled);
        let animation_elapsed = self.timer.elapsed_at(now);
        let spinner_mode = if self.timer.display_started_at.is_some() {
            BannerSpinnerMode::Compacting
        } else {
            metrics.mode
        };
        let mut palette =
            SpinnerPalette::for_mode(spinner_mode, effective_stdout_color_level(), default_bg());
        let waiting = row.header == "Waiting";
        let yielding =
            metrics.yielding && !waiting && spinner_mode != BannerSpinnerMode::Compacting;
        let stall_suppressed = spinner_mode.suppresses_stall()
            || metrics.has_active_tools
            || waiting
            || yielding
            || row.retry_animation.is_some()
            || self.timer.is_paused;
        let mut stall = row.stall_animation.get();
        let mut stalled_intensity = stall.advance(
            animation_elapsed,
            metrics.progress_signal,
            stall_suppressed,
            row.animations_enabled,
        );
        if advance_animation {
            row.stall_animation.set(stall);
        }
        if spinner_mode == BannerSpinnerMode::Compacting {
            stalled_intensity = 0.0;
        }
        let message_width = usize::from(width.saturating_sub(2));
        if let Some((start, duration)) = row.retry_animation {
            let remaining = duration.saturating_sub(now.saturating_duration_since(start));
            let seconds = remaining.as_millis().div_ceil(1000) as u64;
            let suffix = if seconds == 0 {
                " · retrying…".to_owned()
            } else {
                let duration = format_banner_duration(Duration::from_secs(seconds));
                let text = if seconds >= 300 {
                    duration
                        .split_once(' ')
                        .map_or(duration.as_str(), |(first, _)| first)
                } else {
                    &duration
                };
                format!(" · retrying in {text}")
            };
            let limit = message_width
                .saturating_sub(display_width(&suffix) + 2)
                .max(10);
            let message = crate::line_truncation::truncate_str_to_width(&row.header, limit);
            let error = palette.base(/*stalled*/ 1.0);
            return Line::from(vec![
                Span::styled("✻ ", error),
                Span::styled(message, error),
                Span::styled(suffix, palette.inactive()),
            ]);
        }
        let mut thinking = metrics
            .thinking
            .filter(|_| !yielding)
            .map_or(ThinkingDisplay::None, |phase| phase.display_at(now));
        if let ThinkingDisplay::Active { elapsed } = thinking {
            if metrics.has_active_tools || spinner_mode == BannerSpinnerMode::Compacting {
                thinking = ThinkingDisplay::None;
            } else if spinner_mode == BannerSpinnerMode::Thinking {
                let mut fade = row.thinking_fade.get();
                palette.thinking_intensity = fade.advance(animation_elapsed, elapsed, motion);
                if advance_animation {
                    row.thinking_fade.set(fade);
                }
            }
        }
        let glyph = render_spinner_glyph(animation_elapsed, palette, stalled_intensity, motion);
        let mut spans = Vec::with_capacity(12);
        spans.push(if waiting {
            glyph.fg(Color::Yellow)
        } else {
            glyph
        });
        spans.push(" ".into());
        let label = if yielding {
            "Codex · Waiting"
        } else if row.header == "Working" {
            self.labels
                .plan_step
                .as_deref()
                .or(self.labels.fallback_title)
                .unwrap_or(&row.header)
        } else {
            &row.header
        };
        // Only sweep the visible columns, even for a very long plan step.
        let message_width = if row.header == "Working" && self.labels.plan_step.is_some() {
            message_width.min(usize::from(width.saturating_sub(8)).max(40))
        } else {
            message_width
        };
        let mut message = crate::line_truncation::truncate_str_to_width(label, message_width);
        if !waiting
            && !message.is_empty()
            && !message.ends_with(['…', '.', '!', '?', '。', '！', '？'])
            && !message.starts_with("Reconnect failed")
            && display_width(&message) < message_width
        {
            message.push('…');
        }
        let header_spans = if waiting {
            vec![message.fg(Color::Yellow).dim()]
        } else if row.animations_enabled {
            render_glimmer_header(
                &message,
                animation_elapsed,
                spinner_mode,
                stalled_intensity,
                palette,
            )
        } else {
            vec![Span::styled(message, palette.base(stalled_intensity))]
        };
        spans.extend(header_spans);

        let prefix_width: usize = spans
            .iter()
            .map(|span| display_width(span.content.as_ref()))
            .sum();
        // Preview the same counter step during measurement so a newly visible
        // token count can move the hook to its own row before drawing.
        let mut anim = row.token_animation.get();
        let displayed_tokens = anim.advance(
            row.banner_metrics.target_output_units,
            now,
            row.animations_enabled,
        );
        if advance_animation {
            row.token_animation.set(anim);
        }
        let timer_override = if spinner_mode == BannerSpinnerMode::Compacting {
            let elapsed = self
                .timer
                .display_started_at
                .map_or(animation_elapsed, |start| {
                    now.saturating_duration_since(start)
                });
            Some(format_banner_duration(elapsed))
        } else {
            waiting.then(|| fmt_elapsed_compact(animation_elapsed.as_secs()))
        };
        let suffix = StatusSuffix {
            elapsed: animation_elapsed,
            timer_override,
            direction: row.banner_metrics.direction,
            tokens: displayed_tokens,
            thinking,
            effort: self.labels.effort.as_deref(),
            animations_enabled: row.animations_enabled,
        }
        .spans(usize::from(width).saturating_sub(prefix_width + 1), palette);
        if !suffix.is_empty() {
            spans.push(" ".into());
            spans.extend(suffix);
        }
        Line::from(spans)
    }
}

impl Renderable for StatusIndicator<'_> {
    fn desired_height(&self, width: u16) -> u16 {
        self.lines(width, /*advance_animation*/ false).len() as u16
    }

    fn render(&self, area: Rect, buf: &mut Buffer) {
        if area.is_empty() {
            return;
        }
        if !self.timer.is_paused || self.timer.display_started_at.is_some() {
            let interval_ms = if !self.row.animations_enabled || self.row.retry_animation.is_some()
            {
                1_000
            } else if self.row.banner_metrics.mode == BannerSpinnerMode::Requesting
                && self.timer.display_started_at.is_none()
            {
                50
            } else {
                100
            };
            self.row
                .frame_requester
                .schedule_frame_in(Duration::from_millis(interval_ms));
        }
        Paragraph::new(Text::from(
            self.lines(area.width, /*advance_animation*/ true),
        ))
        .render(area, buf);
    }
}
