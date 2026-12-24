use pretty_assertions::assert_eq;

use super::PermissionRequestDecision;
use super::resolve_permission_request_decision;

#[test]
fn permission_request_deny_overrides_earlier_allow() {
    let decisions = [
        PermissionRequestDecision::Allow,
        PermissionRequestDecision::Deny {
            message: "repo deny".to_string(),
        },
    ];

    assert_eq!(
        resolve_permission_request_decision(decisions.iter()),
        Some(PermissionRequestDecision::Deny {
            message: "repo deny".to_string(),
        })
    );
}

#[test]
fn permission_request_returns_allow_when_no_handler_denies() {
    let decisions = [
        PermissionRequestDecision::Allow,
        PermissionRequestDecision::Allow,
    ];

    assert_eq!(
        resolve_permission_request_decision(decisions.iter()),
        Some(PermissionRequestDecision::Allow)
    );
}

#[test]
fn permission_request_returns_none_when_no_handler_decides() {
    let decisions = Vec::<PermissionRequestDecision>::new();

    assert_eq!(resolve_permission_request_decision(decisions.iter()), None);
}
