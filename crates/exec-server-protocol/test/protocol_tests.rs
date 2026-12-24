use super::EnvironmentCapabilities;
use super::EnvironmentInfo;
use super::ExecExitedNotification;
use super::ExecMetadata;
use super::ExecParams;
use super::ExecResponse;
use super::FsReadFileParams;
use super::HttpRequestParams;
use super::ProcessId;
use super::ProcessSandboxType;
use super::ShellInfo;
use codex_file_system::FileSystemSandboxContext;
use codex_network_proxy::ManagedNetworkSandboxContext;
use codex_network_proxy::NetworkProxyAuditMetadata;
use codex_network_proxy::NetworkProxyConfig;
use codex_network_proxy::RemoteNetworkProxyConfig;
use codex_network_proxy::RemoteNetworkProxyLaunchConfig;
use codex_protocol::config_types::WindowsSandboxProxySettingsMode;
use codex_protocol::models::ManagedFileSystemPermissions;
use codex_protocol::models::PermissionProfile;
use codex_protocol::permissions::FileSystemAccessMode;
use codex_protocol::permissions::FileSystemPath;
use codex_protocol::permissions::FileSystemSandboxEntry;
use codex_protocol::permissions::FileSystemSandboxPolicy;
use codex_protocol::permissions::FileSystemSpecialPath;
use codex_protocol::permissions::NetworkSandboxPolicy;
use codex_utils_path_uri::PathUri;
use pretty_assertions::assert_eq;
use std::collections::HashMap;

#[test]
fn exec_params_keeps_proxy_launch_separate_from_sandbox_facts() {
    let cwd = PathUri::from_host_native_path(std::env::current_dir().expect("current directory"))
        .expect("cwd URI");
    let params = ExecParams {
        process_id: ProcessId::from("managed-network"),
        metadata: Some(ExecMetadata {
            thread_id: Some(codex_protocol::ThreadId::new()),
            tool_call_id: Some("call-1".to_string()),
        }),
        argv: vec!["true".to_string()],
        cwd,
        env_policy: None,
        shell_snapshot: None,
        env: HashMap::new(),
        tty: false,
        pipe_stdin: false,
        arg0: None,
        sandbox: None,
        enforce_managed_network: true,
        managed_network: Some(ManagedNetworkSandboxContext {
            loopback_ports: vec![43123, 48081],
            allow_local_binding: false,
        }),
        network_proxy: Some(
            RemoteNetworkProxyLaunchConfig::new(
                RemoteNetworkProxyConfig::from_effective_config(&NetworkProxyConfig::default())
                    .expect("supported remote config"),
            )
            .with_audit_metadata(NetworkProxyAuditMetadata {
                conversation_id: Some("conversation-1".to_string()),
                ..NetworkProxyAuditMetadata::default()
            })
            .for_execution("remote".to_string(), "execution-1".to_string()),
        ),
    };

    let mut serialized = serde_json::to_value(&params).expect("serialize exec params");
    assert_eq!(
        (
            serialized.get("threadId").cloned(),
            serialized.get("toolCallId").cloned(),
            serialized.get("metadata").cloned(),
        ),
        (None, None, Some(serde_json::json!(params.metadata)),)
    );
    assert_eq!(
        serialized["managedNetwork"],
        serde_json::json!({
            "loopbackPorts": [43123, 48081],
            "allowLocalBinding": false,
        })
    );
    assert_eq!(
        serialized["networkProxy"]["auditMetadata"]["conversationId"],
        "conversation-1"
    );
    let round_trip: ExecParams =
        serde_json::from_value(serialized.clone()).expect("deserialize exec params");
    assert_eq!(round_trip, params);

    serialized
        .as_object_mut()
        .expect("exec params object")
        .remove("managedNetwork");
    serialized
        .as_object_mut()
        .expect("exec params object")
        .remove("networkProxy");
    serialized.as_object_mut().unwrap().remove("metadata");
    let legacy: ExecParams =
        serde_json::from_value(serialized).expect("deserialize legacy exec params");
    assert!(legacy.enforce_managed_network);
    assert_eq!(legacy.managed_network, None);
    assert_eq!(legacy.network_proxy, None);
    assert_eq!(legacy.metadata, None);
    let legacy_serialized =
        serde_json::to_value(&legacy).expect("serialize exec params without proxy launch");
    assert!(legacy_serialized.get("networkProxy").is_none());
    assert!(legacy_serialized.get("threadId").is_none());
    assert!(legacy_serialized.get("toolCallId").is_none());
    assert!(legacy_serialized.get("metadata").is_none());
}

