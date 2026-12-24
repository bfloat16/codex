use super::WINDOWS_PLATFORM_DEFAULT_READ_ROOTS;
use super::WINDOWS_SANDBOX_PROXY_PORTS_ENV_KEY;
use super::build_payload_roots;
use super::find_setup_exe_for_current_exe;
use super::gather_full_read_roots_for_permissions;
use super::gather_read_roots;
use super::loopback_proxy_port_from_url;
use super::offline_proxy_settings_from_env;
use super::profile_read_roots;
use super::proxy_ports_from_env;
use super::verify_setup_completed;
use crate::WindowsSandboxProvisioningSettings;
use crate::WindowsSandboxProxyListeners;
use crate::helper_materialization::BIN_DIRNAME;
use crate::helper_materialization::RESOURCES_DIRNAME;
use crate::helper_materialization::helper_bin_dir;
use crate::resolved_permissions::ResolvedWindowsSandboxPermissions;
use crate::setup_error::SetupErrorCode;
use crate::setup_error::SetupErrorReport;
use crate::setup_error::extract_failure;
use crate::setup_error::write_setup_error_report;
use codex_protocol::models::ManagedFileSystemPermissions;
use codex_protocol::models::PermissionProfile;
use codex_protocol::permissions::FileSystemAccessMode;
use codex_protocol::permissions::FileSystemPath;
use codex_protocol::permissions::FileSystemSandboxEntry;
use codex_protocol::permissions::FileSystemSpecialPath;
use codex_protocol::permissions::NetworkSandboxPolicy;
use codex_protocol::permissions::project_roots_glob_pattern;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;
use std::collections::HashMap;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use std::time::Instant;
use tempfile::TempDir;

fn canonical_windows_platform_default_roots() -> Vec<PathBuf> {
    WINDOWS_PLATFORM_DEFAULT_READ_ROOTS
        .iter()
        .map(|path| dunce::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path)))
        .collect()
}

#[test]
fn setup_completion_requires_ready_artifacts() {
    let codex_home = TempDir::new().expect("tempdir");
    let err =
        verify_setup_completed(codex_home.path()).expect_err("missing setup artifacts should fail");

    assert_eq!(
        extract_failure(&err).map(|failure| failure.code),
        Some(SetupErrorCode::OrchestratorHelperIncomplete)
    );
}

