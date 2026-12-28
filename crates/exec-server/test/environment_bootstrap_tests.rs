use codex_http_client::HttpClientFactory;
use codex_http_client::OutboundProxyPolicy;
use pretty_assertions::assert_eq;

use super::PreparedEnvironmentManager;
use super::PreparedEnvironmentSource;
use crate::DefaultEnvironmentProvider;
use crate::LOCAL_ENVIRONMENT_ID;
use crate::REMOTE_ENVIRONMENT_ID;
use crate::client_api::DEFAULT_REMOTE_EXEC_SERVER_CONNECT_TIMEOUT;
use crate::client_api::ExecServerTransportParams;
use crate::environment_provider::EnvironmentDefault;
use crate::environment_provider::EnvironmentProviderSnapshot;
use crate::remote::NoiseRendezvousEnvironmentConfig;

#[test]
fn prepared_remote_environment_is_detected_without_constructing_a_connection() {
    let prepared = PreparedEnvironmentManager {
        source: PreparedEnvironmentSource::Snapshot(EnvironmentProviderSnapshot {
            environments: vec![(
                REMOTE_ENVIRONMENT_ID.to_string(),
                ExecServerTransportParams::websocket_url(
                    "ws://username:password@executor.example/private?token=secret".to_string(),
                    DEFAULT_REMOTE_EXEC_SERVER_CONNECT_TIMEOUT,
                ),
            )],
            default: EnvironmentDefault::EnvironmentId(REMOTE_ENVIRONMENT_ID.to_string()),
            include_local: false,
        }),
    };

    assert!(prepared.default_environment_is_remote());

    let debug = format!("{prepared:?}");
    assert!(!debug.contains("username"));
    assert!(!debug.contains("password"));
    assert!(!debug.contains("executor.example"));
    assert!(!debug.contains("secret"));
}

#[test]
fn prepared_noise_environment_is_detected_before_http_policy_is_resolved() {
    let config = NoiseRendezvousEnvironmentConfig::new(
        "https://registry-user:registry-password@registry.example/api?access_token=query-secret#fragment-secret"
            .to_string(),
        "environment-requested".to_string(),
        "registry-token".to_string(),
        Some("workspace-123".to_string()),
    )
    .expect("Noise environment configuration");
    let prepared = PreparedEnvironmentManager {
        source: PreparedEnvironmentSource::Noise(config),
    };

    assert!(prepared.default_environment_is_remote());

    let debug = format!("{prepared:?}");
    assert!(debug.contains("<redacted>"));
    assert!(!debug.contains("registry-token"));
    assert!(!debug.contains("workspace-123"));
    assert!(!debug.contains("registry-user"));
    assert!(!debug.contains("registry-password"));
    assert!(!debug.contains("registry.example"));
    assert!(!debug.contains("query-secret"));
    assert!(!debug.contains("fragment-secret"));
}

#[test]
fn prepared_noise_environment_rejects_invalid_configuration() {
    let invalid_configs = [
        ("", "environment-requested", "registry-token", None),
        ("https://registry.example", "", "registry-token", None),
        (
            "https://registry.example",
            "environment-requested",
            "",
            None,
        ),
        (
            "https://registry.example",
            "environment-requested",
            "registry\ntoken",
            None,
        ),
        (
            "https://registry.example",
            "environment-requested",
            "registry-token",
            Some("workspace\n123"),
        ),
    ];

    for (registry_url, environment_id, auth_token, chatgpt_account_id) in invalid_configs {
        let result = NoiseRendezvousEnvironmentConfig::new(
            registry_url.to_string(),
            environment_id.to_string(),
            auth_token.to_string(),
            chatgpt_account_id.map(str::to_string),
        );

        assert!(result.is_err());
    }
}

#[test]
fn prepared_local_and_disabled_environments_are_not_remote() {
    let local = PreparedEnvironmentManager {
        source: PreparedEnvironmentSource::Snapshot(EnvironmentProviderSnapshot {
            environments: Vec::new(),
            default: EnvironmentDefault::EnvironmentId(LOCAL_ENVIRONMENT_ID.to_string()),
            include_local: true,
        }),
    };
    let disabled = PreparedEnvironmentManager {
        source: PreparedEnvironmentSource::Snapshot(EnvironmentProviderSnapshot {
            environments: Vec::new(),
            default: EnvironmentDefault::Disabled,
            include_local: false,
        }),
    };

    assert_eq!(
        [
            local.default_environment_is_remote(),
            disabled.default_environment_is_remote()
        ],
        [false, false]
    );
}

#[tokio::test]
async fn prepared_environment_manager_builds_with_the_explicit_http_policy() {
    let prepared = PreparedEnvironmentManager {
        source: PreparedEnvironmentSource::Snapshot(
            DefaultEnvironmentProvider::new(Some("ws://127.0.0.1:8765".to_string()))
                .snapshot_inner(),
        ),
    };
    let manager = prepared
        .build(
            /*local_runtime_paths*/ None,
            HttpClientFactory::new(OutboundProxyPolicy::RespectSystemProxy),
        )
        .expect("environment manager");

    assert_eq!(
        manager.default_environment_id(),
        Some(REMOTE_ENVIRONMENT_ID)
    );
    assert!(
        manager
            .default_environment()
            .expect("remote environment")
            .is_remote()
    );
    assert_eq!(
        manager.http_client_factory().outbound_proxy_policy(),
        OutboundProxyPolicy::RespectSystemProxy
    );
}

