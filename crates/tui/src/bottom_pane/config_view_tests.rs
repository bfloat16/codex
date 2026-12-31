use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tokio::sync::mpsc::unbounded_channel;

use super::*;
use crate::render::renderable::Renderable;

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

fn render_view(view: &ConfigView, width: u16, height: u16) -> String {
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
fn renders_claude_code_style_two_column_config_panel() {
    let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
    let view = ConfigView::new(
        sample_items(),
        AppEventSender::new(tx_raw),
        crate::keymap::RuntimeKeymap::defaults().list,
    );
    insta::assert_snapshot!(render_view(&view, /*width*/ 72, /*height*/ 16));
}

#[test]
fn toggles_bool_cycles_enum_filters_and_opens_submenu() {
    let (tx_raw, mut rx) = unbounded_channel::<AppEvent>();
    let mut view = ConfigView::new(
        sample_items(),
        AppEventSender::new(tx_raw),
        crate::keymap::RuntimeKeymap::defaults().list,
    );

    view.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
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
    assert_eq!(view.focus, Focus::List);
    view.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!view.is_complete());
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::OpenConfigSubmenu(ConfigSettingId::Theme))
    ));
}

#[test]
fn tabs_require_header_focus_and_wrap_in_both_directions() {
    let (tx, _rx) = unbounded_channel();
    let mut view = ConfigView::new(
        sample_items(),
        AppEventSender::new(tx),
        crate::keymap::RuntimeKeymap::defaults().list,
    );
    for (code, focus, tab) in [
        (KeyCode::Up, Focus::Tabs, ConfigTab::Config),
        (KeyCode::Left, Focus::Tabs, ConfigTab::Status),
        (KeyCode::BackTab, Focus::Tabs, ConfigTab::Stats),
        (KeyCode::Left, Focus::Tabs, ConfigTab::Usage),
        (KeyCode::Right, Focus::Tabs, ConfigTab::Stats),
        (KeyCode::Tab, Focus::Tabs, ConfigTab::Status),
        (KeyCode::Right, Focus::Tabs, ConfigTab::Config),
        (KeyCode::Down, Focus::Search, ConfigTab::Config),
        (KeyCode::Enter, Focus::List, ConfigTab::Config),
        (KeyCode::Up, Focus::Search, ConfigTab::Config),
    ] {
        view.handle_key_event(KeyEvent::new(code, KeyModifiers::NONE));
        assert_eq!((view.focus, view.tab()), (focus, tab));
    }
}

#[test]
fn search_edits_at_cursor_and_esc_clears_before_leaving() {
    let (tx, _rx) = unbounded_channel();
    let mut view = ConfigView::new(
        sample_items(),
        AppEventSender::new(tx),
        crate::keymap::RuntimeKeymap::defaults().list,
    );
    assert!(view.handle_paste("  thme\n".into()));
    for code in [
        KeyCode::Down,
        KeyCode::Left,
        KeyCode::Left,
        KeyCode::Char('e'),
    ] {
        view.handle_key_event(KeyEvent::new(code, KeyModifiers::NONE));
    }
    assert_eq!(view.search.text(), "theme");
    assert_eq!(view.filtered_indices, vec![3]);
    for (focus, closed) in [
        (Focus::Search, false),
        (Focus::List, false),
        (Focus::List, true),
    ] {
        view.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(
            (view.focus, view.is_complete(), view.search.text()),
            (focus, closed, "")
        );
    }
}

#[test]
fn narrow_screen_keeps_selection_and_hints_visible() {
    let (tx, _rx) = unbounded_channel();
    let mut view = ConfigView::new(
        sample_items(),
        AppEventSender::new(tx),
        crate::keymap::RuntimeKeymap::defaults().list,
    );
    render_view(&view, /*width*/ 72, /*height*/ 30);
    for code in [KeyCode::Down, KeyCode::End, KeyCode::Up] {
        view.handle_key_event(KeyEvent::new(code, KeyModifiers::NONE));
    }
    insta::assert_snapshot!(render_view(&view, /*width*/ 32, /*height*/ 14));
}