#[test]
fn identical_setup_requests_share_one_in_flight_run() {
    let key = TempDir::new()
        .expect("tempdir")
        .path()
        .display()
        .to_string();
    let runs = Arc::new(AtomicUsize::new(0));
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();

    let leader = {
        let key = key.clone();
        let runs = Arc::clone(&runs);
        thread::spawn(move || {
            super::run_setup_singleflight(key, || {
                runs.fetch_add(1, Ordering::SeqCst);
                started_tx.send(()).expect("signal leader started");
                release_rx.recv().expect("release leader");
                Ok(())
            })
        })
    };
    started_rx.recv().expect("leader started");

    let waiter = {
        let key = key.clone();
        let runs = Arc::clone(&runs);
        thread::spawn(move || {
            super::run_setup_singleflight(key, || {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        })
    };

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let attached = super::SETUP_FLIGHTS
            .get()
            .expect("setup flights initialized")
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .is_some_and(|flight| Arc::strong_count(flight) >= 3);
        if attached {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "waiter did not join setup flight"
        );
        thread::yield_now();
    }

    release_tx.send(()).expect("release leader");
    leader
        .join()
        .expect("leader thread")
        .expect("leader result");
    waiter
        .join()
        .expect("waiter thread")
        .expect("waiter result");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

fn permissions_for(
    permission_profile: &PermissionProfile,
    workspace_roots: &[AbsolutePathBuf],
) -> ResolvedWindowsSandboxPermissions {
    ResolvedWindowsSandboxPermissions::try_from_permission_profile_for_workspace_roots(
        permission_profile,
        workspace_roots,
    )
    .expect("managed permission profile")
}

fn workspace_roots_for(root: &Path) -> Vec<AbsolutePathBuf> {
    vec![AbsolutePathBuf::from_absolute_path(root).expect("absolute workspace root")]
}

fn workspace_write_profile(
    writable_roots: &[AbsolutePathBuf],
    exclude_tmpdir_env_var: bool,
    exclude_slash_tmp: bool,
) -> PermissionProfile {
    PermissionProfile::workspace_write_with(
        writable_roots,
        NetworkSandboxPolicy::Restricted,
        exclude_tmpdir_env_var,
        exclude_slash_tmp,
    )
}

#[test]
fn setup_request_prefers_explicit_proxy_settings() {
    let tmp = TempDir::new().expect("tempdir");
    let command_cwd = tmp.path().join("workspace");
    fs::create_dir_all(&command_cwd).expect("create workspace");
    let permissions = permissions_for(
        &PermissionProfile::read_only(),
        workspace_roots_for(&command_cwd).as_slice(),
    );
    let env_map = HashMap::from([(
        "HTTP_PROXY".to_string(),
        "http://127.0.0.1:8080".to_string(),
    )]);
    let explicit = super::OfflineProxySettings {
        proxy_ports: vec![7890],
        allow_local_binding: true,
    };
    let request = super::SandboxSetupRequest {
        permissions: &permissions,
        command_cwd: &command_cwd,
        env_map: &env_map,
        codex_home: tmp.path(),
        proxy_enforced: false,
    };

    assert_eq!(
        super::offline_proxy_settings_for_request(&request, Some(&explicit)),
        explicit
    );
}

#[test]
fn elevated_setup_payload_contains_no_caller_acl_roots() {
    let tmp = TempDir::new().expect("tempdir");
    let command_cwd = tmp.path().join("caller-workspace");
    let codex_home = tmp.path().join("codex-home");
    fs::create_dir_all(&command_cwd).expect("create workspace");
    let permissions = permissions_for(
        &workspace_write_profile(
            workspace_roots_for(&command_cwd).as_slice(),
            /*exclude_tmpdir_env_var*/ true,
            /*exclude_slash_tmp*/ true,
        ),
        workspace_roots_for(&command_cwd).as_slice(),
    );
    let request = super::SandboxSetupRequest {
        permissions: &permissions,
        command_cwd: &command_cwd,
        env_map: &HashMap::new(),
        codex_home: &codex_home,
        proxy_enforced: false,
    };

    let payload = super::elevated_provisioning_payload(
        &request, /*offline_proxy_settings_override*/ None,
    );

    assert_eq!(payload.command_cwd, codex_home);
    assert_eq!(payload.read_roots, Vec::<PathBuf>::new());
    assert_eq!(payload.write_roots, Vec::<PathBuf>::new());
    assert_eq!(payload.deny_read_paths, Vec::<PathBuf>::new());
    assert_eq!(payload.deny_write_paths, Vec::<PathBuf>::new());
    assert!(matches!(
        payload.mode,
        super::SetupMode::InteractiveProvision
    ));
}

#[test]
fn report_helper_failure_uses_setup_error_report_when_clear_succeeded() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path().join("codex-home");
    write_setup_error_report(
        codex_home.as_path(),
        &SetupErrorReport {
            code: super::SetupErrorCode::HelperFirewallPolicyAccessFailed,
            message: "firewall policy unavailable".to_string(),
        },
    )
    .expect("write setup error report");

    let err = super::report_helper_failure(
        codex_home.as_path(),
        /*cleared_report*/ true,
        /*exit_code*/ Some(1),
    );

    let failure = extract_failure(&err).expect("structured setup failure");
    assert_eq!(
        &super::SetupFailure::new(
            super::SetupErrorCode::HelperFirewallPolicyAccessFailed,
            "firewall policy unavailable",
        ),
        failure
    );
}

#[test]
fn report_helper_failure_ignores_setup_error_report_when_clear_failed() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path().join("codex-home");
    write_setup_error_report(
        codex_home.as_path(),
        &SetupErrorReport {
            code: super::SetupErrorCode::HelperFirewallPolicyAccessFailed,
            message: "stale report".to_string(),
        },
    )
    .expect("write setup error report");

    let err = super::report_helper_failure(
        codex_home.as_path(),
        /*cleared_report*/ false,
        /*exit_code*/ Some(1),
    );

    let failure = extract_failure(&err).expect("structured setup failure");
    assert_eq!(
        &super::SetupFailure::new(
            super::SetupErrorCode::OrchestratorHelperExitNonzero,
            "setup helper exited with status Some(1)",
        ),
        failure
    );
}

#[test]
fn setup_refresh_skips_profiles_without_managed_filesystem_permissions() {
    let tmp = TempDir::new().expect("tempdir");
    let command_cwd = tmp.path().join("workspace");
    let codex_home = tmp.path().join("codex-home");
    fs::create_dir_all(&command_cwd).expect("create workspace");
    let workspace_roots = workspace_roots_for(command_cwd.as_path());

    for permission_profile in [
        PermissionProfile::Disabled,
        PermissionProfile::External {
            network: NetworkSandboxPolicy::Restricted,
        },
    ] {
        super::run_setup_refresh(
            &permission_profile,
            workspace_roots.as_slice(),
            command_cwd.as_path(),
            &HashMap::new(),
            codex_home.as_path(),
            /*proxy_enforced*/ false,
        )
        .expect("unsupported profiles do not need setup refresh");

        super::run_setup_refresh_with_extra_read_roots(
            &permission_profile,
            workspace_roots.as_slice(),
            command_cwd.as_path(),
            &HashMap::new(),
            codex_home.as_path(),
            vec![command_cwd.clone()],
            /*proxy_enforced*/ false,
        )
        .expect("unsupported profiles do not need setup refresh");
    }
}

