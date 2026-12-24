use std::collections::HashMap;

use codex_config::DEFAULT_MCP_SERVER_ENVIRONMENT_ID;
use codex_config::McpServerConfig;
use codex_config::McpServerTransportConfig;
use codex_exec_server::EnvironmentManager;
use codex_exec_server_test_support::environment_manager_without_environments;
use codex_utils_path_uri::LegacyAppPathString;
use pretty_assertions::assert_eq;
use serde_json::Value;

use super::*;

fn stdio_server(environment_id: &str) -> McpServerConfig {
    McpServerConfig {
        auth: Default::default(),
        transport: McpServerTransportConfig::Stdio {
            command: "echo".to_string(),
            args: Vec::new(),
            env: None,
            env_vars: Vec::new(),
            cwd: None,
        },
        environment_id: environment_id.to_string(),
        enabled: true,
        required: false,
        supports_parallel_tool_calls: false,
        omit_tools_from: None,
        disabled_reason: None,
        startup_timeout_sec: None,
        tool_timeout_sec: None,
        default_tools_approval_mode: None,
        enabled_tools: None,
        disabled_tools: None,
        scopes: None,
        oauth: None,
        oauth_resource: None,
        tools: HashMap::new(),
    }
}

#[tokio::test]
async fn publication_gate_opens_only_for_the_winning_candidate() {
    let (publish, gate) = McpPublicationGate::pending();
    let wait = tokio::spawn(gate.wait());
    tokio::task::yield_now().await;
    assert!(!wait.is_finished());

    publish.send(true).expect("publish candidate");
    assert!(wait.await.expect("gate task"));

    let (publish, gate) = McpPublicationGate::pending();
    drop(publish);
    assert!(!gate.wait().await);
}

#[tokio::test]
async fn execution_authority_updates_without_replacing_connections() -> anyhow::Result<()> {
    let codex_home = tempfile::tempdir()?;
    let local_server = stdio_server(DEFAULT_MCP_SERVER_ENVIRONMENT_ID);
    let remote_server = stdio_server("remote");
    let mut catalog = crate::ResolvedMcpCatalog::builder();
    catalog.register(crate::McpServerRegistration::from_config(
        "local".to_string(),
        local_server,
    ));
    catalog.register(crate::McpServerRegistration::from_config(
        "remote".to_string(),
        remote_server,
    ));
    let mut config = crate::mcp::tests::test_mcp_config(codex_home.path().to_path_buf());
    config.mcp_server_catalog = catalog.build();
    config.server_permission_profiles = HashMap::from([
        ("local".to_string(), PermissionProfile::read_only()),
        ("remote".to_string(), PermissionProfile::workspace_write()),
    ]);
    let runtime = McpRuntime::new(McpRuntimeInput {
        startup_policy: McpStartupPolicy::Eager,
        config: Arc::new(config),
        plugins_available: false,
        ready_selected_capability_roots: Vec::new(),
        mcp_servers: HashMap::new(),
        submit_id: "authority-update-test".to_string(),
        tx_event: None,
        startup_cancellation_token: CancellationToken::new(),
        runtime_context: McpRuntimeContext::new(
            Arc::new(environment_manager_without_environments()),
            codex_home.path().to_path_buf(),
        ),
        tool_catalog_cache: McpToolCatalogCache::default(),
        client_mcp_extensions: ClientMcpExtensions::default(),
        auth: None,
        auth_manager: None,
        elicitation_reviewer: None,
        elicitation_lifecycle: None,
    })
    .await;
    let before = runtime.current.load_full();
    let before_binding = runtime.current_binding().await.expect("initial binding");
    let permission_profile = PermissionProfile::Disabled;
    let environment_profile = PermissionProfile::read_only();

    assert!(runtime.update_execution_authority(
        Constrained::allow_any(AskForApproval::Never),
        permission_profile.clone(),
        ApprovalsReviewer::AutoReview,
        HashMap::from([("remote".to_string(), environment_profile.clone())]),
    ));

    let after = runtime.current.load_full();
    let after_binding = runtime.current_binding().await.expect("updated binding");
    assert!(Arc::ptr_eq(&before.connections, &after.connections));
    assert!(!Arc::ptr_eq(&before_binding, &after_binding));
    let config = after.config.as_ref().expect("updated config");
    assert_eq!(
        (
            config.approval_policy.value(),
            config.permission_profile.clone(),
            config.approvals_reviewer,
            config.server_permission_profiles.clone(),
        ),
        (
            AskForApproval::Never,
            permission_profile.clone(),
            ApprovalsReviewer::AutoReview,
            HashMap::from([
                ("local".to_string(), permission_profile),
                ("remote".to_string(), environment_profile),
            ]),
        )
    );
    Ok(())
}

