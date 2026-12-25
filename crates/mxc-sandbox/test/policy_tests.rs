use std::collections::HashMap;
use std::path::PathBuf;

use codex_protocol::models::PermissionProfile;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;

use crate::MxcSpawnSpec;
use crate::build_container_request;
use crate::is_strict_read_only;
use crate::policy::encode_posix_exec_command;
use crate::policy::encode_windows_command_line;

fn sample_cwd() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"C:\work\repo")
    } else {
        PathBuf::from("/work/repo")
    }
}

#[test]
fn windows_command_line_encoding_preserves_quotes_spaces_and_backslashes() {
    let argv = vec![
        r"C:\Program Files\PowerShell\7\pwsh.exe".to_string(),
        "-Command".to_string(),
        r#"Write-Output "hello world" C:\tmp\"#.to_string(),
    ];
    let encoded = encode_windows_command_line(&argv);
    assert_eq!(
        encoded,
        r#""C:\Program Files\PowerShell\7\pwsh.exe" -Command "Write-Output \"hello world\" C:\tmp\\""#
    );
}

#[test]
fn posix_exec_encoding_single_quotes_every_argument() {
    let argv = vec![
        "/bin/sh".to_string(),
        "-c".to_string(),
        "echo 'hello world'".to_string(),
    ];
    assert_eq!(
        encode_posix_exec_command(&argv),
        r"exec '/bin/sh' '-c' 'echo '\''hello world'\'''"
    );
}

#[test]
fn read_only_profile_grants_zero_readwrite_paths() {
    let cwd = sample_cwd();
    let profile = PermissionProfile::read_only();
    let fs_policy = profile.file_system_sandbox_policy();
    assert!(is_strict_read_only(&fs_policy, &cwd));

    let spec = MxcSpawnSpec {
        command: vec!["echo".to_string(), "hi".to_string()],
        cwd: cwd.clone(),
        sandbox_policy_cwd: cwd.clone(),
        workspace_roots: vec![AbsolutePathBuf::from_absolute_path(&cwd).expect("abs cwd")],
        permission_profile: profile,
        env: HashMap::new(),
        timeout_ms: Some(5_000),
        tty: false,
        stdin_open: false,
        network_proxy_url: None,
    };

    let request = build_container_request(&spec).expect("build read-only request");
    let fs = request.filesystem.expect("filesystem policy");
    assert!(
        fs.readwrite_paths.is_empty(),
        "read-only MXC policy must have zero readwrite_paths, got: {:?}",
        fs.readwrite_paths
    );
    assert!(
        fs.readonly_paths
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&cwd.to_string_lossy()))
    );
}

#[test]
fn workspace_write_profile_grants_workspace_rw_and_protects_dot_git() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(temp.path().join(".git")).expect("create .git");
    let cwd = temp.path().to_path_buf();
    let profile = PermissionProfile::workspace_write();
    let fs_policy = profile.file_system_sandbox_policy();
    assert!(!is_strict_read_only(&fs_policy, &cwd));

    let spec = MxcSpawnSpec {
        command: vec!["echo".to_string(), "hi".to_string()],
        cwd: cwd.clone(),
        sandbox_policy_cwd: cwd.clone(),
        workspace_roots: vec![AbsolutePathBuf::from_absolute_path(&cwd).expect("abs cwd")],
        permission_profile: profile,
        env: HashMap::new(),
        timeout_ms: None,
        tty: false,
        stdin_open: false,
        network_proxy_url: None,
    };

    let request = build_container_request(&spec).expect("build workspace-write request");
    let fs = request.filesystem.expect("filesystem policy");
    assert!(
        fs.readwrite_paths
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&cwd.to_string_lossy())),
        "expected workspace root in readwrite_paths: {:?}",
        fs.readwrite_paths
    );
    let dot_git = cwd.join(".git").to_string_lossy().into_owned();
    assert!(
        fs.readonly_paths
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&dot_git)),
        "expected .git in readonly_paths: {:?}",
        fs.readonly_paths
    );
}

