use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tokio::sync::mpsc::unbounded_channel;

use super::*;

fn sample_items() -> Vec<ConfigSettingItem> {
    vec![
        ConfigSettingItem {
            id: ConfigSettingId::AutoCompactContext,
            label: "Auto-compact context",
            keywords: "compact context window tokens",
            kind: ConfigItemKind::Submenu {
                value: "gpt-5.4: default (245K)".to_string(),
            },
        },
        ConfigSettingItem {
            id: ConfigSettingId::Animations,
            label: "Animations",
            keywords: "motion shimmer spinner",
            kind: ConfigItemKind::Bool(true),
        },
        ConfigSettingItem {
            id: ConfigSettingId::AlternateScreen,
            label: "Alternate screen",
            keywords: "alt screen inline",
            kind: ConfigItemKind::Enum {
                selected: 0,
                options: vec!["auto", "always", "never"],
            },
        },
        ConfigSettingItem {
            id: ConfigSettingId::Theme,
            label: "Theme",
            keywords: "syntax highlighting color",
            kind: ConfigItemKind::Submenu {
                value: "default".to_string(),
            },
        },
    ]
}

fn render_view(view: &ConfigView, width: u16) -> String {
    let height = view.desired_height(width);
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal
        .draw(|frame| view.render(frame.area(), frame.buffer_mut()))
        .expect("draw");
    terminal.backend().to_string()
}

#[test]
fn renders_claude_code_style_two_column_config_panel() {
    let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
    let view = ConfigView::new(
        sample_items(),
        AppEventSender::new(tx_raw),
        crate::keymap::RuntimeKeymap::defaults().list,
    );
    insta::assert_snapshot!(render_view(&view, /*width*/ 72));
}

#[test]
fn toggles_bool_cycles_enum_filters_and_opens_submenu() {
    let (tx_raw, mut rx) = unbounded_channel::<AppEvent>();
    let mut view = ConfigView::new(
        sample_items(),
        AppEventSender::new(tx_raw),
        crate::keymap::RuntimeKeymap::defaults().list,
    );

    // Move to Animations (bool) and toggle with Space.
    view.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    view.handle_key_event(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::PersistConfigSetting(
            ConfigSettingUpdate::Animations(false)
        ))
    ));

    // Move to Alternate screen (enum) and cycle right -> "always".
    view.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    view.handle_key_event(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::PersistConfigSetting(
            ConfigSettingUpdate::AlternateScreen(AltScreenMode::Always)
        ))
    ));

    // Filter by "theme" and open Theme submenu with Enter.
    for ch in "theme".chars() {
        view.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    assert_eq!(view.filtered_indices.len(), 1);
    view.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(view.is_complete());
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::OpenConfigSubmenu(ConfigSettingId::Theme))
    ));
}