#[tokio::test]
async fn cached_bindings_are_scoped_to_the_published_runtime() {
    let published = Arc::new(PublishedMcpRuntime {
        connections: Arc::new(McpConnectionSet::empty(/*prefix_mcp_tool_names*/ true)),
        config: Some(Arc::new(crate::mcp::tests::test_mcp_config(
            std::env::temp_dir(),
        ))),
        auth: None,
        auth_token: None,
        plugins_available: false,
        ready_selected_capability_roots: Vec::new(),
        selected_environments: HashMap::new(),
        cached_binding: Mutex::new(None),
    });
    let first = McpRuntime::binding_from_published_runtime(
        Arc::clone(&published),
        /*required_servers*/ &[],
        /*required_plugins*/ &HashSet::new(),
    )
    .await
    .expect("first binding");
    let repeated = McpRuntime::binding_from_published_runtime(
        Arc::clone(&published),
        /*required_servers*/ &[],
        /*required_plugins*/ &HashSet::new(),
    )
    .await
    .expect("repeated binding");
    assert!(Arc::ptr_eq(&first, &repeated));

    let previous = Arc::into_inner(published).expect("published runtime has no other owners");
    let republished = Arc::new(PublishedMcpRuntime {
        cached_binding: Mutex::new(None),
        ..previous
    });
    let refreshed = McpRuntime::binding_from_published_runtime(
        republished,
        /*required_servers*/ &[],
        /*required_plugins*/ &HashSet::new(),
    )
    .await
    .expect("republished binding");
    assert!(!Arc::ptr_eq(&first, &refreshed));
}

fn http_server(environment_id: &str) -> McpServerConfig {
    McpServerConfig {
        auth: Default::default(),
        transport: McpServerTransportConfig::StreamableHttp {
            url: "http://127.0.0.1:1".to_string(),
            bearer_token_env_var: None,
            http_headers: None,
            env_http_headers: None,
            http_headers_helper: None,
        },
        environment_id: environment_id.to_string(),
        ..stdio_server(environment_id)
    }
}

#[test]
fn sandbox_state_serializes_skip_missing_entries_as_missing_path_behavior() {
    let sandbox_cwd = PathUri::from_host_native_path(
        std::env::current_dir().expect("current directory should be available"),
    )
    .expect("current directory should convert to a URI");
    let sandbox_state = SandboxState {
        permission_profile: PermissionProfile::workspace_write(),
        codex_linux_sandbox_exe: None,
        sandbox_cwd,
        use_legacy_landlock: false,
    };

    let serialized = serde_json::to_value(&sandbox_state).expect("serialize sandbox state");
    let serialized_text = serde_json::to_string(&serialized).expect("serialize JSON text");
    assert!(
        !serialized_text.contains("generated_default_path"),
        "MCP sandbox metadata must preserve FileSystemPath's stable wire variants"
    );
    assert!(
        !serialized_text.contains("generated_default_special"),
        "MCP sandbox metadata must preserve FileSystemPath's stable wire variants"
    );

    let entries = serialized
        .pointer("/permissionProfile/file_system/entries")
        .and_then(Value::as_array)
        .expect("workspace-write profile should contain filesystem entries");
    let skip_missing_entries = entries
        .iter()
        .filter(|entry| entry.get("missing_path_behavior").and_then(Value::as_str) == Some("skip"))
        .collect::<Vec<_>>();
    assert!(
        !skip_missing_entries.is_empty(),
        "skip-missing entries should be represented as optional missing_path_behavior"
    );
    assert!(
        skip_missing_entries.iter().all(|entry| {
            matches!(
                entry.pointer("/path/type").and_then(Value::as_str),
                Some("path" | "special")
            )
        }),
        "skip-missing entries should use the stable path/special variants"
    );

    let deserialized: SandboxState =
        serde_json::from_value(serialized).expect("deserialize sandbox state");
    assert_eq!(
        deserialized.permission_profile,
        sandbox_state.permission_profile
    );
}

