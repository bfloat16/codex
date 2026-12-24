use super::*;
use crossterm::event::Event;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::MouseButton;
use crossterm::event::MouseEvent;
use crossterm::event::MouseEventKind;
use pretty_assertions::assert_eq;
use std::task::Context;
use std::task::Poll;
use std::time::Duration;
use tokio::sync::broadcast;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_stream::StreamExt;

/// Simple fake event source for tests; feed events via the handle.
struct FakeEventSource {
    rx: mpsc::UnboundedReceiver<EventResult>,
    tx: mpsc::UnboundedSender<EventResult>,
}

struct FakeEventSourceHandle {
    broker: Arc<EventBroker<FakeEventSource>>,
}

impl FakeEventSource {
    fn new() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self { rx, tx }
    }
}

impl Default for FakeEventSource {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeEventSourceHandle {
    fn new(broker: Arc<EventBroker<FakeEventSource>>) -> Self {
        Self { broker }
    }

    fn send(&self, event: EventResult) {
        let mut state = self
            .broker
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(source) = state.active_event_source_mut() else {
            return;
        };
        let _ = source.tx.send(event);
    }
}

impl EventSource for FakeEventSource {
    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<EventResult>> {
        Pin::new(&mut self.get_mut().rx).poll_recv(cx)
    }
}

fn make_stream(
    broker: Arc<EventBroker<FakeEventSource>>,
    draw_rx: broadcast::Receiver<()>,
    terminal_focused: Arc<AtomicBool>,
) -> TuiEventStream<FakeEventSource> {
    TuiEventStream::new(
        broker,
        draw_rx,
        terminal_focused,
        #[cfg(unix)]
        crate::tui::job_control::SuspendContext::new(),
        #[cfg(unix)]
        ScreenSession::new(),
    )
}

type SetupState = (
    Arc<EventBroker<FakeEventSource>>,
    FakeEventSourceHandle,
    broadcast::Sender<()>,
    broadcast::Receiver<()>,
    Arc<AtomicBool>,
);

fn setup() -> SetupState {
    let source = FakeEventSource::new();
    let broker = Arc::new(EventBroker::new());
    *broker.state.lock().unwrap() = EventBrokerState::Running(source);
    let handle = FakeEventSourceHandle::new(broker.clone());

    let (draw_tx, draw_rx) = broadcast::channel(1);
    let terminal_focused = Arc::new(AtomicBool::new(true));
    (broker, handle, draw_tx, draw_rx, terminal_focused)
}

#[tokio::test(flavor = "current_thread")]
async fn key_event_skips_unmapped() {
    let (broker, handle, _draw_tx, draw_rx, terminal_focused) = setup();
    let mut stream = make_stream(broker, draw_rx, terminal_focused);

    handle.send(Ok(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Right),
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    })));
    handle.send(Ok(Event::Key(KeyEvent::new(
        KeyCode::Char('a'),
        KeyModifiers::NONE,
    ))));

    let next = stream.next().await.unwrap();
    match next {
        TuiEvent::Key(key) => {
            assert_eq!(key, KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        }
        other => panic!("expected key event, got {other:?}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn focus_lost_is_forwarded_and_updates_terminal_state() {
    let (broker, handle, _draw_tx, draw_rx, terminal_focused) = setup();
    let mut stream = make_stream(broker, draw_rx, terminal_focused.clone());

    handle.send(Ok(Event::FocusLost));

    assert!(matches!(stream.next().await, Some(TuiEvent::FocusLost)));
    assert!(!terminal_focused.load(Ordering::Relaxed));
}

#[tokio::test(flavor = "current_thread")]
async fn focus_lost_consumed_by_startup_remains_visible_to_the_tui() {
    let (broker, handle, _draw_tx, draw_rx, terminal_focused) = setup();
    let mut tui = crate::tui::test_support::make_test_tui().expect("test tui");
    tui.terminal_focused = terminal_focused.clone();
    let mut startup_events = make_stream(broker, draw_rx, terminal_focused);

    assert!(tui.is_terminal_focused());
    handle.send(Ok(Event::FocusLost));

    assert!(matches!(
        startup_events.next().await,
        Some(TuiEvent::FocusLost)
    ));
    assert!(!tui.is_terminal_focused());
}

#[tokio::test(flavor = "current_thread")]
async fn focus_gained_preserves_already_queued_key() {
    let (broker, handle, _draw_tx, draw_rx, terminal_focused) = setup();
    terminal_focused.store(false, Ordering::Relaxed);
    let mut stream = make_stream(broker.clone(), draw_rx, terminal_focused.clone());
    let expected_key = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE);

    handle.send(Ok(Event::FocusGained));
    handle.send(Ok(Event::Key(expected_key)));

    assert!(matches!(stream.next().await, Some(TuiEvent::FocusGained)));
    assert!(terminal_focused.load(Ordering::Relaxed));
    assert!(matches!(
        &*broker
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        EventBrokerState::Running(_)
    ));

    let next = timeout(Duration::from_millis(/*millis*/ 100), stream.next())
        .await
        .expect("focus handling discarded an already queued key");

    match next {
        Some(TuiEvent::Key(key)) => assert_eq!(key, expected_key),
        other => panic!("expected queued key event, got {other:?}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn draw_and_key_events_yield_both() {
    let (broker, handle, draw_tx, draw_rx, terminal_focused) = setup();
    let mut stream = make_stream(broker, draw_rx, terminal_focused);

    let expected_key = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
    let _ = draw_tx.send(());
    handle.send(Ok(Event::Key(expected_key)));

    let first = stream.next().await.unwrap();
    let second = stream.next().await.unwrap();

    let mut saw_draw = false;
    let mut saw_key = false;
    for event in [first, second] {
        match event {
            TuiEvent::Draw => {
                saw_draw = true;
            }
            TuiEvent::Key(key) => {
                assert_eq!(key, expected_key);
                saw_key = true;
            }
            other => panic!("expected draw or key event, got {other:?}"),
        }
    }

    assert!(saw_draw && saw_key, "expected both draw and key events");
}

#[tokio::test(flavor = "current_thread")]
async fn lagged_draw_maps_to_draw() {
    let (broker, _handle, draw_tx, draw_rx, terminal_focused) = setup();
    let mut stream = make_stream(broker, draw_rx.resubscribe(), terminal_focused);

    // Fill channel to force Lagged on the receiver.
    let _ = draw_tx.send(());
    let _ = draw_tx.send(());

    let first = stream.next().await;
    assert!(matches!(first, Some(TuiEvent::Draw)));
}

#[tokio::test(flavor = "current_thread")]
async fn resize_event_maps_to_resize() {
    let (broker, handle, _draw_tx, draw_rx, terminal_focused) = setup();
    let mut stream = make_stream(broker, draw_rx, terminal_focused);

    handle.send(Ok(Event::Resize(80, 24)));

    let next = stream.next().await;
    assert!(matches!(
        next,
        Some(TuiEvent::Resize(ratatui::layout::Size {
            width: 80,
            height: 24
        }))
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn vertical_mouse_wheel_maps_to_scroll_and_ignored_events_yield_to_draws() {
    let (broker, handle, draw_tx, draw_rx, terminal_focused) = setup();
    let mut stream = make_stream(broker, draw_rx, terminal_focused);
    stream.poll_draw_first = false;

    handle.send(Ok(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Right),
        column: 3,
        row: 4,
        modifiers: KeyModifiers::NONE,
    })));
    for column in 0..=MAX_SKIPPED_EVENTS_PER_POLL {
        handle.send(Ok(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Right),
            column: column as u16,
            row: 0,
            modifiers: KeyModifiers::NONE,
        })));
    }
    handle.send(Ok(Event::Mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 5,
        row: 6,
        modifiers: KeyModifiers::NONE,
    })));
    handle.send(Ok(Event::Mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 7,
        row: 8,
        modifiers: KeyModifiers::NONE,
    })));
    draw_tx.send(()).expect("send draw");

    let first = stream.next().await;
    let second = stream.next().await;
    let third = stream.next().await;
    assert!(matches!(first, Some(TuiEvent::Draw)));
    assert!(matches!(
        second,
        Some(TuiEvent::MouseScroll(MouseScrollEvent {
            direction: MouseScrollDirection::Up,
            column: 5,
            row: 6,
        }))
    ));
    assert!(matches!(
        third,
        Some(TuiEvent::MouseScroll(MouseScrollEvent {
            direction: MouseScrollDirection::Down,
            column: 7,
            row: 8,
        }))
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn pointer_motion_and_left_drag_map_to_interactions() {
    let (broker, handle, _draw_tx, draw_rx, terminal_focused) = setup();
    let mut stream = make_stream(broker, draw_rx, terminal_focused);

    handle.send(Ok(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 1,
        row: 2,
        modifiers: KeyModifiers::SHIFT,
    })));
    for kind in [
        MouseEventKind::Moved,
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Drag(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        handle.send(Ok(Event::Mouse(MouseEvent {
            kind,
            column: 5,
            row: 6,
            modifiers: KeyModifiers::NONE,
        })));
    }

    assert!(matches!(
        stream.next().await,
        Some(TuiEvent::MouseInteraction(MouseInteractionEvent {
            kind: MouseInteractionKind::Move,
            column: 5,
            row: 6,
        }))
    ));
    assert!(matches!(
        stream.next().await,
        Some(TuiEvent::MouseInteraction(MouseInteractionEvent {
            kind: MouseInteractionKind::LeftDown,
            column: 5,
            row: 6,
        }))
    ));
    assert!(matches!(
        stream.next().await,
        Some(TuiEvent::MouseInteraction(MouseInteractionEvent {
            kind: MouseInteractionKind::LeftDrag,
            column: 5,
            row: 6,
        }))
    ));
    assert!(matches!(
        stream.next().await,
        Some(TuiEvent::MouseInteraction(MouseInteractionEvent {
            kind: MouseInteractionKind::LeftUp,
            column: 5,
            row: 6,
        }))
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn error_or_eof_ends_stream() {
    let (broker, handle, _draw_tx, draw_rx, terminal_focused) = setup();
    let mut stream = make_stream(broker, draw_rx, terminal_focused);

    handle.send(Err(std::io::Error::other("boom")));

    let next = stream.next().await;
    assert!(next.is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn resume_wakes_paused_stream() {
    let (broker, handle, _draw_tx, draw_rx, terminal_focused) = setup();
    let mut stream = make_stream(broker.clone(), draw_rx, terminal_focused);

    broker.pause_events();

    let task = tokio::spawn(async move { stream.next().await });
    tokio::task::yield_now().await;

    broker.resume_events();
    let expected_key = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE);
    handle.send(Ok(Event::Key(expected_key)));

    let event = timeout(Duration::from_millis(100), task)
        .await
        .expect("timed out waiting for resumed event")
        .expect("join failed");
    match event {
        Some(TuiEvent::Key(key)) => assert_eq!(key, expected_key),
        other => panic!("expected key event, got {other:?}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn resume_wakes_pending_stream() {
    let (broker, handle, _draw_tx, draw_rx, terminal_focused) = setup();
    let mut stream = make_stream(broker.clone(), draw_rx, terminal_focused);

    let task = tokio::spawn(async move { stream.next().await });
    tokio::task::yield_now().await;

    broker.pause_events();
    broker.resume_events();
    let expected_key = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE);
    handle.send(Ok(Event::Key(expected_key)));

    let event = timeout(Duration::from_millis(100), task)
        .await
        .expect("timed out waiting for resumed event")
        .expect("join failed");
    match event {
        Some(TuiEvent::Key(key)) => assert_eq!(key, expected_key),
        other => panic!("expected key event, got {other:?}"),
    }
}
