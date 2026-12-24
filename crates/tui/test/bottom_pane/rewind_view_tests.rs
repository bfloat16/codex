use super::*;
use crate::app_event::AppEvent;
use crate::keymap::RuntimeKeymap;
use pretty_assertions::assert_eq;
use std::sync::Arc;
use std::sync::Mutex;
use tokio::sync::mpsc::unbounded_channel;

#[test]
fn rewind_view_summarize_option_accepts_inline_feedback() {
    let (tx, _rx) = unbounded_channel::<AppEvent>();
    let sender = AppEventSender::new(tx);
    let captured: Arc<Mutex<Option<Option<String>>>> = Arc::new(Mutex::new(None));
    let captured_clone = Arc::clone(&captured);

    let mut view = RewindView::new(
        RewindViewParams::Restore {
            view_id: "test-restore",
            prompt: "selected message".to_string(),
            options: vec![
                RewindRestoreOption {
                    label: "Restore conversation".to_string(),
                    details: Vec::new(),
                    input_placeholder: None,
                    input_value: String::new(),
                    action: Box::new(|_, _| {}),
                },
                RewindRestoreOption {
                    label: "Summarize from here".to_string(),
                    details: Vec::new(),
                    input_placeholder: Some("add context (optional)"),
                    input_value: String::new(),
                    action: Box::new(move |_, feedback| {
                        *captured_clone.lock().expect("lock") = Some(feedback);
                    }),
                },
            ],
            warning: Line::from("warning"),
            on_cancel: Box::new(|_| {}),
        },
        sender,
        RuntimeKeymap::defaults().list,
    );

    // Move to "Summarize from here", type feedback with a typo + Backspace, then press Enter.
    view.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    for ch in "keep apiX".chars() {
        view.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    view.handle_key_event(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    view.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

    assert!(view.is_complete());
    assert_eq!(
        *captured.lock().expect("lock"),
        Some(Some("keep api".to_string()))
    );
}

#[test]
fn rewind_view_inline_input_supports_paste_ctrl_w_and_ctrl_u() {
    let (tx, _rx) = unbounded_channel::<AppEvent>();
    let sender = AppEventSender::new(tx);
    let captured: Arc<Mutex<Option<Option<String>>>> = Arc::new(Mutex::new(None));
    let captured_clone = Arc::clone(&captured);

    let mut view = RewindView::new(
        RewindViewParams::Restore {
            view_id: "test-restore",
            prompt: "selected message".to_string(),
            options: vec![RewindRestoreOption {
                label: "Summarize from here".to_string(),
                details: Vec::new(),
                input_placeholder: Some("add context (optional)"),
                input_value: String::new(),
                action: Box::new(move |_, feedback| {
                    *captured_clone.lock().expect("lock") = Some(feedback);
                }),
            }],
            warning: Line::from("warning"),
            on_cancel: Box::new(|_| {}),
        },
        sender,
        RuntimeKeymap::defaults().list,
    );

    assert!(view.handle_paste("line one\nline two\textra".to_string()));
    view.handle_key_event(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
    view.handle_key_event(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert!(view.handle_paste("final focus".to_string()));
    view.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

    assert_eq!(
        *captured.lock().expect("lock"),
        Some(Some("final focus".to_string()))
    );
}