#[test]
fn local_stdio_requires_local_stdio_availability() {
    let runtime_context = McpRuntimeContext::new(
        Arc::new(environment_manager_without_environments()),
        PathBuf::from("/tmp"),
    );

    let error = match runtime_context
        .resolve_server_environment("stdio", &stdio_server(DEFAULT_MCP_SERVER_ENVIRONMENT_ID))
    {
        Ok(_) => panic!("local stdio MCP should require a local environment"),
        Err(error) => error,
    };
    assert_eq!(
        error,
        "local stdio MCP server `stdio` requires a local environment"
    );
}

#[test]
fn local_http_does_not_require_local_stdio_availability() {
    let runtime_context = McpRuntimeContext::new(
        Arc::new(environment_manager_without_environments()),
        PathBuf::from("/tmp"),
    );

    let resolved_runtime = match runtime_context
        .resolve_server_environment("http", &http_server(DEFAULT_MCP_SERVER_ENVIRONMENT_ID))
    {
        Ok(resolved_runtime) => resolved_runtime,
        Err(error) => panic!("local HTTP MCP should resolve: {error}"),
    };
    assert!(resolved_runtime.is_none());
}

#[tokio::test]
async fn local_http_client_is_shared_across_resolution_and_context_clones() {
    for environment_manager in [
        EnvironmentManager::default_for_tests(),
        environment_manager_without_environments(),
    ] {
        let runtime_context =
            McpRuntimeContext::new(Arc::new(environment_manager), PathBuf::from("/tmp"));
        let config = http_server(DEFAULT_MCP_SERVER_ENVIRONMENT_ID);
        let first_client = runtime_context
            .resolve_http_client("http", &config)
            .expect("first local HTTP capability should resolve");
        let repeated_client = runtime_context
            .resolve_http_client("http", &config)
            .expect("repeated local HTTP capability should resolve");
        let resolved_environment = runtime_context
            .resolve_server_environment("http", &config)
            .expect("local HTTP environment should resolve");
        let startup_client = runtime_context
            .http_client_for_server(&config, resolved_environment.as_ref())
            .expect("startup local HTTP capability should resolve");
        let cloned_client = runtime_context
            .clone()
            .resolve_http_client("http", &config)
            .expect("cloned local HTTP capability should resolve");

        assert!(Arc::ptr_eq(&first_client, &repeated_client));
        assert!(Arc::ptr_eq(&first_client, &startup_client));
        assert!(Arc::ptr_eq(&first_client, &cloned_client));
    }
}

#[test]
fn unknown_explicit_environment_is_rejected() {
    let runtime_context = McpRuntimeContext::new(
        Arc::new(environment_manager_without_environments()),
        PathBuf::from("/tmp"),
    );

    let error = match runtime_context.resolve_server_environment("stdio", &stdio_server("remote")) {
        Ok(_) => panic!("unknown MCP environment should fail"),
        Err(error) => error,
    };
    assert_eq!(
        error,
        "MCP server `stdio` references unknown environment id `remote`"
    );
}

