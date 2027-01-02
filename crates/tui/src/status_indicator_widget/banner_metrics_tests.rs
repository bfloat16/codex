use std::time::Duration;
use std::time::Instant;

use pretty_assertions::assert_eq;

use super::super::spinner_animation::Fade;
use super::super::spinner_animation::render_spinner_glyph;
use super::*;
use crate::terminal_palette::StdoutColorLevel;

#[test]
fn formats_banner_tokens_compactly() {
    assert_eq!(format_banner_tokens(/*tokens*/ 0), "0");
    assert_eq!(format_banner_tokens(/*tokens*/ 420), "420");
    assert_eq!(format_banner_tokens(/*tokens*/ 999), "999");
    assert_eq!(format_banner_tokens(/*tokens*/ 1_000), "1.0k");
    assert_eq!(format_banner_tokens(/*tokens*/ 1_249), "1.2k");
    assert_eq!(format_banner_tokens(/*tokens*/ 1_250), "1.3k");
    assert_eq!(format_banner_tokens(/*tokens*/ 12_340), "12.3k");
    assert_eq!(format_banner_tokens(/*tokens*/ 999_950), "1.0m");
    assert_eq!(format_banner_tokens(/*tokens*/ 1_250_000), "1.3m");
}

#[test]
fn thinking_phase_progresses_labels_and_enforces_minimum_and_hold_windows() {
    let t0 = Instant::now();
    let labels =
        [9, 10, 20, 30, 45].map(|secs| thinking_label_for_elapsed(Duration::from_secs(secs)));
    assert_eq!(
        labels,
        [
            "thinking",
            "still thinking",
            "thinking more",
            "thinking some more",
            "deep in thought"
        ]
    );

    // Short thinking (<2s) stays in "thinking" until 2s, then shows "thought for 1s" for 2s.
    let short_done = ThinkingPhase::Finished {
        started_at: t0,
        ended_at: t0 + Duration::from_millis(400),
    };
    assert_eq!(
        short_done.display_at(t0 + Duration::from_millis(1500)),
        ThinkingDisplay::Active {
            elapsed: Duration::ZERO
        }
    );
    assert_eq!(
        short_done.display_at(t0 + Duration::from_millis(2500)),
        ThinkingDisplay::Completed { duration_secs: 1 }
    );
    assert_eq!(
        short_done.display_at(t0 + Duration::from_secs(4)),
        ThinkingDisplay::None
    );

    // Longer thinking (>=2s) transitions immediately to "thought for Ns" and clears after 2s.
    let long_done = ThinkingPhase::Finished {
        started_at: t0,
        ended_at: t0 + Duration::from_millis(5_400),
    };
    assert_eq!(
        long_done.display_at(t0 + Duration::from_millis(5_500)),
        ThinkingDisplay::Completed { duration_secs: 5 }
    );
    assert_eq!(
        long_done.display_at(t0 + Duration::from_millis(7_500)),
        ThinkingDisplay::None
    );
}

#[test]
fn token_counter_animation_smoothly_catches_up_and_jumps_when_reduced_motion() {
    let t0 = Instant::now();
    let mut anim = TokenCounterAnimation::default();

    let mut step = |target, ms| {
        anim.advance(
            target,
            t0 + Duration::from_millis(ms),
            /*animations_enabled*/ true,
        )
    };
    assert_eq!(step(0, 0), 0);
    assert_eq!(step(400, 50), 13);
    assert_eq!(step(400, 150), 38);
    assert_eq!(step(60, 200), 34);
    assert_eq!(step(4_000, 210), 1_000);
    assert_eq!(
        anim.advance(
            /*target_units*/ 4_100,
            t0 + Duration::from_millis(220),
            /*animations_enabled*/ false
        ),
        1_025
    );
}