#[test]
fn environment_info_accepts_legacy_response_without_cwd() {
    let info: EnvironmentInfo = serde_json::from_value(serde_json::json!({
        "shell": { "name": "zsh", "path": "/bin/zsh" }
    }))
    .expect("legacy environment info should deserialize");

    assert_eq!(
        info,
        EnvironmentInfo {
            shell: ShellInfo {
                name: "zsh".to_string(),
                path: "/bin/zsh".to_string(),
            },
            executor_version: "0.0.0".to_string(),
            provider_id: None,
            cwd: None,
            user_home_dir: None,
            platform_os: None,
            temporary_directories: None,
            temp_dir: None,
            capabilities: EnvironmentCapabilities::default(),
        }
    );
}

#[test]
fn environment_capabilities_accept_legacy_response_without_environment_config_read() {
    let capabilities: EnvironmentCapabilities = serde_json::from_value(serde_json::json!({
        "networkProxyLaunch": true,
        "capabilityDiscoverySandbox": true,
    }))
    .expect("legacy environment capabilities should deserialize");

    assert_eq!(
        capabilities,
        EnvironmentCapabilities {
            network_proxy_launch: true,
            capability_discovery_sandbox: true,
            environment_config_read: false,
            http_header_env_vars: false,
            sandboxed_file_streaming: false,
            shell_snapshot_v2: false,
        }
    );
}

#[test]
fn environment_info_preserves_executor_metadata() {
    let expected = serde_json::json!({
        "shell": { "name": "powershell", "path": "powershell.exe" },
        "executorVersion": "1.2.3-alpha.4",
        "providerId": "sha256:e0a0cebe63ab8189ffe3eed378ccf6aa89ef15bc75e39dbbf1fc55951ec6888b",
        "cwd": null,
        "userHomeDir": "file:///C:/Users/remote",
        "platformOs": "windows",
        "temporaryDirectories": ["file:///C:/Temp", "file:///D:/Temp"],
        "capabilities": {
            "networkProxyLaunch": false,
            "capabilityDiscoverySandbox": false,
            "environmentConfigRead": false,
            "httpHeaderEnvVars": false,
            "sandboxedFileStreaming": false,
            "shellSnapshotV2": false,
        },
    });
    let info: EnvironmentInfo = serde_json::from_value(expected.clone())
        .expect("environment info with executor metadata should deserialize");

    assert_eq!(
        serde_json::to_value(info).expect("environment info should serialize"),
        expected,
    );
}

#[test]
fn local_environment_info_reads_platform_temporary_directories() {
    let cwd = std::env::current_dir().expect("current directory");
    let names: &[&str] = if cfg!(windows) {
        &["TEMP", "TMP"]
    } else {
        &["TMPDIR"]
    };
    let mut expected = names
        .iter()
        .filter_map(std::env::var_os)
        .filter(|path| !path.is_empty())
        .filter(|path| cfg!(unix) || std::path::Path::new(path).is_absolute())
        .filter_map(|path| {
            PathUri::from_host_native_path(&path).ok().or_else(|| {
                if cfg!(unix) {
                    PathUri::from_host_native_path(cwd.join(path)).ok()
                } else {
                    None
                }
            })
        })
        .collect::<Vec<_>>();
    expected.dedup();

    let info = EnvironmentInfo::local();
    assert_eq!(info.temporary_directories, Some(expected));
    assert_eq!(info.user_home_dir, PathUri::from_host_native_path("~").ok());
}

