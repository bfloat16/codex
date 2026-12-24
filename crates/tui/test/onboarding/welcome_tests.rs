use super::*;
use crossterm::event::KeyCode;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

static VARIANT_A: [&str; 1] = ["frame-a"];
static VARIANT_B: [&str; 1] = ["frame-b"];
static VARIANTS: [&[&str]; 2] = [&VARIANT_A, &VARIANT_B];

fn row_containing(buf: &Buffer, needle: &str) -> Option<u16> {
    (0..buf.area.height).find(|&y| {
        let mut row = String::new();
        for x in 0..buf.area.width {
            row.push_str(buf[(x, y)].symbol());
        }
        row.contains(needle)
    })
}

#[test]
fn welcome_renders_animation_on_first_draw() {
    let widget = WelcomeWidget::new(
        /*is_logged_in*/ false,
        FrameRequester::test_dummy(),
        /*animations_enabled*/ true,
    );
    let area = Rect::new(0, 0, MIN_ANIMATION_WIDTH, MIN_ANIMATION_HEIGHT);
    let mut buf = Buffer::empty(area);
    let frame_lines = widget.animation.current_frame().lines().count() as u16;
    (&widget).render_ref(area, &mut buf);

    let welcome_row = row_containing(&buf, "Welcome");
    assert_eq!(welcome_row, Some(frame_lines + 1));
}

#[test]
fn welcome_skips_animation_below_height_breakpoint() {
    let widget = WelcomeWidget::new(
        /*is_logged_in*/ false,
        FrameRequester::test_dummy(),
        /*animations_enabled*/ true,
    );
    let area = Rect::new(0, 0, MIN_ANIMATION_WIDTH, MIN_ANIMATION_HEIGHT - 1);
    let mut buf = Buffer::empty(area);
    (&widget).render_ref(area, &mut buf);

    let welcome_row = row_containing(&buf, "Welcome");
    assert_eq!(welcome_row, Some(0));
}

#[test]
fn ctrl_dot_changes_animation_variant() {
    let mut widget = WelcomeWidget {
        is_logged_in: false,
        animation: AsciiAnimation::with_variants(
            FrameRequester::test_dummy(),
            &VARIANTS,
            /*variant_idx*/ 0,
        ),
        animations_enabled: true,
        animations_suppressed: Cell::new(false),
        layout_area: Cell::new(None),
    };

    let before = widget.animation.current_frame();
    widget.handle_key_event(KeyEvent::new(KeyCode::Char('.'), KeyModifiers::CONTROL));
    let after = widget.animation.current_frame();

    assert_ne!(
        before, after,
        "expected ctrl+. to switch welcome animation variant"
    );
}

#[test]
fn ctrl_shift_dot_changes_animation_variant() {
    let mut widget = WelcomeWidget {
        is_logged_in: false,
        animation: AsciiAnimation::with_variants(
            FrameRequester::test_dummy(),
            &VARIANTS,
            /*variant_idx*/ 0,
        ),
        animations_enabled: true,
        animations_suppressed: Cell::new(false),
        layout_area: Cell::new(None),
    };

    let before = widget.animation.current_frame();
    widget.handle_key_event(KeyEvent::new(
        KeyCode::Char('.'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));
    let after = widget.animation.current_frame();

    assert_ne!(
        before, after,
        "expected ctrl+shift+. to switch welcome animation variant"
    );
}
