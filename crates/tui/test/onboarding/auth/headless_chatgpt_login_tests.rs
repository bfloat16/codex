use super::*;
use pretty_assertions::assert_eq;
use std::sync::Arc;
use std::sync::RwLock;

fn pending_device_code_state(request_id: &str) -> Arc<RwLock<SignInState>> {
    Arc::new(RwLock::new(SignInState::ChatGptDeviceCode(
        ContinueWithDeviceCodeState::pending(request_id.to_string()),
    )))
}

#[test]
fn device_code_attempt_matches_only_for_matching_request_id() {
    let state = SignInState::ChatGptDeviceCode(ContinueWithDeviceCodeState::pending(
        "request-1".to_string(),
    ));

    assert_eq!(device_code_attempt_matches(&state, "request-1"), true);
    assert_eq!(device_code_attempt_matches(&state, "request-2"), false);
    assert_eq!(
        device_code_attempt_matches(&SignInState::PickMode, "request-1"),
        false
    );
}

#[test]
fn set_device_code_state_for_active_attempt_updates_only_when_active() {
    let request_frame = crate::tui::FrameRequester::test_dummy();
    let sign_in_state = pending_device_code_state("request-1");

    assert_eq!(
        set_device_code_state_for_active_attempt(
            &sign_in_state,
            &request_frame,
            "request-1",
            ContinueWithDeviceCodeState::ready(
                "request-1".to_string(),
                "login-1".to_string(),
                "https://example.com/device".to_string(),
                "ABCD-EFGH".to_string(),
            ),
        ),
        true
    );
    assert!(matches!(
        &*sign_in_state.read().unwrap(),
        SignInState::ChatGptDeviceCode(state) if state.login_id() == Some("login-1")
    ));

    let sign_in_state = pending_device_code_state("request-2");
    assert_eq!(
        set_device_code_state_for_active_attempt(
            &sign_in_state,
            &request_frame,
            "request-1",
            ContinueWithDeviceCodeState::ready(
                "request-1".to_string(),
                "login-1".to_string(),
                "https://example.com/device".to_string(),
                "ABCD-EFGH".to_string(),
            ),
        ),
        false
    );
    assert!(matches!(
        &*sign_in_state.read().unwrap(),
        SignInState::ChatGptDeviceCode(state) if state.login_id.is_none()
    ));
}

#[test]
fn set_device_code_error_for_active_attempt_updates_only_when_active() {
    let request_frame = crate::tui::FrameRequester::test_dummy();
    let error = Arc::new(RwLock::new(None));
    let sign_in_state = pending_device_code_state("request-1");

    assert_eq!(
        set_device_code_error_for_active_attempt(
            &sign_in_state,
            &request_frame,
            &error,
            "request-1",
            "device code unavailable".to_string(),
        ),
        true
    );
    assert!(matches!(
        &*sign_in_state.read().unwrap(),
        SignInState::PickMode
    ));
    assert_eq!(
        error.read().unwrap().as_deref(),
        Some("device code unavailable")
    );

    let error = Arc::new(RwLock::new(None));
    let sign_in_state = pending_device_code_state("request-2");
    assert_eq!(
        set_device_code_error_for_active_attempt(
            &sign_in_state,
            &request_frame,
            &error,
            "request-1",
            "device code unavailable".to_string(),
        ),
        false
    );
    assert!(matches!(
        &*sign_in_state.read().unwrap(),
        SignInState::ChatGptDeviceCode(_)
    ));
    assert_eq!(*error.read().unwrap(), None);
}
