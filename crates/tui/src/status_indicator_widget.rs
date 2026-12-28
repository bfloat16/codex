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
use crate::render::renderable::Renderable;
use crate::text_formatting::capitalize_first;
use crate::tui::FrameRequester;
use crate::width::display_width;
use crate::wrapping::RtOptions;
use crate::wrapping::word_wrap_lines;

mod banner_metrics;
mod spinner_animation;
mod timer;
pub(crate) use banner_metrics::BANNER_BYTES_PER_TOKEN;
pub(crate) use banner_metrics::BannerSpinnerMode;
pub(crate) use banner_metrics::BannerStatusSnapshot;
#[cfg(test)]
pub(crate) use banner_metrics::BannerTransferDirection;
pub(crate) use banner_metrics::ThinkingPhase;
use banner_metrics::TokenCounterAnimation;
use banner_metrics::build_status_suffix_spans;
use spinner_animation::StallAnimationState;
use spinner_animation::render_glimmer_header;
use spinner_animation::render_spinner_glyph;
use spinner_animation::stdout_has_true_color;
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
    /// Hook activity may move below the status row when it cannot fit in full.
    hook_status_message: Option<String>,
    app_event_tx: AppEventSender,
    frame_requester: FrameRequester,
    animations_enabled: bool,
    waiting_animation_started_at: Option<Instant>,
    waiting_animation_duration: Duration,
    api_error: bool,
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
            hook_status_message: None,
            app_event_tx,
            frame_requester,
            animations_enabled,
            waiting_animation_started_at: None,
            waiting_animation_duration: Duration::from_secs(30),
            api_error: false,
        }
    }

    pub(crate) fn interrupt(&self) {
        self.app_event_tx.interrupt();
    }

    /// Update the animated header label (left of the brackets).
    pub(crate) fn update_header(&mut self, header: String) {
        self.api_error = false;
        if header != "Waiting" && !header.starts_with("Waiting ") {
            self.waiting_animation_started_at = None;
        }
        self.header = header;
    }

    pub(crate) fn reset_waiting_animation(&mut self, duration: Duration) {
        self.waiting_animation_duration = duration;
        self.waiting_animation_started_at = Some(Instant::now());
        self.frame_requester.schedule_frame();
    }

    pub(crate) fn reset_api_error_animation(&mut self, duration: Duration) {
        self.api_error = true;
        self.waiting_animation_duration = duration;
        self.waiting_animation_started_at = Some(Instant::now());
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

    pub(crate) fn header(&self) -> &str {
        &self.header
    }

    #[cfg(test)]
    pub(crate) fn details(&self) -> Option<&str> {
        self.details.as_deref()
    }

    pub(crate) fn with_timer<'a>(&'a self, timer: &'a StatusTimer) -> impl Renderable + 'a {
        StatusIndicator { row: self, timer }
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
}

#[cfg(test)]
#[path = "../test/status_indicator_wait_tests.rs"]
mod terminal_wait_tests;

impl StatusIndicator<'_> {
    // Share width decisions between height measurement and rendering, including
    // wide Unicode characters and elapsed-time text.
    fn lines(&self, width: u16, advance_animation: bool) -> Vec<Line<'static>> {
        self.lines_at(width, Instant::now(), advance_animation)
    }

    fn lines_at(&self, width: u16, now: Instant, advance_animation: bool) -> Vec<Line<'static>> {
        let row = self.row;
        let elapsed_duration = self.timer.display_started_at.map_or_else(
            || self.timer.elapsed_at(now),
            |started_at| now.saturating_duration_since(started_at),
        );
        let pretty_elapsed = if row.header == "Waiting for terminal"
            && let Some(started_at) = row.waiting_animation_started_at
            && now.saturating_duration_since(started_at) < row.waiting_animation_duration
        {
            format!(
                "{} / {}",
                fmt_elapsed_compact(now.saturating_duration_since(started_at).as_secs()),
                fmt_elapsed_compact(row.waiting_animation_duration.as_secs())
            )
        } else {
            fmt_elapsed_compact(elapsed_duration.as_secs())
        };
        let waiting = row.header == "Waiting" || row.header.starts_with("Waiting ");
        let attention_animation_active = (waiting || row.api_error)
            && row.waiting_animation_started_at.is_none_or(|started_at| {
                now.saturating_duration_since(started_at) < row.waiting_animation_duration
            });
        let attention_color = if row.api_error {
            Color::LightRed
        } else {
            Color::Yellow
        };

        let spinner_mode = row.banner_metrics.mode;
        let stall_suppressed = spinner_mode.suppresses_stall() || waiting || row.api_error;
        let stalled_intensity = if advance_animation {
            let mut stall = row.stall_animation.get();
            let intensity = stall.advance(
                now,
                row.banner_metrics.progress_signal,
                stall_suppressed,
                row.animations_enabled,
            );
            row.stall_animation.set(stall);
            intensity
        } else {
            row.stall_animation.get().current_intensity()
        };
        let has_true_color = stdout_has_true_color();
        let animation_elapsed = now.saturating_duration_since(self.timer.last_resume_at);

        let mut spans = Vec::with_capacity(12);
        if row.animations_enabled {
            let glyph = render_spinner_glyph(
                animation_elapsed,
                spinner_mode,
                stalled_intensity,
                has_true_color,
            );
            spans.push(if attention_animation_active || row.api_error {
                attention_span(glyph, attention_color)
            } else {
                glyph
            });
            spans.push(" ".into());
        }
        let header_spans = if attention_animation_active {
            attention_header_spans(
                &row.header,
                row.waiting_animation_started_at,
                row.waiting_animation_duration,
                now,
                attention_color,
            )
        } else if row.api_error {
            vec![row.header.clone().light_red()]
        } else if row.animations_enabled {
            render_glimmer_header(
                &row.header,
                animation_elapsed,
                spinner_mode,
                stalled_intensity,
                has_true_color,
            )
        } else if row.header.is_empty() {
            Vec::new()
        } else {
            vec![row.header.clone().into()]
        };
        spans.extend(header_spans);
        if !spans.is_empty() {
            spans.push(" ".into());
        }

        let prefix_width: usize = spans
            .iter()
            .map(|span| display_width(span.content.as_ref()))
            .sum();
        let displayed_tokens = if advance_animation {
            let mut anim = row.token_animation.get();
            let tokens = anim.advance(
                row.banner_metrics.target_output_units,
                now,
                row.animations_enabled,
            );
            row.token_animation.set(anim);
            tokens
        } else {
            row.token_animation.get().current_tokens(
                row.banner_metrics.target_output_units,
                row.animations_enabled,
            )
        };
        let thinking = row
            .banner_metrics
            .thinking
            .map_or(banner_metrics::ThinkingDisplay::None, |phase| {
                phase.display_at(now)
            });
        let available_suffix_width = usize::from(width).saturating_sub(prefix_width);
        spans.extend(build_status_suffix_spans(
            &pretty_elapsed,
            row.banner_metrics.direction,
            displayed_tokens,
            thinking,
            available_suffix_width,
            row.animations_enabled,
        ));
        let mut header = Line::from(spans);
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
}

