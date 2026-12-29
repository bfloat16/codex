use std::time::Duration;

use pretty_assertions::assert_eq;
use ratatui::style::Color;

use super::*;

#[test]
fn spinner_glyph_eases_over_two_seconds() {
    let frames = |terminal| {
        [0, 100, 300, 400, 600, 900, 1000, 1400, 1700, 2000]
            .map(|ms| spinner_frame_char(Duration::from_millis(ms), terminal))
    };
    assert_eq!(
        frames(TerminalName::Unknown),
        ['·', '·', '✢', '*', '✶', '✽', '✽', '✶', '✢', '·']
    );
    assert_eq!(
        frames(TerminalName::Ghostty),
        ['·', '·', '✢', '✳', '✶', '✻', '✻', '✶', '✢', '·']
    );
}

#[test]
fn glimmer_sweeps_left_to_right_fast_when_requesting_and_right_to_left_slow_when_responding() {
    let req_0 = compute_glimmer_index(
        Duration::from_millis(0),
        BannerSpinnerMode::Requesting,
        /*message_width*/ 10,
    );
    let req_50 = compute_glimmer_index(
        Duration::from_millis(50),
        BannerSpinnerMode::Requesting,
        /*message_width*/ 10,
    );
    assert_eq!(req_0, -10);
    assert_eq!(req_50, -9);

    let resp_0 = compute_glimmer_index(
        Duration::from_millis(0),
        BannerSpinnerMode::Responding,
        /*message_width*/ 10,
    );
    let resp_200 = compute_glimmer_index(
        Duration::from_millis(200),
        BannerSpinnerMode::Responding,
        /*message_width*/ 10,
    );
    assert_eq!(resp_0, 20);
    assert_eq!(resp_200, 19);
}

#[test]
#[allow(clippy::disallowed_methods)]
fn tool_use_renders_single_flashing_span_and_stalled_fades_to_error_red() {
    let palette = SpinnerPalette::for_mode(
        BannerSpinnerMode::ToolUse,
        StdoutColorLevel::TrueColor,
        /*background*/ None,
    );
    let flash_spans = render_glimmer_header(
        "Working",
        Duration::from_millis(500),
        BannerSpinnerMode::ToolUse,
        /*stalled_intensity*/ 0.0,
        palette,
    );
    assert_eq!(flash_spans.len(), 1);
    assert_eq!(
        flash_spans[0].style.fg,
        Some(Color::Rgb(
            palette.shimmer_rgb.0,
            palette.shimmer_rgb.1,
            palette.shimmer_rgb.2
        ))
    );

    let stalled_spans = render_glimmer_header(
        "Working",
        Duration::from_millis(500),
        BannerSpinnerMode::Responding,
        /*stalled_intensity*/ 1.0,
        palette,
    );
    assert_eq!(stalled_spans.len(), 1);
    assert_eq!(stalled_spans[0].style.fg, Some(Color::Rgb(255, 107, 128)));
}

#[test]
fn stall_animation_waits_10s_fades_over_10s_and_resets_on_progress_or_suppression() {
    let t0 = Duration::ZERO;
    let mut stall = StallAnimationState::default();

    assert_eq!(
        stall.advance(
            t0, /*progress_value*/ 10, /*suppressed*/ false,
            /*animations_enabled*/ false
        ),
        0.0
    );
    // Still within 10s grace window.
    assert_eq!(
        stall.advance(
            t0 + Duration::from_secs(9),
            /*progress_value*/ 10,
            /*suppressed*/ false,
            /*animations_enabled*/ false
        ),
        0.0
    );
    // 15s without progress -> 0.5 intensity.
    let mid = stall.advance(
        t0 + Duration::from_secs(15),
        /*progress_value*/ 10,
        /*suppressed*/ false,
        /*animations_enabled*/ false,
    );
    assert!((mid - 0.5).abs() < 0.02, "expected ~0.5, got {mid}");

    // 20s without progress -> 1.0 full red.
    assert_eq!(
        stall.advance(
            t0 + Duration::from_secs(20),
            /*progress_value*/ 10,
            /*suppressed*/ false,
            /*animations_enabled*/ false
        ),
        1.0
    );

    // New token arrival immediately clears stall red.
    assert_eq!(
        stall.advance(
            t0 + Duration::from_secs(21),
            /*progress_value*/ 14,
            /*suppressed*/ false,
            /*animations_enabled*/ false
        ),
        0.0
    );

    // Suppression (e.g. ToolUse / Thinking / Compacting) prevents stall red.
    assert_eq!(
        stall.advance(
            t0 + Duration::from_secs(40),
            /*progress_value*/ 14,
            /*suppressed*/ true,
            /*animations_enabled*/ false
        ),
        0.0
    );
}

#[test]
fn shimmer_respects_graphemes_and_terminal_background() {
    let frame = |mode, ms, background| {
        let palette = SpinnerPalette::for_mode(mode, StdoutColorLevel::TrueColor, Some(background));
        render_glimmer_header(
            "检查 Rust…",
            Duration::from_millis(ms),
            mode,
            /*stalled_intensity*/ 0.0,
            palette,
        )
        .into_iter()
        .map(|span| format!("{} [{}]", span.content, span.style.fg.expect("foreground")))
        .collect::<Vec<_>>()
        .join(" ")
    };
    let dark = (20, 20, 20);
    let light = (240, 240, 240);
    insta::assert_snapshot!(
        [
            frame(BannerSpinnerMode::Requesting, /*ms*/ 550, dark),
            frame(BannerSpinnerMode::Requesting, /*ms*/ 800, light),
            frame(BannerSpinnerMode::Responding, /*ms*/ 2200, dark),
            frame(BannerSpinnerMode::ToolUse, /*ms*/ 0, dark),
            frame(BannerSpinnerMode::Compacting, /*ms*/ 2800, light),
            frame(BannerSpinnerMode::Compacting, /*ms*/ 2800, dark),
        ]
        .join("\n")
    );
}