#[cfg(unix)]
#[test]
fn local_environment_info_resolves_relative_temporary_directory() {
    if std::env::var_os("CODEX_TEST_RELATIVE_TMPDIR").is_none() {
        let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .arg("--exact")
            .arg("protocol::tests::local_environment_info_resolves_relative_temporary_directory")
            .env("CODEX_TEST_RELATIVE_TMPDIR", "1")
            .env("TMPDIR", "relative-temp")
            .status()
            .expect("run relative TMPDIR subprocess");
        assert!(status.success(), "relative TMPDIR subprocess failed");
        return;
    }

    let expected = PathUri::from_host_native_path(
        std::env::current_dir()
            .expect("current directory")
            .join("relative-temp"),
    )
    .expect("absolute temporary directory URI");
    let info = EnvironmentInfo::local();
    assert_eq!(info.temporary_directories, Some(vec![expected.clone()]));
    assert_eq!(info.temp_dir, Some(expected));
}

#[test]
fn filesystem_protocol_rejects_native_absolute_paths() {
    let native_path = std::env::current_dir()
        .expect("current directory")
        .join("native-file.txt");
    let native_cwd = std::env::current_dir().expect("current directory");

    serde_json::from_value::<FsReadFileParams>(serde_json::json!({
        "path": native_path.to_string_lossy(),
        "sandbox": null,
    }))
    .expect_err("native absolute path should not deserialize as a URI");

    let sandbox = FileSystemSandboxContext::from_permission_profile_with_cwd(
        PermissionProfile::default(),
        PathUri::from_host_native_path(&native_cwd).expect("cwd URI"),
    );
    let mut native_path_sandbox = serde_json::to_value(sandbox).expect("sandbox should serialize");
    native_path_sandbox["cwd"] = serde_json::json!(native_cwd.to_string_lossy());

    serde_json::from_value::<FsReadFileParams>(serde_json::json!({
        "path": PathUri::from_host_native_path(native_path)
            .expect("path URI")
            .to_string(),
        "sandbox": native_path_sandbox,
    }))
    .expect_err("native absolute sandbox cwd should not deserialize as a URI");
}

#[test]
fn filesystem_protocol_round_trips_permission_entries() {
    let native_cwd = std::env::current_dir().expect("current directory");
    let cwd = PathUri::from_host_native_path(&native_cwd).expect("cwd URI");
    let file_system = ManagedFileSystemPermissions::Restricted {
        entries: vec![
            FileSystemSandboxEntry {
                path: FileSystemPath::Path { path: cwd.clone() },
                access: FileSystemAccessMode::Read,
                missing_path_behavior: None,
            },
            FileSystemSandboxEntry::skip_missing_path(
                FileSystemPath::Path {
                    path: PathUri::from_host_native_path(native_cwd.join(".git"))
                        .expect("absolute path"),
                },
                FileSystemAccessMode::Read,
            ),
            FileSystemSandboxEntry::skip_missing_path(
                FileSystemPath::Special {
                    value: FileSystemSpecialPath::ProjectRoots {
                        subpath: Some(".codex".into()),
                    },
                },
                FileSystemAccessMode::Read,
            ),
        ],
        glob_scan_max_depth: Some(2.try_into().expect("non-zero depth")),
    };
    let permissions = PermissionProfile::Managed {
        file_system,
        network: NetworkSandboxPolicy::Restricted,
    };
    let mut sandbox =
        FileSystemSandboxContext::from_permission_profile_with_cwd(permissions, cwd.clone());
    sandbox.user_home_dir = Some(cwd.clone());

    let serialized = serde_json::to_value(&sandbox).expect("serialize sandbox");

    assert_eq!(
        serialized["userHomeDir"],
        serde_json::json!(cwd.to_string())
    );
    assert_eq!(
        serialized["permissions"]["file_system"]["entries"][0]["path"]["path"],
        serde_json::json!(cwd.to_string())
    );
    assert_eq!(
        serialized["permissions"]["file_system"]["entries"][1]["path"]["type"],
        serde_json::json!("path")
    );
    assert_eq!(
        serialized["permissions"]["file_system"]["entries"][1]["missing_path_behavior"],
        serde_json::json!("skip")
    );
    assert_eq!(
        serialized["permissions"]["file_system"]["entries"][2]["path"]["type"],
        serde_json::json!("special")
    );
    assert_eq!(
        serialized["permissions"]["file_system"]["entries"][2]["missing_path_behavior"],
        serde_json::json!("skip")
    );
    assert!(!serialized.to_string().contains("generated_default_path"));
    assert!(!serialized.to_string().contains("generated_default_special"));
    assert_eq!(
        serde_json::from_value::<FileSystemSandboxContext>(serialized)
            .expect("deserialize sandbox"),
        sandbox
    );
    let preserve = FileSystemSandboxContext {
        windows_sandbox_proxy_settings_mode: Some(WindowsSandboxProxySettingsMode::Preserve),
        ..sandbox
    };
    let serialized = serde_json::to_value(&preserve).expect("serialize preserve mode");
    assert_eq!(serialized["windowsSandboxProxySettingsMode"], "preserve");
    assert_eq!(
        serde_json::from_value::<FileSystemSandboxContext>(serialized)
            .expect("deserialize preserve mode"),
        preserve
    );
}

