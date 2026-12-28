use std::time::Duration;
use std::time::Instant;

use pretty_assertions::assert_eq;

use super::*;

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
    let active = ThinkingPhase::Active { started_at: t0 };
    assert_eq!(
        active.display_at(t0 + Duration::from_secs(5)),
        ThinkingDisplay::Active {
            label: "thinking",
            elapsed: Duration::from_secs(5),
        }
    );
    assert_eq!(
        active.display_at(t0 + Duration::from_secs(15)),
        ThinkingDisplay::Active {
            label: "still thinking",
            elapsed: Duration::from_secs(15),
        }
    );
    assert_eq!(
        active.display_at(t0 + Duration::from_secs(30)),
        ThinkingDisplay::Active {
            label: "thinking more",
            elapsed: Duration::from_secs(30),
        }
    );
    assert_eq!(
        active.display_at(t0 + Duration::from_secs(45)),
        ThinkingDisplay::Active {
            label: "thinking some more",
            elapsed: Duration::from_secs(45),
        }
    );
    assert_eq!(
        active.display_at(t0 + Duration::from_secs(60)),
        ThinkingDisplay::Active {
            label: "almost done thinking",
            elapsed: Duration::from_secs(60),
        }
    );

    // Short thinking (<2s) stays in "thinking" until 2s, then shows "thought for 1s" for 2s.
    let short_done = ThinkingPhase::Finished {
        started_at: t0,
        ended_at: t0 + Duration::from_millis(400),
    };
    assert_eq!(
        short_done.display_at(t0 + Duration::from_millis(1500)),
        ThinkingDisplay::Active {
            label: "thinking",
            elapsed: Duration::from_millis(1500),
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

    // Large gap (>=200): advances by 50 byte-units per 50ms step.
    let first = anim.advance(
        /*target_units*/ 400, t0, /*animations_enabled*/ true,
    );
    assert_eq!(first, 13);
    let second = anim.advance(
        /*target_units*/ 400,
        t0 + Duration::from_millis(50),
        /*animations_enabled*/ true,
    );
    assert_eq!(second, 25);

    // Reduced motion jumps straight to target.
    let reduced = anim.advance(
        /*target_units*/ 400,
        t0 + Duration::from_millis(60),
        /*animations_enabled*/ false,
    );
    assert_eq!(reduced, 100);

    // Resetting target to 0 clears displayed count immediately.
    assert_eq!(
        anim.advance(
            /*target_units*/ 0,
            t0 + Duration::from_millis(70),
            /*animations_enabled*/ true,
        ),
        0
    );
}

#[test]
fn suffix_progressively_drops_tokens_then_shrinks_thinking_on_narrow_widths() {
    let render_text = |width: usize| -> String {
        build_status_suffix_spans(
            "32s",
            BannerTransferDirection::Receiving,
            /*displayed_tokens*/ 1_240,
            ThinkingDisplay::Active {
                label: "thinking more",
                elapsed: Duration::from_secs(32),
            },
            width,
            /*animations_enabled*/ false,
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
    // Too narrow for "thinking more" -> shrinks to bare "thinking".
    assert_eq!(render_text(/*width*/ 18), "(32s · thinking)");
    // Too narrow even for bare "thinking" -> keeps elapsed time only.
    assert_eq!(render_text(/*width*/ 10), "(32s)");
}