#[tokio::test]
async fn explicit_remote_stdio_and_http_accept_named_environment() {
    let runtime_context = McpRuntimeContext::new(
        Arc::new(
            EnvironmentManager::create_for_tests(
                Some("ws://127.0.0.1:8765".to_string()),
                /*local_runtime_paths*/ None,
            )
            .await,
        ),
        PathBuf::from("/tmp"),
    );

    let mut remote_stdio = stdio_server("remote");
    let McpServerTransportConfig::Stdio { cwd, .. } = &mut remote_stdio.transport else {
        unreachable!("stdio helper should build stdio transport");
    };
    *cwd = Some(LegacyAppPathString::from_path(&std::env::temp_dir()));
    for resolved_runtime in [
        runtime_context.resolve_server_environment("stdio", &remote_stdio),
        runtime_context.resolve_server_environment("http", &http_server("remote")),
    ] {
        let resolved_runtime = match resolved_runtime {
            Ok(resolved_runtime) => resolved_runtime,
            Err(error) => panic!("remote MCP should resolve: {error}"),
        };
        assert!(resolved_runtime.is_some());
    }

    let mut remote_http_with_helper = http_server("remote");
    let McpServerTransportConfig::StreamableHttp {
        http_headers_helper,
        ..
    } = &mut remote_http_with_helper.transport
    else {
        unreachable!("HTTP helper should build streamable HTTP transport");
    };
    *http_headers_helper = Some("helper-that-must-not-run".to_string());
    let error = match runtime_context.resolve_http_client("http", &remote_http_with_helper) {
        Ok(_) => panic!("remote HTTP helper should be rejected"),
        Err(error) => error,
    };
    assert_eq!(
        error,
        "HTTP headers helpers can only run in the local environment"
    );

    let remote_http = http_server("remote");
    let remote_environment = runtime_context
        .resolve_server_environment("http", &remote_http)
        .expect("remote HTTP MCP should resolve")
        .expect("remote HTTP MCP should have an environment");
    let remote_client = runtime_context
        .resolve_http_client("http", &remote_http)
        .expect("remote HTTP capability should resolve");
    assert!(Arc::ptr_eq(
        &remote_client,
        &remote_environment.get_http_client()
    ));
}

#[tokio::test]
async fn remote_stdio_accepts_foreign_absolute_cwd() {
    let runtime_context = McpRuntimeContext::new(
        Arc::new(
            EnvironmentManager::create_for_tests(
                Some("ws://127.0.0.1:8765".to_string()),
                /*local_runtime_paths*/ None,
            )
            .await,
        ),
        PathBuf::from("/tmp"),
    );
    let mut remote_stdio = stdio_server("remote");
    let McpServerTransportConfig::Stdio { cwd, .. } = &mut remote_stdio.transport else {
        unreachable!("stdio helper should build stdio transport");
    };
    *cwd = Some(
        PathUri::parse("file:///C:/plugins/demo")
            .expect("foreign cwd URI")
            .into(),
    );

    let resolved_runtime = match runtime_context.resolve_server_environment("stdio", &remote_stdio)
    {
        Ok(resolved_runtime) => resolved_runtime,
        Err(error) => panic!("foreign cwd should resolve: {error}"),
    };
    assert!(resolved_runtime.is_some());
}

#[tokio::test]
async fn local_stdio_accepts_local_environment_when_available() {
    let runtime_context = McpRuntimeContext::new(
        Arc::new(EnvironmentManager::default_for_tests()),
        PathBuf::from("/tmp"),
    );

    let resolved_runtime = match runtime_context
        .resolve_server_environment("stdio", &stdio_server(DEFAULT_MCP_SERVER_ENVIRONMENT_ID))
    {
        Ok(resolved_runtime) => resolved_runtime,
        Err(error) => panic!("local stdio MCP should resolve: {error}"),
    };
    assert!(resolved_runtime.is_some());
}
