use super::*;

#[test]
fn frame_tick_must_be_nonzero() {
    assert!(FRAME_TICK_DEFAULT.as_millis() > 0);
}