#[test]
fn setup_refresh_preserves_workspace_scoped_deny_read_paths() {
    let tmp = TempDir::new().expect("tempdir");
    let workspace_root = tmp.path().join("workspace");
    let command_cwd = tmp.path().join("command-cwd");
    let denied_glob_match = workspace_root.join("app").join("secret.env");
    fs::create_dir_all(&command_cwd).expect("create command cwd");
    fs::create_dir_all(denied_glob_match.parent().expect("glob parent"))
        .expect("create glob parent");
    fs::write(&denied_glob_match, "secret").expect("write denied glob match");
    let permission_profile = PermissionProfile::Managed {
        file_system: ManagedFileSystemPermissions::Restricted {
            entries: vec![
                FileSystemSandboxEntry::new(
                    FileSystemPath::Special {
                        value: FileSystemSpecialPath::Root,
                    },
                    FileSystemAccessMode::Read,
                ),
                FileSystemSandboxEntry::new(
                    FileSystemPath::Special {
                        value: FileSystemSpecialPath::project_roots(Some("private".to_string())),
                    },
                    FileSystemAccessMode::Deny,
                ),
                FileSystemSandboxEntry::new(
                    FileSystemPath::GlobPattern {
                        pattern: project_roots_glob_pattern(Path::new("**/*.env")),
                    },
                    FileSystemAccessMode::Deny,
                ),
            ],
            glob_scan_max_depth: None,
        },
        network: NetworkSandboxPolicy::Restricted,
    };

    let deny_read_paths = super::setup_refresh_deny_read_paths(
        &permission_profile,
        workspace_roots_for(&workspace_root).as_slice(),
        &command_cwd,
    )
    .expect("resolve refresh deny-read paths");

    assert_eq!(
        deny_read_paths.into_iter().collect::<HashSet<_>>(),
        [
            dunce::canonicalize(&workspace_root)
                .expect("canonicalize workspace root")
                .join("private"),
            denied_glob_match,
        ]
        .into_iter()
        .collect()
    );
}

#[test]
fn setup_refresh_rejects_invalid_deny_read_globs() {
    let tmp = TempDir::new().expect("tempdir");
    let workspace_root = tmp.path().join("workspace");
    fs::create_dir_all(&workspace_root).expect("create workspace");
    let permission_profile = PermissionProfile::Managed {
        file_system: ManagedFileSystemPermissions::Restricted {
            entries: vec![FileSystemSandboxEntry::new(
                FileSystemPath::GlobPattern {
                    pattern: project_roots_glob_pattern(Path::new("[z-a]")),
                },
                FileSystemAccessMode::Deny,
            )],
            glob_scan_max_depth: None,
        },
        network: NetworkSandboxPolicy::Restricted,
    };

    let err = super::setup_refresh_deny_read_paths(
        &permission_profile,
        workspace_roots_for(&workspace_root).as_slice(),
        &workspace_root,
    )
    .expect_err("invalid deny-read glob");

    assert!(err.to_string().contains("invalid deny-read glob pattern"));
}

#[test]
fn loopback_proxy_url_parsing_supports_common_forms() {
    assert_eq!(
        loopback_proxy_port_from_url("http://localhost:3128"),
        Some(3128)
    );
    assert_eq!(
        loopback_proxy_port_from_url("https://127.0.0.1:8080"),
        Some(8080)
    );
    assert_eq!(
        loopback_proxy_port_from_url("socks5h://user:pass@[::1]:1080"),
        Some(1080)
    );
}

#[test]
fn setup_exe_lookup_checks_package_resource_dir_for_bin_exe() {
    let tmp = TempDir::new().expect("tempdir");
    let package_dir = tmp.path().join("package");
    let bin_dir = package_dir.join(BIN_DIRNAME);
    let resources_dir = package_dir.join(RESOURCES_DIRNAME);
    fs::create_dir_all(&bin_dir).expect("create bin dir");
    fs::create_dir_all(&resources_dir).expect("create resources dir");
    let exe = bin_dir.join("codex.exe");
    let setup_exe = resources_dir.join("codex-windows-sandbox-setup.exe");
    fs::write(&exe, b"codex").expect("write exe");
    fs::write(&setup_exe, b"setup").expect("write setup");

    let resolved = find_setup_exe_for_current_exe(&exe).expect("setup exe");

    assert_eq!(resolved, setup_exe);
}

#[test]
fn loopback_proxy_url_parsing_rejects_non_loopback_and_zero_port() {
    assert_eq!(
        loopback_proxy_port_from_url("http://example.com:3128"),
        None
    );
    assert_eq!(loopback_proxy_port_from_url("http://127.0.0.1:0"), None);
    assert_eq!(loopback_proxy_port_from_url("localhost:8080"), None);
}

