use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use tokio::sync::mpsc::unbounded_channel;

use super::*;
use crate::render::renderable::Renderable;

fn sample_items() -> Vec<ConfigSettingItem> {
    vec![
        ConfigSettingItem {
            id: ConfigSettingId::AutoCompactContext,
            label: "Auto-compact context",
            keywords: "compact context window tokens",
            disabled_reason: None,
            kind: ConfigItemKind::Submenu {
                value: "gpt-5.4: default (245K)".to_string(),
            },
        },
        ConfigSettingItem {
            id: ConfigSettingId::Animations,
            label: "Animations",
            keywords: "motion shimmer spinner",
            disabled_reason: None,
            kind: ConfigItemKind::Bool(true),
        },
        ConfigSettingItem {
            id: ConfigSettingId::AlternateScreen,
            label: "Alternate screen",
            keywords: "alt screen inline",
            disabled_reason: None,
            kind: ConfigItemKind::Enum {
                selected: 0,
                options: vec!["auto", "always", "never"],
            },
        },
        ConfigSettingItem {
            id: ConfigSettingId::Theme,
            label: "Theme",
            keywords: "syntax highlighting color",
            disabled_reason: None,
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
fn dynamic_workflow_size_cycles_and_persists_typed_choices() {
    let (tx, mut rx) = unbounded_channel();
    let mut view = ConfigView::new(
        vec![ConfigSettingItem::workflow_size(WorkflowSize::Medium)],
        AppEventSender::new(tx),
        crate::keymap::RuntimeKeymap::defaults().list,
    );
    view.handle_key_event(KeyCode::Down.into());
    insta::assert_snapshot!(render_view(&view, /*width*/ 76, /*height*/ 12));
    for (key, expected) in [
        (KeyCode::Right, WorkflowSize::Large),
        (KeyCode::Right, WorkflowSize::Unrestricted),
        (KeyCode::Right, WorkflowSize::Small),
        (KeyCode::Left, WorkflowSize::Unrestricted),
    ] {
        view.handle_key_event(key.into());
        let AppEvent::PersistConfigSetting(update) = rx.try_recv().unwrap() else {
            panic!("expected a config write");
        };
        assert_eq!(update, ConfigSettingUpdate::WorkflowSize(expected));
    }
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
fn approval_alerts_follow_the_notification_filter_and_toggle_independently() {
    let (tx, mut rx) = unbounded_channel();
    let mut tui: codex_config::types::Tui =
        toml::from_str("notifications = false\napproval_bell = false").expect("TUI settings");
    let settings = &mut tui.notification_settings;
    let mut view = ConfigView::new(
        ConfigSettingItem::approval_notifications(settings).into(),
        AppEventSender::new(tx),
        crate::keymap::RuntimeKeymap::defaults().list,
    );
    view.handle_key_event(KeyCode::Down.into());
    insta::assert_snapshot!(render_view(&view, /*width*/ 56, /*height*/ 12), @r#"
    "                                                        "
    "  Settings  Status   Config   Usage   Stats             "
    "                                                        "
    "  ⌕ Search settings…                                    "
    "                                                        "
    "  › Approval bell                  off                  "
    "    Native approval notifications  on                   "
    "                                                        "
    "                                                        "
    "  Approval alerts are disabled by tui.notifications.    "
    "  ↑/↓ navigate · / search · Esc close                   "
    "                                                        "
    "#);
    for notifications in [
        Notifications::Enabled(false),
        Notifications::Custom(vec!["agent-turn-complete".into()]),
    ] {
        settings.notifications = notifications;
        view.refresh_items(
            ConfigSettingItem::approval_notifications(settings).into(),
            crate::keymap::RuntimeKeymap::defaults().list,
        );
        for code in [
            KeyCode::Home,
            KeyCode::Char(' '),
            KeyCode::Down,
            KeyCode::Char(' '),
        ] {
            view.handle_key_event(code.into());
        }
        assert!(rx.is_empty());
    }

    settings.notifications = Notifications::Custom(vec!["approval-requested".into()]);
    view.refresh_items(
        ConfigSettingItem::approval_notifications(settings).into(),
        crate::keymap::RuntimeKeymap::defaults().list,
    );
    for (key, expected) in [
        (KeyCode::Home, ConfigSettingUpdate::ApprovalBell(true)),
        (
            KeyCode::Down,
            ConfigSettingUpdate::ApprovalNativeNotifications(false),
        ),
    ] {
        view.handle_key_event(key.into());
        view.handle_key_event(KeyCode::Char(' ').into());
        let Ok(AppEvent::PersistConfigSetting(update)) = rx.try_recv() else {
            panic!("expected a settings update");
        };
        assert_eq!(update, expected);
    }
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

#[test]
fn disabled_settings_explain_why_and_stay_read_only() {
    let (tx, mut rx) = unbounded_channel();
    let mut items = sample_items();
    items[2].disabled_reason = Some("Disabled by --no-alt-screen.");
    items.extend([
        ConfigSettingItem {
            id: ConfigSettingId::Model,
            label: "Model",
            keywords: "model",
            disabled_reason: None,
            kind: ConfigItemKind::Submenu {
                value: "gpt-5.4".into(),
            },
        },
        ConfigSettingItem {
            id: ConfigSettingId::Effort,
            label: "Effort",
            keywords: "reasoning effort",
            disabled_reason: None,
            kind: ConfigItemKind::Submenu {
                value: "high".into(),
            },
        },
        ConfigSettingItem {
            id: ConfigSettingId::Personality,
            label: "Personality",
            keywords: "style",
            disabled_reason: Some("This model does not support personalities."),
            kind: ConfigItemKind::Submenu {
                value: "unsupported".into(),
            },
        },
    ]);
    let mut view = ConfigView::new(
        items.clone(),
        AppEventSender::new(tx),
        crate::keymap::RuntimeKeymap::defaults().list,
    );
    for code in [KeyCode::Down, KeyCode::Down, KeyCode::Down] {
        view.handle_key_event(code.into());
    }
    insta::assert_snapshot!(render_view(&view, /*width*/ 72, /*height*/ 18));
    let area = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 72, /*height*/ 18,
    );
    let mut buffer = Buffer::empty(area);
    view.render(area, &mut buffer);
    let mut dimmed = String::new();
    for cell in buffer.content() {
        if cell.modifier.contains(Modifier::DIM) {
            dimmed.push_str(cell.symbol());
        }
    }
    for text in ["Alternate screen", "auto", "Personality", "unsupported"] {
        assert!(dimmed.contains(text), "Expected {text} to be dimmed");
    }
    for code in [
        KeyCode::Right,
        KeyCode::Left,
        KeyCode::Enter,
        KeyCode::Char(' '),
    ] {
        view.handle_key_event(code.into());
        assert_eq!(view.items, items);
        assert!(rx.is_empty());
    }
    assert!(view.handle_paste("personality".into()));
    view.handle_key_event(KeyCode::Down.into());
    view.handle_key_event(KeyCode::Enter.into());
    assert!(rx.is_empty());
    insta::assert_snapshot!(
        "disabled_personality_narrow",
        render_view(&view, /*width*/ 28, /*height*/ 14)
    );
    assert!(view.handle_paste("reasoning".into()));
    view.handle_key_event(KeyCode::Down.into());
    view.handle_key_event(KeyCode::Enter.into());
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::OpenConfigSubmenu(ConfigSettingId::Effort))
    ));
}

#[test]
fn refresh_reenables_selected_setting_without_losing_search() {
    let (tx, mut rx) = unbounded_channel();
    let mut items = sample_items();
    items[1].disabled_reason = Some("Unavailable");
    let mut view = ConfigView::new(
        items.clone(),
        AppEventSender::new(tx),
        crate::keymap::RuntimeKeymap::defaults().list,
    );
    assert!(view.handle_paste("motion".into()));
    view.handle_key_event(KeyCode::Down.into());
    view.handle_key_event(KeyCode::Char(' ').into());
    assert_eq!(view.items, items);
    assert!(rx.is_empty());
    view.refresh_items(
        sample_items(),
        crate::keymap::RuntimeKeymap::defaults().list,
    );
    assert_eq!(view.search.text(), "motion");
    view.handle_key_event(KeyCode::Char(' ').into());
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::PersistConfigSetting(
            ConfigSettingUpdate::Animations(false)
        ))
    ));
}

#[cfg(target_os = "windows")]
#[test]
fn disabling_read_directory_cancels_the_open_prompt() {
    let (tx, rx) = unbounded_channel();
    let mut item = ConfigSettingItem {
        id: ConfigSettingId::SandboxAddReadDir,
        label: "Add sandbox read directory",
        keywords: "sandbox",
        disabled_reason: None,
        kind: ConfigItemKind::TextPrompt {
            value: "enter path…".into(),
            placeholder: "Path",
        },
    };
    let mut view = ConfigView::new(
        vec![item.clone()],
        AppEventSender::new(tx),
        crate::keymap::RuntimeKeymap::defaults().list,
    );
    view.handle_key_event(KeyCode::Down.into());
    view.handle_key_event(KeyCode::Enter.into());
    assert!(view.text_prompt.is_some());
    assert!(view.handle_paste(r"C:\data".into()));
    item.disabled_reason = Some("Enable the Windows sandbox first.");
    view.refresh_items(vec![item], crate::keymap::RuntimeKeymap::defaults().list);
    assert!(view.text_prompt.is_none());
    view.handle_key_event(KeyCode::Enter.into());
    assert!(view.text_prompt.is_none());
    assert!(rx.is_empty());
    assert!(!view.is_complete());
}