#[test]
fn filesystem_protocol_round_trips_legacy_policy_paths_as_uris() {
    let native_cwd = std::env::current_dir().expect("current directory");
    let cwd = PathUri::from_host_native_path(&native_cwd).expect("cwd URI");
    let mut file_system_policy =
        FileSystemSandboxPolicy::restricted(vec![FileSystemSandboxEntry {
            path: FileSystemPath::Path { path: cwd.clone() },
            access: FileSystemAccessMode::Read,
            missing_path_behavior: None,
        }]);
    file_system_policy.glob_scan_max_depth = Some(2);
    let permissions = PermissionProfile::from_runtime_permissions(
        &file_system_policy,
        NetworkSandboxPolicy::Restricted,
    );
    let sandbox =
        FileSystemSandboxContext::from_permission_profile_with_cwd(permissions, cwd.clone());

    let serialized = serde_json::to_value(&sandbox).expect("serialize sandbox");

    assert_eq!(
        serialized["permissions"]["file_system"]["entries"][0]["path"]["path"],
        serde_json::json!(cwd.to_string())
    );
    assert_eq!(
        serde_json::from_value::<FileSystemSandboxContext>(serialized)
            .expect("deserialize sandbox"),
        sandbox
    );
}

#[test]
fn http_request_timeout_treats_omitted_and_null_as_no_timeout() {
    let omitted: HttpRequestParams = serde_json::from_value(serde_json::json!({
        "method": "GET",
        "url": "https://example.test",
        "requestId": "req-omitted-timeout",
    }))
    .expect("omitted timeout should deserialize");
    let null_timeout: HttpRequestParams = serde_json::from_value(serde_json::json!({
        "method": "GET",
        "url": "https://example.test",
        "requestId": "req-null-timeout",
        "timeoutMs": null,
    }))
    .expect("null timeout should deserialize");
    let explicit_timeout: HttpRequestParams = serde_json::from_value(serde_json::json!({
        "method": "GET",
        "url": "https://example.test",
        "requestId": "req-explicit-timeout",
        "timeoutMs": 1234,
    }))
    .expect("numeric timeout should deserialize");

    assert_eq!(
        (omitted.request_id.as_str(), omitted.timeout_ms),
        ("req-omitted-timeout", None)
    );
    assert_eq!(
        (null_timeout.request_id.as_str(), null_timeout.timeout_ms),
        ("req-null-timeout", None)
    );
    assert_eq!(
        (
            explicit_timeout.request_id.as_str(),
            explicit_timeout.timeout_ms
        ),
        ("req-explicit-timeout", Some(1234))
    );
}

#[test]
fn exited_notification_accepts_legacy_payload_without_sandbox_denied() {
    let notification: ExecExitedNotification = serde_json::from_value(serde_json::json!({
        "processId": "proc-1",
        "seq": 3,
        "exitCode": 1,
    }))
    .expect("legacy exited notification should deserialize");

    assert_eq!(notification.sandbox_denied, None);
}

#[test]
fn exec_response_distinguishes_unknown_from_explicitly_unsandboxed() {
    let unknown: ExecResponse = serde_json::from_value(serde_json::json!({
        "processId": "legacy",
    }))
    .expect("legacy response should deserialize");
    let unsandboxed: ExecResponse = serde_json::from_value(serde_json::json!({
        "processId": "current",
        "sandboxType": "none",
    }))
    .expect("explicitly unsandboxed response should deserialize");

    assert_eq!(
        (unknown.sandbox_type, unsandboxed.sandbox_type),
        (None, Some(ProcessSandboxType::None))
    );
}