#[test]
fn proxy_ports_from_env_dedupes_and_sorts() {
    let mut env = HashMap::new();
    env.insert(
        "HTTP_PROXY".to_string(),
        "http://127.0.0.1:8080".to_string(),
    );
    env.insert(
        "http_proxy".to_string(),
        "http://localhost:8080".to_string(),
    );
    env.insert("ALL_PROXY".to_string(), "socks5h://[::1]:1081".to_string());
    env.insert(
        "HTTPS_PROXY".to_string(),
        "https://example.com:9999".to_string(),
    );
    env.insert(
        WINDOWS_SANDBOX_PROXY_PORTS_ENV_KEY.to_string(),
        "8080,43129,0,invalid, 43128,65536".to_string(),
    );

    assert_eq!(proxy_ports_from_env(&env), vec![1081, 8080, 43128, 43129]);
    assert_eq!(
        WindowsSandboxProvisioningSettings::from_environment(
            &PermissionProfile::workspace_write(),
            &env,
        ),
        WindowsSandboxProvisioningSettings {
            proxy_ports: vec![1081, 8080, 43128, 43129],
            allow_local_binding: false,
        }
    );
    assert_eq!(
        WindowsSandboxProxyListeners::from_environment(&PermissionProfile::workspace_write(), &env,),
        WindowsSandboxProxyListeners {
            http_ports: vec![8080],
            socks_ports: vec![1081],
        }
    );
}

#[test]
fn offline_proxy_settings_ignore_proxy_env_when_online_identity_selected() {
    let mut env = HashMap::new();
    env.insert(
        "HTTP_PROXY".to_string(),
        "http://127.0.0.1:8080".to_string(),
    );
    env.insert(
        "CODEX_NETWORK_ALLOW_LOCAL_BINDING".to_string(),
        "1".to_string(),
    );

    assert_eq!(
        offline_proxy_settings_from_env(&env, super::SandboxNetworkIdentity::Online),
        super::OfflineProxySettings {
            proxy_ports: vec![],
            allow_local_binding: false,
        }
    );
    let permission_profile = PermissionProfile::workspace_write_with(
        &[],
        NetworkSandboxPolicy::Enabled,
        /*exclude_tmpdir_env_var*/ false,
        /*exclude_slash_tmp*/ false,
    );
    assert_eq!(
        WindowsSandboxProvisioningSettings::from_environment(&permission_profile, &env),
        WindowsSandboxProvisioningSettings::default()
    );
    assert_eq!(
        WindowsSandboxProxyListeners::from_environment(&permission_profile, &env),
        WindowsSandboxProxyListeners::default()
    );
}

#[test]
fn offline_proxy_settings_capture_proxy_ports_and_local_binding_for_offline_identity() {
    let mut env = HashMap::new();
    env.insert(
        "HTTP_PROXY".to_string(),
        "http://127.0.0.1:8080".to_string(),
    );
    env.insert(
        "ALL_PROXY".to_string(),
        "socks5h://127.0.0.1:1081".to_string(),
    );
    env.insert(
        "CODEX_NETWORK_ALLOW_LOCAL_BINDING".to_string(),
        "1".to_string(),
    );

    assert_eq!(
        WindowsSandboxProvisioningSettings::from_environment(
            &PermissionProfile::workspace_write(),
            &env,
        ),
        WindowsSandboxProvisioningSettings {
            proxy_ports: vec![1081, 8080],
            allow_local_binding: true,
        }
    );
    assert_eq!(
        WindowsSandboxProxyListeners::from_environment(&PermissionProfile::workspace_write(), &env,),
        WindowsSandboxProxyListeners {
            http_ports: vec![8080],
            socks_ports: vec![1081],
        }
    );

    env.remove("ALL_PROXY");
    for (all_proxy, socks_ports) in [
        ("HTTP://localhost:8080", vec![]),
        ("socks5h://[::1]:8080", vec![8080]),
    ] {
        env.insert("all_proxy".to_string(), all_proxy.to_string());
        assert_eq!(
            WindowsSandboxProxyListeners::from_environment(
                &PermissionProfile::workspace_write(),
                &env,
            ),
            WindowsSandboxProxyListeners {
                http_ports: vec![8080],
                socks_ports,
            }
        );
    }
}

#[test]
fn provisioning_settings_preserve_all_inherited_proxy_ports() {
    for (proxy_env, proxy_ports, http_ports, socks_ports) in [
        (
            vec![("ALL_PROXY", "socks5h://127.0.0.1:1081")],
            vec![1081],
            vec![],
            vec![1081],
        ),
        (
            vec![
                ("HTTP_PROXY", "http://127.0.0.1:8080"),
                ("HTTPS_PROXY", "http://127.0.0.1:3128"),
            ],
            vec![3128, 8080],
            vec![3128, 8080],
            vec![],
        ),
        (
            vec![
                ("HTTP_PROXY", "http://127.0.0.1:8080"),
                (WINDOWS_SANDBOX_PROXY_PORTS_ENV_KEY, "8080,1081"),
            ],
            vec![1081, 8080],
            vec![8080],
            vec![],
        ),
        (
            vec![("ALL_PROXY", "ftp://127.0.0.1:3128")],
            vec![3128],
            vec![],
            vec![],
        ),
    ] {
        let env = proxy_env
            .into_iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        assert_eq!(
            WindowsSandboxProvisioningSettings::from_environment(
                &PermissionProfile::workspace_write(),
                &env,
            ),
            WindowsSandboxProvisioningSettings {
                proxy_ports,
                allow_local_binding: false,
            }
        );
        assert_eq!(
            WindowsSandboxProxyListeners::from_environment(
                &PermissionProfile::workspace_write(),
                &env,
            ),
            WindowsSandboxProxyListeners {
                http_ports,
                socks_ports,
            }
        );
    }
}

