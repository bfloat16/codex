use super::StartupHooksReviewSelection;
use super::review_is_needed;
use super::selected_choice;
use super::selection_view;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::BottomPaneView;
use crate::keymap::RuntimeKeymap;
use crate::render::renderable::Renderable;
use crate::test_support::PathBufExt;
use crate::test_support::test_path_buf;
use codex_app_server_protocol::HookEventName;
use codex_app_server_protocol::HookHandlerMetadata;
use codex_app_server_protocol::HookMetadata;
use codex_app_server_protocol::HookSource;
use codex_app_server_protocol::HookTrustStatus;
use codex_app_server_protocol::HooksListEntry;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use insta::assert_snapshot;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tokio::sync::mpsc::unbounded_channel;

fn hook(key: &str, trust_status: HookTrustStatus) -> HookMetadata {
    HookMetadata {
        key: key.to_string(),
        event_name: HookEventName::PreToolUse,
        handler: HookHandlerMetadata::Command {
            command: "/tmp/hook.sh".to_string(),
            r#async: false,
        },
        is_managed: false,
        matcher: Some("Bash".to_string()),
        timeout_sec: 30,
        status_message: None,
        additional_context_limit: None,
        source_path: test_path_buf("/tmp/hooks.json").abs(),
        source: HookSource::User,
        plugin_id: None,
        display_order: 0,
        enabled: false,
        current_hash: format!("sha256:{key}"),
        trust_status,
    }
}

fn entry() -> HooksListEntry {
    HooksListEntry {
        cwd: test_path_buf("/tmp"),
        hooks: vec![
            hook("path:new", HookTrustStatus::Untrusted),
            hook("path:changed", HookTrustStatus::Modified),
        ],
        warnings: Vec::new(),
        errors: Vec::new(),
    }
}

fn render_lines(view: &crate::bottom_pane::ListSelectionView, width: u16) -> String {
    let height = view.desired_height(width);
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    view.render(area, &mut buf);

    (0..area.height)
        .map(|row| {
            let rendered = (0..area.width)
                .map(|col| {
                    let symbol = buf[(area.x + col, area.y + row)].symbol();
                    if symbol.is_empty() {
                        " ".to_string()
                    } else {
                        symbol.to_string()
                    }
                })
                .collect::<String>();
            rendered.trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn bypass_hook_trust_suppresses_startup_review() {
    assert!(!review_is_needed(/*bypass_hook_trust*/ true, &entry()));
}

#[test]
fn untrusted_hooks_need_review_without_bypass() {
    assert!(review_is_needed(/*bypass_hook_trust*/ false, &entry()));
}

#[test]
fn fragmented_terminal_response_cannot_grant_startup_hook_trust() {
    let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
    let keymap = RuntimeKeymap::defaults();
    let mut view = selection_view(
        &entry(),
        /*trust_all_error*/ None,
        /*trusting_all*/ false,
        AppEventSender::new(tx_raw),
        &keymap,
    );

    // A delayed OSC reply can lose its escape prefix in the protected-screen input drain.
    for character in "20;rgb:2222/ffff/ffff".chars() {
        view.handle_key_event(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
        assert_ne!(
            selected_choice(&mut view),
            Some(StartupHooksReviewSelection::TrustAllAndContinue)
        );
    }

    assert_eq!(view.selected_index(), Some(1));
    view.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        selected_choice(&mut view),
        Some(StartupHooksReviewSelection::TrustAllAndContinue)
    );
}

#[test]
fn non_trust_startup_hook_shortcuts_remain_immediate() {
    let keymap = RuntimeKeymap::defaults();
    for (shortcut, expected) in [
        ('1', StartupHooksReviewSelection::ReviewHooks),
        ('3', StartupHooksReviewSelection::ContinueWithoutTrusting),
    ] {
        let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
        let mut view = selection_view(
            &entry(),
            /*trust_all_error*/ None,
            /*trusting_all*/ false,
            AppEventSender::new(tx_raw),
            &keymap,
        );

        view.handle_key_event(KeyEvent::new(KeyCode::Char(shortcut), KeyModifiers::NONE));
        assert_eq!(selected_choice(&mut view), Some(expected));
    }
}

#[test]
fn renders_prompt() {
    let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
    let keymap = RuntimeKeymap::defaults();
    let view = selection_view(
        &entry(),
        /*trust_all_error*/ None,
        /*trusting_all*/ false,
        AppEventSender::new(tx_raw),
        &keymap,
    );

    assert_snapshot!(
        "startup_hooks_review_prompt",
        render_lines(&view, /*width*/ 80)
    );
}

#[test]
fn renders_prompt_with_trust_error() {
    let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
    let keymap = RuntimeKeymap::defaults();
    let view = selection_view(
        &entry(),
        Some(
            "Failed to trust hooks: config/batchWrite failed in TUI: Invalid configuration: features.fast_mode=true is not supported; allowed set [fast_mode=false]",
        ),
        /*trusting_all*/ false,
        AppEventSender::new(tx_raw),
        &keymap,
    );

    assert_snapshot!(
        "startup_hooks_review_prompt_with_trust_error",
        render_lines(&view, /*width*/ 62)
    );
}
