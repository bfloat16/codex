use super::OnboardingScreen;
use super::Step;
use super::StepStateProvider;
use super::TextEntryContext;
use super::discard_pending_input_on_trust_step_transition;
use super::persist_selected_trust;
use super::suppress_quit_while_typing;
use crate::onboarding::onboarding_screen::KeyboardHandler;
use crate::onboarding::trust_directory::TrustDirectorySelection;
use crate::onboarding::trust_directory::TrustDirectoryWidget;
use crate::tui::FrameRequester;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use std::path::PathBuf;

#[test]
fn suppresses_printable_quit_key_during_api_key_entry() {
    let suppressed = suppress_quit_while_typing(
        KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
        TextEntryContext {
            active: true,
            has_text: true,
        },
    );
    assert!(suppressed);
}

#[test]
fn does_not_suppress_printable_quit_key_when_api_key_input_is_empty() {
    let suppressed = suppress_quit_while_typing(
        KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
        TextEntryContext {
            active: true,
            has_text: false,
        },
    );
    assert!(!suppressed);
}

#[test]
fn does_not_suppress_control_quit_key_during_api_key_entry() {
    let suppressed = suppress_quit_while_typing(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
        TextEntryContext {
            active: true,
            has_text: true,
        },
    );
    assert!(!suppressed);
}

#[test]
fn does_not_suppress_when_not_in_api_key_entry() {
    let suppressed = suppress_quit_while_typing(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        TextEntryContext {
            active: false,
            has_text: true,
        },
    );
    assert!(!suppressed);
}

#[test]
fn buffered_enter_is_discarded_when_trust_step_becomes_active() {
    let mut onboarding_screen = OnboardingScreen {
        request_frame: FrameRequester::test_dummy(),
        steps: vec![Step::TrustDirectory(TrustDirectoryWidget {
            cwd: PathBuf::from("/workspace/project"),
            trust_target: PathBuf::from("/workspace/project"),
            show_windows_create_sandbox_hint: false,
            should_quit: false,
            selection: None,
            highlighted: TrustDirectorySelection::Trust,
            error: None,
        })],
        remote_trust_key: None,
        is_done: false,
        should_exit: false,
    };

    let mut buffered_keys = vec![KeyEvent::from(KeyCode::Enter)];
    let mut trust_step_was_active = false;
    let mut drain_count = 0;
    discard_pending_input_on_trust_step_transition(
        &onboarding_screen,
        &mut trust_step_was_active,
        |_| {
            drain_count += 1;
            buffered_keys.clear();
            Ok(())
        },
    )
    .expect("discard buffered trust input");
    for key in buffered_keys {
        onboarding_screen.handle_key_event(key);
    }

    assert!(onboarding_screen.is_trust_step_active());
    let Step::TrustDirectory(widget) = &onboarding_screen.steps[0] else {
        panic!("trust step should remain present");
    };
    assert_eq!(widget.selection, None);
    assert_eq!(widget.highlighted, TrustDirectorySelection::Trust);

    let mut navigation_keys = vec![KeyEvent::from(KeyCode::Down)];
    discard_pending_input_on_trust_step_transition(
        &onboarding_screen,
        &mut trust_step_was_active,
        |_| {
            drain_count += 1;
            navigation_keys.clear();
            Ok(())
        },
    )
    .expect("retain fresh trust navigation");
    assert_eq!(drain_count, 1);
    onboarding_screen.handle_key_event(navigation_keys.remove(0));
    let Step::TrustDirectory(widget) = &onboarding_screen.steps[0] else {
        panic!("trust step should remain present");
    };
    assert_eq!(widget.highlighted, TrustDirectorySelection::Quit);
    onboarding_screen.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
    assert!(onboarding_screen.should_exit());
}

#[tokio::test]
async fn trust_persistence_failure_keeps_trust_step_in_progress() {
    let mut onboarding_screen = OnboardingScreen {
        request_frame: FrameRequester::test_dummy(),
        steps: vec![Step::TrustDirectory(TrustDirectoryWidget {
            cwd: PathBuf::from("/workspace/project"),
            trust_target: PathBuf::from("/workspace/project"),
            show_windows_create_sandbox_hint: false,
            should_quit: false,
            selection: Some(TrustDirectorySelection::Trust),
            highlighted: TrustDirectorySelection::Trust,
            error: None,
        })],
        remote_trust_key: None,
        is_done: false,
        should_exit: false,
    };

    let persisted = persist_selected_trust(&mut onboarding_screen, /*request_handle*/ None).await;

    assert!(!persisted);
    let Step::TrustDirectory(widget) = &onboarding_screen.steps[0] else {
        panic!("trust step should remain present");
    };
    assert_eq!(widget.selection, None);
    assert_eq!(widget.get_step_state(), super::StepState::InProgress);
    assert!(
        widget
            .error
            .as_deref()
            .is_some_and(|error| error.contains("app server unavailable"))
    );
}