#[test]
fn setup_marker_request_mismatch_reason_ignores_proxy_drift_for_online_identity() {
    let marker = super::SetupMarker {
        version: super::SETUP_VERSION,
        offline_username: "offline".to_string(),
        online_username: "online".to_string(),
        created_at: None,
        proxy_ports: vec![3128],
        allow_local_binding: false,
    };
    let desired = super::OfflineProxySettings {
        proxy_ports: vec![1081, 8080],
        allow_local_binding: true,
    };

    assert_eq!(
        marker.request_mismatch_reason(super::SandboxNetworkIdentity::Online, &desired),
        None
    );
}

#[test]
fn setup_marker_request_mismatch_reason_reports_offline_firewall_drift() {
    let marker = super::SetupMarker {
        version: super::SETUP_VERSION,
        offline_username: "offline".to_string(),
        online_username: "online".to_string(),
        created_at: None,
        proxy_ports: vec![3128],
        allow_local_binding: false,
    };
    let desired = super::OfflineProxySettings {
        proxy_ports: vec![1081, 8080],
        allow_local_binding: true,
    };

    assert_eq!(
        marker.request_mismatch_reason(super::SandboxNetworkIdentity::Offline, &desired),
        Some(
            "offline firewall settings changed (stored_ports=[3128], desired_ports=[1081, 8080], stored_allow_local_binding=false, desired_allow_local_binding=true)"
                .to_string()
        )
    );
}

#[test]
fn profile_read_roots_excludes_configured_top_level_entries() {
    let tmp = TempDir::new().expect("tempdir");
    let user_profile = tmp.path();
    let allowed_dir = user_profile.join("Documents");
    let allowed_file = user_profile.join("settings.json");
    let excluded_dir = user_profile.join(".ssh");
    let excluded_tsh = user_profile.join(".tsh");
    let excluded_case_variant = user_profile.join(".AWS");

    fs::create_dir_all(&allowed_dir).expect("create allowed dir");
    fs::write(&allowed_file, "safe").expect("create allowed file");
    fs::create_dir_all(&excluded_dir).expect("create excluded dir");
    fs::create_dir_all(&excluded_tsh).expect("create excluded tsh dir");
    fs::create_dir_all(&excluded_case_variant).expect("create excluded case variant");

    let roots = profile_read_roots(user_profile);
    let actual: HashSet<PathBuf> = roots.into_iter().collect();
    let expected: HashSet<PathBuf> = [allowed_dir, allowed_file].into_iter().collect();

    assert_eq!(expected, actual);
}

#[test]
fn profile_read_roots_falls_back_to_profile_root_when_enumeration_fails() {
    let tmp = TempDir::new().expect("tempdir");
    let missing_profile = tmp.path().join("missing-user-profile");

    let roots = profile_read_roots(&missing_profile);

    assert_eq!(vec![missing_profile], roots);
}

#[test]
fn is_user_profile_root_exclusion_blocks_configured_children() {
    let tmp = TempDir::new().expect("tempdir");
    let user_profile = tmp.path().join("user-profile");
    let documents = user_profile.join("Documents");
    let app_data = user_profile.join("AppData");
    let ssh_child = user_profile.join(".ssh").join("config");
    let tsh_child = user_profile.join(".tsh").join("keys");
    let other_root = tmp.path().join("other-root");
    fs::create_dir_all(&documents).expect("create documents");
    fs::create_dir_all(&app_data).expect("create app data");
    fs::create_dir_all(&ssh_child).expect("create ssh child");
    fs::create_dir_all(&tsh_child).expect("create tsh child");
    fs::create_dir_all(&other_root).expect("create other root");

    assert!(!super::is_user_profile_root_exclusion(
        &documents,
        &user_profile
    ));
    assert!(!super::is_user_profile_root_exclusion(
        &app_data,
        &user_profile
    ));
    assert!(super::is_user_profile_root_exclusion(
        &ssh_child,
        &user_profile
    ));
    assert!(super::is_user_profile_root_exclusion(
        &tsh_child,
        &user_profile
    ));
    assert!(!super::is_user_profile_root_exclusion(
        &other_root,
        &user_profile
    ));
}