#[tokio::test]
async fn select_environments_prunes_unselected_entries_and_validates_errors() {
    let make_prepared = || PreparedEnvironmentManager {
        source: PreparedEnvironmentSource::Snapshot(EnvironmentProviderSnapshot {
            environments: vec![(
                "a100-s04".to_string(),
                ExecServerTransportParams::websocket_url(
                    "ws://127.0.0.1:8765".to_string(),
                    DEFAULT_REMOTE_EXEC_SERVER_CONNECT_TIMEOUT,
                ),
            )],
            default: EnvironmentDefault::EnvironmentId(LOCAL_ENVIRONMENT_ID.to_string()),
            include_local: true,
        }),
    };
    let runtime_paths = || {
        crate::ExecServerRuntimePaths::from_optional_paths(
            std::env::current_exe().ok(),
            /*codex_linux_sandbox_exe*/ None,
        )
        .expect("runtime paths")
    };
    let http_factory = || HttpClientFactory::new(OutboundProxyPolicy::RespectSystemProxy);

    // Empty `--env` keeps only the configured default (`local`), excluding unselected remote entries.
    let mut default_only = make_prepared();
    default_only
        .select_environments(&[])
        .expect("empty selection should retain default environment only");
    assert!(!default_only.default_environment_is_remote());
    let default_manager = default_only
        .build(Some(runtime_paths()), http_factory())
        .expect("build default-only manager");
    assert_eq!(
        default_manager.default_environment_ids(),
        vec![LOCAL_ENVIRONMENT_ID.to_string()]
    );
    assert!(default_manager.get_environment("a100-s04").is_none());

    // Single remote `--env a100-s04` excludes `local`.
    let mut remote_only = make_prepared();
    remote_only
        .select_environments(&["a100-s04".to_string()])
        .expect("remote-only selection should succeed");
    assert!(remote_only.default_environment_is_remote());
    let remote_manager = remote_only
        .build(Some(runtime_paths()), http_factory())
        .expect("build remote-only manager");
    assert_eq!(
        remote_manager.default_environment_ids(),
        vec!["a100-s04".to_string()]
    );
    assert!(remote_manager.try_local_environment().is_none());

    // Multi-environment `--env a100-s04,local` keeps both with `a100-s04` primary.
    let mut remote_and_local = make_prepared();
    remote_and_local
        .select_environments(&["a100-s04".to_string(), "local".to_string()])
        .expect("remote + local should be selectable with remote primary");
    assert!(remote_and_local.default_environment_is_remote());
    let remote_local_manager = remote_and_local
        .build(Some(runtime_paths()), http_factory())
        .expect("build remote + local manager");
    assert_eq!(
        remote_local_manager.default_environment_ids(),
        vec!["a100-s04".to_string(), LOCAL_ENVIRONMENT_ID.to_string()]
    );

    // Multi-environment `--env local,a100-s04` keeps both with `local` primary.
    let mut local_and_remote = make_prepared();
    local_and_remote
        .select_environments(&["local".to_string(), "a100-s04".to_string()])
        .expect("local + remote should be selectable with local primary");
    assert!(!local_and_remote.default_environment_is_remote());
    let local_remote_manager = local_and_remote
        .build(Some(runtime_paths()), http_factory())
        .expect("build local + remote manager");
    assert_eq!(
        local_remote_manager.default_environment_ids(),
        vec![LOCAL_ENVIRONMENT_ID.to_string(), "a100-s04".to_string()]
    );

    // `--env none` disables all environments.
    let mut disabled = make_prepared();
    disabled
        .select_environments(&["none".to_string()])
        .expect("none should disable all environments");
    assert!(!disabled.default_environment_is_remote());
    let disabled_manager = disabled
        .build(Some(runtime_paths()), http_factory())
        .expect("build disabled manager");
    assert_eq!(
        disabled_manager.default_environment_ids(),
        Vec::<String>::new()
    );
    assert!(disabled_manager.try_local_environment().is_none());

    let duplicate_err = make_prepared()
        .select_environments(&["a100-s04".to_string(), "a100-s04".to_string()])
        .expect_err("duplicate ids should fail");
    assert_eq!(
        duplicate_err.to_string(),
        "exec-server protocol error: duplicate environment id `a100-s04` in `--env`"
    );

    let none_combo_err = make_prepared()
        .select_environments(&["none".to_string(), "local".to_string()])
        .expect_err("none combined with another environment should fail");
    assert_eq!(
        none_combo_err.to_string(),
        "exec-server protocol error: environment `none` cannot be combined with other environments"
    );

    let missing_err = make_prepared()
        .select_environments(&["a100-s04".to_string(), "missing".to_string()])
        .expect_err("unknown environment id should fail");
    assert_eq!(
        missing_err.to_string(),
        "exec-server protocol error: environment `missing` is not configured in environments.toml (available: local, a100-s04)"
    );
}