#[test]
fn mxc_probe_and_read_only_enforcement_smoke_test() {
    if !crate::is_available() {
        eprintln!("MXC native process sandbox unavailable on this host; skipping live smoke test");
        return;
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let probe_file = temp.path().join("read_me.txt");
    let blocked_file = temp.path().join("should_not_exist.txt");
    std::fs::write(&probe_file, "mxc-ok").expect("write probe file");

    let env: HashMap<String, String> = std::env::vars().collect();

    // 1. Reading in read-only mode succeeds.
    let read_cmd = if cfg!(windows) {
        vec![
            "cmd.exe".to_string(),
            "/c".to_string(),
            format!("type \"{}\"", probe_file.display()),
        ]
    } else {
        vec![
            "/bin/cat".to_string(),
            probe_file.to_string_lossy().into_owned(),
        ]
    };
    let read_out = crate::run_captured(MxcSpawnSpec {
        command: read_cmd,
        cwd: temp.path().to_path_buf(),
        sandbox_policy_cwd: temp.path().to_path_buf(),
        workspace_roots: vec![AbsolutePathBuf::from_absolute_path(temp.path()).expect("abs")],
        permission_profile: PermissionProfile::read_only(),
        env: env.clone(),
        timeout_ms: Some(15_000),
        tty: false,
        stdin_open: false,
        network_proxy_url: None,
    })
    .expect("read-only MXC command should execute");
    assert_eq!(
        read_out.exit_code,
        0,
        "read failed: stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&read_out.stdout),
        String::from_utf8_lossy(&read_out.stderr),
    );
    assert!(
        String::from_utf8_lossy(&read_out.stdout).contains("mxc-ok"),
        "expected probe content in stdout, got: {:?}",
        String::from_utf8_lossy(&read_out.stdout)
    );

    // 2. Writing in read-only mode is blocked by MXC.
    let write_cmd = if cfg!(windows) {
        vec![
            "cmd.exe".to_string(),
            "/c".to_string(),
            format!("echo nope > \"{}\"", blocked_file.display()),
        ]
    } else {
        vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            format!("echo nope > '{}'", blocked_file.display()),
        ]
    };
    let write_out = crate::run_captured(MxcSpawnSpec {
        command: write_cmd,
        cwd: temp.path().to_path_buf(),
        sandbox_policy_cwd: temp.path().to_path_buf(),
        workspace_roots: vec![AbsolutePathBuf::from_absolute_path(temp.path()).expect("abs")],
        permission_profile: PermissionProfile::read_only(),
        env,
        timeout_ms: Some(15_000),
        tty: false,
        stdin_open: false,
        network_proxy_url: None,
    })
    .expect("read-only MXC write attempt should return exit result");
    assert_ne!(write_out.exit_code, 0, "write in read-only mode must fail");
    assert!(
        !blocked_file.exists(),
        "read-only MXC sandbox must block file creation"
    );
}

#[tokio::test]
async fn mxc_spawn_process_streams_output_and_enforces_workspace_write() {
    if !crate::is_available() {
        return;
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let created_file = temp.path().join("created_in_workspace.txt");
    let env: HashMap<String, String> = std::env::vars().collect();

    let cmd = if cfg!(windows) {
        vec![
            "cmd.exe".to_string(),
            "/c".to_string(),
            format!(
                "echo streamed-ok && echo hello > \"{}\"",
                created_file.display()
            ),
        ]
    } else {
        vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            format!(
                "echo streamed-ok && echo hello > '{}'",
                created_file.display()
            ),
        ]
    };

    let mut spawned = crate::spawn_process(MxcSpawnSpec {
        command: cmd,
        cwd: temp.path().to_path_buf(),
        sandbox_policy_cwd: temp.path().to_path_buf(),
        workspace_roots: vec![AbsolutePathBuf::from_absolute_path(temp.path()).expect("abs")],
        permission_profile: PermissionProfile::workspace_write(),
        env,
        timeout_ms: Some(15_000),
        tty: false,
        stdin_open: false,
        network_proxy_url: None,
    })
    .expect("spawn MXC process");

    let mut stdout = Vec::new();
    while let Some(chunk) = spawned.stdout_rx.recv().await {
        stdout.extend_from_slice(&chunk);
    }
    let exit_code = spawned.exit_rx.await.expect("exit code");
    assert_eq!(exit_code, 0);
    assert!(
        String::from_utf8_lossy(&stdout).contains("streamed-ok"),
        "expected streamed stdout, got: {:?}",
        String::from_utf8_lossy(&stdout)
    );
    assert!(
        created_file.exists(),
        "workspace-write MXC sandbox should allow writes inside workspace"
    );
}