fn attention_span(mut span: Span<'static>, color: Color) -> Span<'static> {
    span.style = span.style.fg(color);
    span
}

fn attention_header_spans(
    header: &str,
    started_at: Option<Instant>,
    duration: Duration,
    now: Instant,
    color: Color,
) -> Vec<Span<'static>> {
    let chars = header.chars().collect::<Vec<_>>();
    let highlighted = started_at.map_or(0, |started_at| {
        let elapsed = now.saturating_duration_since(started_at);
        let progress = (elapsed.as_secs_f64() / duration.as_secs_f64().max(1.0)).min(1.0);
        (progress * chars.len() as f64).ceil() as usize
    });
    chars
        .into_iter()
        .enumerate()
        .map(|(index, character)| {
            let mut span = Span::from(character.to_string()).fg(color);
            if index >= highlighted {
                span = span.dim();
            }
            span
        })
        .collect()
}

impl Renderable for StatusIndicator<'_> {
    fn desired_height(&self, width: u16) -> u16 {
        self.lines(width, /*advance_animation*/ false).len() as u16
    }

    fn render(&self, area: Rect, buf: &mut Buffer) {
        if area.is_empty() {
            return;
        }
        if self.row.animations_enabled
            || self.timer.display_started_at.is_some()
            || self.row.banner_metrics.thinking.is_some()
        {
            let interval_ms = if self.row.animations_enabled {
                32
            } else {
                1_000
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

#[cfg(test)]
#[path = "../test/status_indicator_widget_tests.rs"]
mod tests;