#[test]
fn is_ssh_config_dependency_root_blocks_config_dependencies() {
    let tmp = TempDir::new().expect("tempdir");
    let user_profile = tmp.path().join("user-profile");
    let documents = user_profile.join("Documents");
    let ssh_dir = user_profile.join(".ssh");
    let key_dir = user_profile.join(".keys");
    let include_dir = user_profile.join(".included");
    let other_root = tmp.path().join("other-root");
    fs::create_dir_all(&documents).expect("create documents");
    fs::create_dir_all(&ssh_dir).expect("create .ssh");
    fs::create_dir_all(&key_dir).expect("create key dir");
    fs::create_dir_all(&include_dir).expect("create include dir");
    fs::create_dir_all(&other_root).expect("create other root");
    fs::write(
        ssh_dir.join("config"),
        "IdentityFile ~/.keys/id_ed25519\nInclude ~/.included/config\n",
    )
    .expect("write ssh config");
    fs::write(key_dir.join("id_ed25519"), "").expect("write key");
    fs::write(include_dir.join("config"), "User git\n").expect("write included config");

    let dependency_paths = super::ssh_config_dependency_paths(&user_profile);

    assert!(!super::is_ssh_config_dependency_root(
        &documents,
        &user_profile,
        &dependency_paths
    ));
    assert!(super::is_ssh_config_dependency_root(
        &key_dir,
        &user_profile,
        &dependency_paths
    ));
    assert!(super::is_ssh_config_dependency_root(
        &include_dir.join("config"),
        &user_profile,
        &dependency_paths
    ));
    assert!(!super::is_ssh_config_dependency_root(
        &other_root,
        &user_profile,
        &dependency_paths
    ));
}

#[test]
fn expand_user_profile_root_for_replaces_profile_root_with_children() {
    let tmp = TempDir::new().expect("tempdir");
    let user_profile = tmp.path().join("user-profile");
    let documents = user_profile.join("Documents");
    let excluded = user_profile.join(".local");
    let other_root = tmp.path().join("other-root");
    fs::create_dir_all(&documents).expect("create documents");
    fs::create_dir_all(&excluded).expect("create excluded dir");
    fs::create_dir_all(&other_root).expect("create other root");

    let roots = super::expand_user_profile_root_for(
        vec![user_profile.clone(), other_root.clone()],
        &user_profile,
    );
    let actual: HashSet<PathBuf> = roots.into_iter().collect();
    let expected: HashSet<PathBuf> = [documents, excluded, other_root].into_iter().collect();

    assert_eq!(expected, actual);
}

#[test]
fn expanded_write_roots_still_drop_protected_codex_home() {
    let tmp = TempDir::new().expect("tempdir");
    let user_profile = tmp.path().join("user-profile");
    let codex_home = user_profile.join("CodexHome");
    let documents = user_profile.join("Documents");
    fs::create_dir_all(&codex_home).expect("create codex home");
    fs::create_dir_all(&documents).expect("create documents");

    let mut roots = super::expand_user_profile_root_for(vec![user_profile.clone()], &user_profile);
    let user_profile_key = super::canonical_path_key(&user_profile);
    roots.retain(|root| super::canonical_path_key(root) != user_profile_key);
    roots.retain(|root| !super::is_user_profile_root_exclusion(root, &user_profile));
    let roots = super::filter_sensitive_write_roots(roots, &codex_home);

    assert_eq!(vec![documents], roots);
}

#[test]
fn gather_read_roots_includes_helper_bin_dir() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path().join("codex-home");
    let command_cwd = tmp.path().join("workspace");
    fs::create_dir_all(&command_cwd).expect("create workspace");
    let permission_profile = PermissionProfile::read_only();
    let workspace_roots = workspace_roots_for(command_cwd.as_path());
    let permissions = permissions_for(&permission_profile, workspace_roots.as_slice());

    let roots = gather_read_roots(&command_cwd, &permissions, &HashMap::new(), &codex_home);
    let expected = dunce::canonicalize(helper_bin_dir(&codex_home)).expect("canonical helper dir");

    assert!(roots.contains(&expected));
}

#[test]
fn workspace_write_roots_remain_readable() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path().join("codex-home");
    let command_cwd = tmp.path().join("workspace");
    let writable_root = tmp.path().join("extra-write-root");
    fs::create_dir_all(&command_cwd).expect("create workspace");
    fs::create_dir_all(&writable_root).expect("create writable root");
    let writable_roots =
        vec![AbsolutePathBuf::from_absolute_path(&writable_root).expect("absolute writable root")];
    let permission_profile = workspace_write_profile(
        &writable_roots,
        /*exclude_tmpdir_env_var*/ true,
        /*exclude_slash_tmp*/ true,
    );
    let workspace_roots = workspace_roots_for(command_cwd.as_path());
    let permissions = permissions_for(&permission_profile, workspace_roots.as_slice());

    let roots = gather_read_roots(&command_cwd, &permissions, &HashMap::new(), &codex_home);
    let expected_writable = dunce::canonicalize(&writable_root).expect("canonical writable root");

    assert!(roots.contains(&expected_writable));
}