#[test]
fn suffix_progressively_drops_tokens_then_shrinks_thinking_on_narrow_widths() {
    let render_text = |width: usize| -> String {
        StatusSuffix {
            elapsed: Duration::from_secs(32),
            timer_override: None,
            direction: BannerTransferDirection::Receiving,
            tokens: 1_240,
            thinking: ThinkingDisplay::Active {
                elapsed: Duration::from_secs(20),
            },
            effort: None,
            animations_enabled: false,
        }
        .spans(
            width,
            SpinnerPalette::for_mode(
                BannerSpinnerMode::Thinking,
                StdoutColorLevel::TrueColor,
                /*background*/ None,
            ),
        )
        .into_iter()
        .map(|span| span.content.into_owned())
        .collect()
    };

    assert_eq!(
        render_text(/*width*/ 60),
        "(32s · ↓ 1.2k tokens · thinking more)"
    );
    // Too narrow for tokens + thinking more -> drops tokens, keeps thinking more.
    assert_eq!(render_text(/*width*/ 24), "(32s · thinking more)");
    // The timer yields to the longer thinking label, then to the short label.
    assert_eq!(render_text(/*width*/ 18), "(thinking more)");
    assert_eq!(render_text(/*width*/ 12), "(thinking)");
    assert_eq!(render_text(/*width*/ 6), "");
    // Too narrow even for bare "thinking" -> keeps elapsed time only.
    assert_eq!(render_text(/*width*/ 10), "(32s)");
}

#[test]
fn thinking_warms_to_amber_without_tinting_the_timer_or_completed_duration() {
    let frames = [(20, 20, 20), (240, 240, 240)].map(|background| {
        let mut palette = SpinnerPalette::for_mode(
            BannerSpinnerMode::Thinking,
            StdoutColorLevel::TrueColor,
            Some(background),
        );
        let mut fade = Fade::default();
        let mut frames = Vec::new();
        for tick in 0..=460 {
            let elapsed = Duration::from_millis(tick * 100);
            palette.thinking_intensity = fade.advance(elapsed, elapsed, MotionMode::Animated);
            if !matches!(tick, 0 | 35 | 100 | 125 | 150 | 160 | 200 | 300 | 450 | 460) {
                continue;
            }
            let thinking = if tick == 460 {
                palette.thinking_intensity = 0.0;
                ThinkingDisplay::Completed { duration_secs: 45 }
            } else {
                ThinkingDisplay::Active { elapsed }
            };
            let glyph = render_spinner_glyph(
                elapsed,
                palette,
                /*stalled_intensity*/ 0.0,
                MotionMode::Animated,
            );
            let suffix = StatusSuffix {
                elapsed,
                timer_override: None,
                direction: BannerTransferDirection::Receiving,
                tokens: 0,
                thinking,
                effort: None,
                animations_enabled: true,
            }
            .spans(/*width*/ 80, palette);
            let colors = suffix
                .iter()
                .filter(|span| span.content.chars().any(char::is_alphanumeric))
                .map(|span| format!("{} [{}]", span.content, span.style.fg.expect("foreground")))
                .collect::<Vec<_>>()
                .join(" · ");
            frames.push(format!(
                "{:?} {} {:?} | {colors}",
                elapsed,
                glyph.style.fg.expect("foreground"),
                glyph.style.add_modifier
            ));
        }
        frames.join("\n")
    });
    insta::assert_snapshot!(frames.join("\n\n"));
}

#[test]
fn yielding_temporarily_replaces_the_plan_title() {
    use super::super::StatusIndicator;
    use super::super::StatusIndicatorWidget;
    use super::super::StatusTimer;
    use crate::app_event_sender::AppEventSender;
    use crate::tui::FrameRequester;

    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut row = StatusIndicatorWidget::new(
        AppEventSender::new(tx),
        FrameRequester::test_dummy(),
        /*animations_enabled*/ false,
    );
    let timer = StatusTimer::default();
    let labels = BannerLabels {
        plan_step: Some("Reviewing files".into()),
        ..Default::default()
    };
    let lines = [false, true, false].map(|yielding| {
        row.update_banner_metrics(BannerStatusSnapshot {
            yielding,
            ..Default::default()
        });
        let view = StatusIndicator {
            row: &row,
            timer: &timer,
            labels: &labels,
        };
        view.banner_line_at(
            /*width*/ 70,
            timer.last_resume_at,
            /*advance_animation*/ false,
        )
        .to_string()
    });
    assert_eq!(lines[0], lines[2]);
    insta::assert_snapshot!(lines.join("\n"));
}
