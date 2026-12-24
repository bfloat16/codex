use std::collections::HashMap;

use pretty_assertions::assert_eq;

use super::*;

#[tokio::test]
async fn default_provider_requests_local_environment_when_url_is_missing() {
    let provider = DefaultEnvironmentProvider::new(/*exec_server_url*/ None);
    let snapshot = provider.snapshot().await.expect("environments");
    let EnvironmentProviderSnapshot {
        environments,
        default,
        include_local,
    } = snapshot;
    let environments: HashMap<_, _> = environments.into_iter().collect();

    assert!(include_local);
    assert!(!environments.contains_key(LOCAL_ENVIRONMENT_ID));
    assert!(!environments.contains_key(REMOTE_ENVIRONMENT_ID));
    assert_eq!(
        default,
        EnvironmentDefault::EnvironmentId(LOCAL_ENVIRONMENT_ID.to_string())
    );
}

#[tokio::test]
async fn default_provider_requests_local_environment_when_url_is_empty() {
    let provider = DefaultEnvironmentProvider::new(Some(String::new()));
    let snapshot = provider.snapshot().await.expect("environments");
    let EnvironmentProviderSnapshot {
        environments,
        default,
        include_local,
    } = snapshot;
    let environments: HashMap<_, _> = environments.into_iter().collect();

    assert!(include_local);
    assert!(!environments.contains_key(LOCAL_ENVIRONMENT_ID));
    assert!(!environments.contains_key(REMOTE_ENVIRONMENT_ID));
    assert_eq!(
        default,
        EnvironmentDefault::EnvironmentId(LOCAL_ENVIRONMENT_ID.to_string())
    );
}

#[tokio::test]
async fn default_provider_omits_local_environment_for_none_value() {
    let provider = DefaultEnvironmentProvider::new(Some("none".to_string()));
    let snapshot = provider.snapshot().await.expect("environments");
    let EnvironmentProviderSnapshot {
        environments,
        default,
        include_local,
    } = snapshot;
    let environments: HashMap<_, _> = environments.into_iter().collect();

    assert!(!include_local);
    assert!(!environments.contains_key(LOCAL_ENVIRONMENT_ID));
    assert!(!environments.contains_key(REMOTE_ENVIRONMENT_ID));
    assert_eq!(default, EnvironmentDefault::Disabled);
}

#[tokio::test]
async fn default_provider_adds_remote_environment_for_websocket_url() {
    let provider = DefaultEnvironmentProvider::new(Some("ws://127.0.0.1:8765".to_string()));
    let snapshot = provider.snapshot().await.expect("environments");
    let EnvironmentProviderSnapshot {
        environments,
        default,
        include_local,
    } = snapshot;
    let environments: HashMap<_, _> = environments.into_iter().collect();

    assert!(!include_local);
    assert!(!environments.contains_key(LOCAL_ENVIRONMENT_ID));
    assert!(matches!(
        &environments[REMOTE_ENVIRONMENT_ID],
        ExecServerTransportParams::WebSocketUrl { websocket_url, .. }
            if websocket_url == "ws://127.0.0.1:8765"
    ));
    assert_eq!(
        default,
        EnvironmentDefault::EnvironmentId(REMOTE_ENVIRONMENT_ID.to_string())
    );
}

#[test]
fn normalizes_exec_server_url() {
    assert_eq!(
        normalize_exec_server_url(Some(" ws://127.0.0.1:8765 ".to_string())),
        (Some("ws://127.0.0.1:8765".to_string()), false)
    );
}
