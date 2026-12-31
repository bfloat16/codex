use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tokio::sync::mpsc::unbounded_channel;

use super::*;

fn sample_entries() -> Vec<ModelAutoCompactEntry> {
    vec![
        ModelAutoCompactEntry {
            slug: "gpt-5.4".to_string(),
            display_name: "GPT-5.4".to_string(),
            is_current: true,
            context_window: Some(272_000),
            catalog_default_limit: None,
            configured_limit: None,
        },
        ModelAutoCompactEntry {
            slug: "claude-opus-4-6".to_string(),
            display_name: "Claude Opus 4.6".to_string(),
            is_current: false,
            context_window: Some(200_000),
            catalog_default_limit: None,
            configured_limit: Some(150_000),
        },
        ModelAutoCompactEntry {
            slug: "o3".to_string(),
            display_name: "o3".to_string(),
            is_current: false,
            context_window: Some(200_000),
            catalog_default_limit: None,
            configured_limit: Some(0),
        },
    ]
}

fn render_view(view: &AutoCompactConfigView, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal
        .draw(|frame| {
            view.render(
                crate::bottom_pane::full_screen::inset(frame.area()),
                frame.buffer_mut(),
            )
        })
        .expect("draw");
    terminal.backend().to_string()
}

#[test]
fn parses_token_limit_inputs() {
    assert_eq!(parse_token_limit_input("0"), Ok(0));
    assert_eq!(parse_token_limit_input("200000"), Ok(200_000));
    assert_eq!(parse_token_limit_input("200_000"), Ok(200_000));
    assert_eq!(parse_token_limit_input("160k"), Ok(160_000));
    assert_eq!(parse_token_limit_input("1.5m"), Ok(1_500_000));
    assert!(parse_token_limit_input("").is_err());
    assert!(parse_token_limit_input("-100").is_err());
    assert!(parse_token_limit_input("abc").is_err());
}

#[test]
fn renders_per_model_list_and_editor_snapshots() {
    let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
    let mut view = AutoCompactConfigView::new(
        sample_entries(),
        /*global_limit*/ None,
        AppEventSender::new(tx_raw),
        crate::keymap::RuntimeKeymap::defaults().list,
    );
    insta::assert_snapshot!(
        "model_list",
        render_view(&view, /*width*/ 74, /*height*/ 16)
    );

    view.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    insta::assert_snapshot!(
        "model_editor",
        render_view(&view, /*width*/ 74, /*height*/ 16)
    );
    view.handle_key_event(KeyCode::Up.into());
    insta::assert_snapshot!(
        "compact_editor",
        render_view(&view, /*width*/ 32, /*height*/ 8)
    );
}

#[test]
fn configures_custom_limit_disables_and_returns_to_config_menu() {
    let (tx_raw, mut rx) = unbounded_channel::<AppEvent>();
    let mut view = AutoCompactConfigView::new(
        sample_entries(),
        /*global_limit*/ None,
        AppEventSender::new(tx_raw),
        crate::keymap::RuntimeKeymap::defaults().list,
    );

    // Open editor for gpt-5.4, pick "Off (disable)" -> persists Some(0).
    view.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    view.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    view.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::PersistModelAutoCompactLimit {
            ref model,
            limit: Some(0)
        }) if model == "gpt-5.4"
    ));

    // Re-open editor for gpt-5.4, navigate to Custom (last choice), type "180k" and confirm.
    view.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let last_idx = view
        .editor
        .as_ref()
        .expect("editor open")
        .choices
        .len()
        .saturating_sub(1);
    view.editor.as_mut().expect("editor open").selected_choice = last_idx;
    view.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    for ch in "180k".chars() {
        view.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    view.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::PersistModelAutoCompactLimit {
            ref model,
            limit: Some(180_000)
        }) if model == "gpt-5.4"
    ));

    // Esc from model list returns to /config.
    view.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(view.is_complete());
}