#[test]
fn build_payload_roots_preserves_helper_roots_when_read_override_is_provided() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path().join("codex-home");
    let workspace_root = tmp.path().join("workspace-root");
    let command_cwd = tmp.path().join("workspace");
    let readable_root = tmp.path().join("docs");
    fs::create_dir_all(&workspace_root).expect("create workspace root");
    fs::create_dir_all(&command_cwd).expect("create workspace");
    fs::create_dir_all(&readable_root).expect("create readable root");
    let permission_profile = PermissionProfile::read_only();
    let workspace_roots = workspace_roots_for(workspace_root.as_path());
    let permissions = permissions_for(&permission_profile, workspace_roots.as_slice());

    let (read_roots, write_roots) = build_payload_roots(
        &super::SandboxSetupRequest {
            permissions: &permissions,
            command_cwd: &command_cwd,
            env_map: &HashMap::new(),
            codex_home: &codex_home,
            proxy_enforced: false,
        },
        &super::SetupRootOverrides {
            read_roots: Some(vec![readable_root.clone()]),
            read_roots_include_platform_defaults: true,
            write_roots: None,
            deny_read_paths: None,
            deny_write_paths: None,
        },
    );
    let expected_helper =
        dunce::canonicalize(helper_bin_dir(&codex_home)).expect("canonical helper dir");
    let expected_cwd = dunce::canonicalize(&command_cwd).expect("canonical workspace");
    let expected_readable = dunce::canonicalize(&readable_root).expect("canonical readable root");

    assert_eq!(write_roots, Vec::<PathBuf>::new());
    assert!(read_roots.contains(&expected_helper));
    assert!(!read_roots.contains(&expected_cwd));
    assert!(read_roots.contains(&expected_readable));
    assert!(
        canonical_windows_platform_default_roots()
            .into_iter()
            .all(|path| read_roots.contains(&path))
    );
}

#[test]
fn build_payload_roots_replaces_full_read_policy_when_read_override_is_provided() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path().join("codex-home");
    let workspace_root = tmp.path().join("workspace-root");
    let command_cwd = tmp.path().join("workspace");
    let readable_root = tmp.path().join("docs");
    fs::create_dir_all(&workspace_root).expect("create workspace root");
    fs::create_dir_all(&command_cwd).expect("create workspace");
    fs::create_dir_all(&readable_root).expect("create readable root");
    let permission_profile = PermissionProfile::read_only();
    let workspace_roots = workspace_roots_for(workspace_root.as_path());
    let permissions = permissions_for(&permission_profile, workspace_roots.as_slice());

    let (read_roots, write_roots) = build_payload_roots(
        &super::SandboxSetupRequest {
            permissions: &permissions,
            command_cwd: &command_cwd,
            env_map: &HashMap::new(),
            codex_home: &codex_home,
            proxy_enforced: false,
        },
        &super::SetupRootOverrides {
            read_roots: Some(vec![readable_root.clone()]),
            read_roots_include_platform_defaults: false,
            write_roots: None,
            deny_read_paths: None,
            deny_write_paths: None,
        },
    );
    let expected_helper =
        dunce::canonicalize(helper_bin_dir(&codex_home)).expect("canonical helper dir");
    let expected_cwd = dunce::canonicalize(&command_cwd).expect("canonical workspace");
    let expected_readable = dunce::canonicalize(&readable_root).expect("canonical readable root");

    assert_eq!(write_roots, Vec::<PathBuf>::new());
    assert!(read_roots.contains(&expected_helper));
    assert!(!read_roots.contains(&expected_cwd));
    assert!(read_roots.contains(&expected_readable));
    assert!(
        canonical_windows_platform_default_roots()
            .into_iter()
            .all(|path| !read_roots.contains(&path))
    );
}

#[test]
fn effective_write_roots_match_payload_filtering_for_overrides() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path().join("codex-home");
    let command_cwd = tmp.path().join("workspace");
    let extra_root = tmp.path().join("extra-root");
    let sandbox_root = super::sandbox_dir(&codex_home);
    fs::create_dir_all(&codex_home).expect("create codex home");
    fs::create_dir_all(&command_cwd).expect("create workspace");
    fs::create_dir_all(&extra_root).expect("create extra root");
    fs::create_dir_all(&sandbox_root).expect("create sandbox root");
    let permission_profile = workspace_write_profile(
        &[],
        /*exclude_tmpdir_env_var*/ true,
        /*exclude_slash_tmp*/ true,
    );
    let workspace_roots = workspace_roots_for(command_cwd.as_path());
    let permissions = permissions_for(&permission_profile, workspace_roots.as_slice());
    let override_roots = vec![
        command_cwd.clone(),
        extra_root.clone(),
        codex_home.clone(),
        sandbox_root.clone(),
    ];
    let request = super::SandboxSetupRequest {
        permissions: &permissions,
        command_cwd: &command_cwd,
        env_map: &HashMap::new(),
        codex_home: &codex_home,
        proxy_enforced: false,
    };
    let overrides = super::SetupRootOverrides {
        read_roots: None,
        read_roots_include_platform_defaults: false,
        write_roots: Some(override_roots.clone()),
        deny_read_paths: None,
        deny_write_paths: None,
    };

    let effective_write_roots = super::effective_write_roots_for_setup(
        &permissions,
        &command_cwd,
        &HashMap::new(),
        &codex_home,
        Some(&override_roots),
    );
    let (_read_roots, payload_write_roots) = build_payload_roots(&request, &overrides);

    let expected_workspace = dunce::canonicalize(&command_cwd).expect("canonical workspace");
    let expected_extra = dunce::canonicalize(&extra_root).expect("canonical extra root");
    let forbidden_codex_home = dunce::canonicalize(&codex_home).expect("canonical codex home");
    let forbidden_sandbox = dunce::canonicalize(&sandbox_root).expect("canonical sandbox root");
    assert_eq!(effective_write_roots, payload_write_roots);
    assert!(effective_write_roots.contains(&expected_workspace));
    assert!(effective_write_roots.contains(&expected_extra));
    assert!(!effective_write_roots.contains(&forbidden_codex_home));
    assert!(!effective_write_roots.contains(&forbidden_sandbox));
}