#[test]
fn managed_network_proxy_forces_proxy_only_egress_and_sets_runtime_config() {
    let cwd = sample_cwd();
    let profile = PermissionProfile::from_runtime_permissions(
        &PermissionProfile::workspace_write().file_system_sandbox_policy(),
        codex_protocol::permissions::NetworkSandboxPolicy::Enabled,
    );
    let request = build_container_request(&MxcSpawnSpec {
        command: vec!["echo".to_string(), "hi".to_string()],
        cwd: cwd.clone(),
        sandbox_policy_cwd: cwd.clone(),
        workspace_roots: vec![AbsolutePathBuf::from_absolute_path(&cwd).expect("abs cwd")],
        permission_profile: profile,
        env: HashMap::new(),
        timeout_ms: None,
        tty: false,
        stdin_open: false,
        network_proxy_url: Some("http://127.0.0.1:3128".to_string()),
    })
    .expect("build managed-proxy request");

    let network = request.network.expect("network policy");
    let egress = network.egress.expect("egress policy");
    assert_eq!(egress.default, Some(mxc_sdk::v1::NetworkAction::Deny));
    assert!(egress.allow.is_none());
    assert!(egress.deny.is_none());
    assert_eq!(
        network.runtime_config.and_then(|cfg| cfg.network_proxy),
        Some("http://127.0.0.1:3128".to_string())
    );
}

#[test]
fn resolve_network_proxy_url_prefers_env_and_falls_back_to_loopback_ports() {
    let mut env = HashMap::new();
    assert_eq!(
        crate::resolve_network_proxy_url(&env, &[3128, 3129]),
        Some("http://127.0.0.1:3128".to_string())
    );
    env.insert(
        "HTTP_PROXY".to_string(),
        "http://127.0.0.1:4100".to_string(),
    );
    assert_eq!(
        crate::resolve_network_proxy_url(&env, &[3128]),
        Some("http://127.0.0.1:4100".to_string())
    );
    assert_eq!(crate::resolve_network_proxy_url(&HashMap::new(), &[]), None);
}

#[test]
fn mxc_managed_network_proxy_smoke_test() {
    if !crate::is_available() {
        return;
    }

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
    let port = listener.local_addr().expect("local addr").port();
    let proxy_url = format!("http://127.0.0.1:{port}");
    let temp = tempfile::tempdir().expect("tempdir");
    let mut env: HashMap<String, String> = std::env::vars().collect();
    env.insert("HTTP_PROXY".to_string(), proxy_url.clone());

    let cmd = if cfg!(windows) {
        vec![
            "cmd.exe".to_string(),
            "/c".to_string(),
            "echo PROXY=%HTTP_PROXY%".to_string(),
        ]
    } else {
        vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            "echo PROXY=$HTTP_PROXY".to_string(),
        ]
    };

    let output = crate::run_captured(MxcSpawnSpec {
        command: cmd,
        cwd: temp.path().to_path_buf(),
        sandbox_policy_cwd: temp.path().to_path_buf(),
        workspace_roots: vec![AbsolutePathBuf::from_absolute_path(temp.path()).expect("abs")],
        permission_profile: PermissionProfile::read_only(),
        env,
        timeout_ms: Some(15_000),
        tty: false,
        stdin_open: false,
        network_proxy_url: Some(proxy_url.clone()),
    })
    .expect("MXC managed-proxy container should launch");

    drop(listener);
    assert_eq!(
        output.exit_code,
        0,
        "managed-proxy command failed: stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains(&proxy_url),
        "expected HTTP_PROXY={proxy_url} in stdout, got: {:?}",
        String::from_utf8_lossy(&output.stdout),
    );
}