#[test]
fn effective_write_roots_use_runtime_workspace_roots_for_workspace_root() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path().join("codex-home");
    let workspace_root = tmp.path().join("workspace");
    let command_cwd = workspace_root.join("subdir");
    fs::create_dir_all(&codex_home).expect("create codex home");
    fs::create_dir_all(&command_cwd).expect("create command cwd");

    let permission_profile = workspace_write_profile(
        &[],
        /*exclude_tmpdir_env_var*/ true,
        /*exclude_slash_tmp*/ true,
    );
    let workspace_roots = workspace_roots_for(workspace_root.as_path());
    let permissions = permissions_for(&permission_profile, workspace_roots.as_slice());

    let effective_write_roots = super::effective_write_roots_for_setup(
        &permissions,
        &command_cwd,
        &HashMap::new(),
        &codex_home,
        /*write_roots_override*/ None,
    );

    assert_eq!(
        effective_write_roots,
        vec![dunce::canonicalize(&workspace_root).expect("canonical workspace root")]
    );
}

#[test]
fn payload_deny_write_paths_merge_explicit_and_protected_children() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path().join("codex-home");
    let command_cwd = tmp.path().join("workspace");
    let extra_write_root = tmp.path().join("extra-write-root");
    let command_git = command_cwd.join(".git");
    let extra_codex = extra_write_root.join(".codex");
    let explicit_deny = tmp.path().join("explicit-deny");
    fs::create_dir_all(&command_git).expect("create command .git");
    fs::create_dir_all(&extra_codex).expect("create extra .codex");
    let writable_roots = vec![
        AbsolutePathBuf::from_absolute_path(&extra_write_root).expect("absolute writable root"),
    ];
    let permission_profile = workspace_write_profile(
        &writable_roots,
        /*exclude_tmpdir_env_var*/ true,
        /*exclude_slash_tmp*/ true,
    );
    let workspace_roots = workspace_roots_for(command_cwd.as_path());
    let permissions = permissions_for(&permission_profile, workspace_roots.as_slice());
    let request = super::SandboxSetupRequest {
        permissions: &permissions,
        command_cwd: &command_cwd,
        env_map: &HashMap::new(),
        codex_home: &codex_home,
        proxy_enforced: false,
    };

    let deny_write_paths =
        super::build_payload_deny_write_paths(&request, Some(vec![explicit_deny.clone()]));

    assert_eq!(
        [
            dunce::canonicalize(&command_git).expect("canonical command .git"),
            dunce::canonicalize(&extra_codex).expect("canonical extra .codex"),
            explicit_deny,
        ]
        .into_iter()
        .collect::<HashSet<PathBuf>>(),
        deny_write_paths.into_iter().collect()
    );
}

#[test]
fn full_read_roots_preserve_legacy_platform_defaults() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path().join("codex-home");
    let command_cwd = tmp.path().join("workspace");
    fs::create_dir_all(&command_cwd).expect("create workspace");
    let permission_profile = PermissionProfile::read_only();
    let workspace_roots = workspace_roots_for(command_cwd.as_path());
    let permissions = permissions_for(&permission_profile, workspace_roots.as_slice());

    let roots = gather_full_read_roots_for_permissions(
        &command_cwd,
        &permissions,
        &HashMap::new(),
        &codex_home,
    );

    assert!(
        canonical_windows_platform_default_roots()
            .into_iter()
            .all(|path| roots.contains(&path))
    );
}

#[test]
fn build_payload_deny_read_paths_preserves_explicit_paths() {
    let tmp = TempDir::new().expect("tempdir");
    let existing = tmp.path().join("secret.env");
    let missing = tmp.path().join("future.env");
    fs::write(&existing, "secret").expect("write existing");

    assert_eq!(
        super::build_payload_deny_read_paths(Some(vec![existing.clone(), missing.clone()])),
        vec![existing, missing]
    );
}
