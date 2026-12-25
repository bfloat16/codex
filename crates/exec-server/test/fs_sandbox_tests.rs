use std::collections::HashMap;
use std::ffi::OsString;

use codex_protocol::models::PermissionProfile;
use codex_protocol::permissions::FileSystemAccessMode;
use codex_protocol::permissions::FileSystemPath;
use codex_protocol::permissions::FileSystemSandboxEntry;
use codex_protocol::permissions::FileSystemSandboxPolicy;
use codex_protocol::permissions::FileSystemSpecialPath;
use codex_protocol::permissions::NetworkSandboxPolicy;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use pretty_assertions::assert_eq;

use crate::ExecServerRuntimePaths;

use super::FileSystemSandboxRunner;
use super::SandboxCwd;
use super::add_helper_runtime_permissions;
use super::helper_env;
use super::helper_env_from_vars;
use super::helper_env_key_is_allowed;
use super::helper_read_roots;
use super::sandbox_cwd;

#[test]
fn helper_permissions_enable_minimal_reads_for_restricted_profile() {
    let cwd =
        AbsolutePathBuf::from_absolute_path(std::env::temp_dir().as_path()).expect("absolute cwd");
    let mut policy = restricted_policy(Vec::new());

    add_helper_runtime_permissions(&mut policy, /*helper_read_roots*/ &[], cwd.as_path());

    assert!(policy.include_platform_defaults());
}

#[test]
fn helper_permissions_enable_minimal_reads_for_restricted_profile_with_writes() {
    let cwd =
        AbsolutePathBuf::from_absolute_path(std::env::temp_dir().as_path()).expect("absolute cwd");
    let mut policy = restricted_policy(vec![path_entry(
        cwd.join("writable"),
        FileSystemAccessMode::Write,
    )]);

    add_helper_runtime_permissions(&mut policy, /*helper_read_roots*/ &[], cwd.as_path());

    assert!(policy.include_platform_defaults());
}

#[test]
fn helper_permissions_preserve_existing_writes() {
    let codex_self_exe = std::env::current_exe().expect("current exe");
    let runtime_paths =
        ExecServerRuntimePaths::new(codex_self_exe, /*codex_linux_sandbox_exe*/ None)
            .expect("runtime paths");
    let cwd =
        AbsolutePathBuf::from_absolute_path(std::env::temp_dir().as_path()).expect("absolute cwd");
    let writable = cwd.join("writable");
    let mut policy = restricted_policy(vec![path_entry(
        writable.clone(),
        FileSystemAccessMode::Write,
    )]);
    let readable = runtime_paths.codex_self_exe.clone();

    add_helper_runtime_permissions(
        &mut policy,
        &helper_read_roots(&runtime_paths),
        cwd.as_path(),
    );

    assert!(policy.can_read_local_path_with_cwd(readable.as_path(), cwd.as_path()));
    assert!(policy.can_write_local_path_with_cwd(writable.as_path(), cwd.as_path()));
}

#[test]
fn helper_env_carries_only_allowlisted_runtime_vars() {
    let env = helper_env();

    let expected = std::env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.to_string_lossy();
            helper_env_key_is_allowed(&key)
                .then(|| (key.into_owned(), value.to_string_lossy().into_owned()))
        })
        .collect::<HashMap<_, _>>();

    assert_eq!(env, expected);
}

#[test]
fn helper_env_preserves_path_for_system_bwrap_discovery_without_leaking_secrets() {
    let env = helper_env_from_vars(
        [
            ("PATH", "/usr/bin:/bin"),
            ("TMPDIR", "/tmp/codex"),
            ("TMP", "/tmp"),
            ("TEMP", "/tmp"),
            ("HOME", "/home/user"),
            ("OPENAI_API_KEY", "secret"),
            ("HTTPS_PROXY", "http://proxy.example"),
        ]
        .map(|(key, value)| (OsString::from(key), OsString::from(value))),
    );

    assert_eq!(
        env,
        HashMap::from([
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("TMPDIR".to_string(), "/tmp/codex".to_string()),
            ("TMP".to_string(), "/tmp".to_string()),
            ("TEMP".to_string(), "/tmp".to_string()),
        ])
    );
}

#[cfg(target_os = "macos")]
#[test]
fn helper_env_preserves_corefoundation_text_encoding() {
    let env = helper_env_from_vars(
        [
            ("__CF_USER_TEXT_ENCODING", "0x1F6:0x0:0x0"),
            ("HOME", "/Users/test"),
        ]
        .map(|(key, value)| (OsString::from(key), OsString::from(value))),
    );

    assert_eq!(
        env,
        HashMap::from([(
            "__CF_USER_TEXT_ENCODING".to_string(),
            "0x1F6:0x0:0x0".to_string(),
        )])
    );
}

#[cfg(windows)]
#[test]
fn helper_env_preserves_windows_path_key_for_system_bwrap_discovery() {
    let env = helper_env_from_vars(
        [
            ("Path", r"C:\Windows\System32"),
            ("PATH_INJECTION", "bad"),
            ("OPENAI_API_KEY", "secret"),
        ]
        .map(|(key, value)| (OsString::from(key), OsString::from(value))),
    );

    assert_eq!(
        env,
        HashMap::from([("Path".to_string(), r"C:\Windows\System32".to_string())])
    );
}

#[test]
fn sandbox_exec_request_carries_helper_env() {
    let Some((path_key, path)) = std::env::vars_os().find(|(key, _)| {
        let key = key.to_string_lossy();
        key == "PATH" || (cfg!(windows) && key.eq_ignore_ascii_case("PATH"))
    }) else {
        return;
    };
    let path_key = path_key.to_string_lossy().into_owned();
    let path = path.to_string_lossy().into_owned();
    let codex_self_exe = std::env::current_exe().expect("current exe");
    let runtime_paths = ExecServerRuntimePaths::new(codex_self_exe.clone(), Some(codex_self_exe))
        .expect("runtime paths");
    let runner = FileSystemSandboxRunner::new(runtime_paths);
    let native_cwd = AbsolutePathBuf::current_dir().expect("cwd");
    let cwd = PathUri::from_abs_path(&native_cwd);
    let file_system_policy = restricted_policy(vec![
        #[cfg(windows)]
        special_entry(FileSystemSpecialPath::Root, FileSystemAccessMode::Read),
        path_entry(native_cwd.clone(), FileSystemAccessMode::Write),
    ]);
    let network_policy = NetworkSandboxPolicy::Restricted;
    let permission_profile =
        PermissionProfile::from_runtime_permissions(&file_system_policy, network_policy);
    let sandbox_context = sandbox_context_with_cwd(&file_system_policy, cwd.clone());
    let sandbox_cwd = SandboxCwd {
        uri: cwd,
        native: native_cwd,
    };
    #[cfg(windows)]
    let sandbox_context = {
        if codex_sandboxing::get_platform_sandbox(/*windows_sandbox_enabled*/ false).is_none() {
            let error = runner
                .sandbox_exec_request(
                    &permission_profile,
                    &sandbox_cwd,
                    std::slice::from_ref(&sandbox_cwd.native),
                    &sandbox_context,
                )
                .expect_err("disabled Windows sandbox must not run the helper unsandboxed");
            assert_eq!(
                error.message,
                "filesystem sandbox cannot be enforced on this executor"
            );
        }
        crate::FileSystemSandboxContext {
            windows_sandbox_level:
                codex_protocol::config_types::WindowsSandboxLevel::RestrictedToken,
            ..sandbox_context
        }
    };

    let request = runner
        .sandbox_exec_request(
            &permission_profile,
            &sandbox_cwd,
            std::slice::from_ref(&sandbox_cwd.native),
            &sandbox_context,
        )
        .expect("sandbox exec request");

    assert_eq!(request.env.get(&path_key), Some(&path));
}

#[test]
fn sandbox_cwd_uses_context_cwd() {
    let native_cwd =
        AbsolutePathBuf::from_absolute_path(std::env::temp_dir().as_path()).expect("absolute cwd");
    let cwd = PathUri::from_abs_path(&native_cwd);
    let policy = restricted_policy(vec![special_entry(
        FileSystemSpecialPath::project_roots(/*subpath*/ None),
        FileSystemAccessMode::Write,
    )]);
    let sandbox_context = sandbox_context_with_cwd(&policy, cwd.clone());

    assert_eq!(
        sandbox_cwd(&sandbox_context).expect("sandbox cwd"),
        SandboxCwd {
            uri: cwd,
            native: native_cwd
        }
    );
}

#[test]
fn sandbox_cwd_rejects_non_native_context_cwd_without_fallback() {
    let cwd = non_native_cwd();
    let policy = restricted_policy(vec![special_entry(
        FileSystemSpecialPath::project_roots(/*subpath*/ None),
        FileSystemAccessMode::Write,
    )]);
    let sandbox_context = sandbox_context_with_cwd(&policy, cwd.clone());

    let err = sandbox_cwd(&sandbox_context).expect_err("non-native cwd should be rejected");

    assert_eq!(
        err,
        crate::rpc::invalid_request(format!("'{cwd}' is invalid on '{}'", std::env::consts::OS))
    );
}

#[test]
fn sandbox_cwd_rejects_cwd_dependent_profile_without_context_cwd() {
    let policy = FileSystemSandboxPolicy::restricted(vec![FileSystemSandboxEntry {
        path: FileSystemPath::Special {
            value: FileSystemSpecialPath::project_roots(/*subpath*/ None),
        },
        access: FileSystemAccessMode::Write,
        missing_path_behavior: None,
    }]);
    let sandbox_context = codex_file_system::FileSystemSandboxContext::from_permission_profile(
        PermissionProfile::from_runtime_permissions(&policy, NetworkSandboxPolicy::Restricted),
    );

    let err = sandbox_cwd(&sandbox_context).expect_err("missing cwd should be rejected");

    assert_eq!(
        err.message,
        "file system sandbox context with dynamic permissions requires cwd"
    );
}

#[test]
fn helper_permissions_include_only_the_helper_executable() {
    let codex_self_exe = std::env::current_exe().expect("current exe");
    let runtime_paths =
        ExecServerRuntimePaths::new(codex_self_exe, /*codex_linux_sandbox_exe*/ None)
            .expect("runtime paths");
    let cwd =
        AbsolutePathBuf::from_absolute_path(std::env::temp_dir().as_path()).expect("absolute cwd");
    let mut policy = restricted_policy(Vec::new());
    let parent = runtime_paths
        .codex_self_exe
        .parent()
        .expect("current exe parent");
    let sibling = parent.join("credentials.json");

    add_helper_runtime_permissions(
        &mut policy,
        &helper_read_roots(&runtime_paths),
        cwd.as_path(),
    );

    assert!(
        policy.can_read_local_path_with_cwd(runtime_paths.codex_self_exe.as_path(), cwd.as_path(),)
    );
    assert!(!policy.can_read_local_path_with_cwd(parent.as_path(), cwd.as_path()));
    assert!(!policy.can_read_local_path_with_cwd(sibling.as_path(), cwd.as_path()));
}

#[test]
fn helper_permissions_include_only_linux_sandbox_alias_executable() {
    let root = tempfile::tempdir().expect("temp dir");
    let codex_self_exe = root.path().join("bin").join("codex");
    let codex_linux_sandbox_exe = root.path().join("aliases").join("codex-linux-sandbox");
    let runtime_paths = ExecServerRuntimePaths::new(codex_self_exe, Some(codex_linux_sandbox_exe))
        .expect("runtime paths");
    let cwd =
        AbsolutePathBuf::from_absolute_path(std::env::temp_dir().as_path()).expect("absolute cwd");
    let mut policy = restricted_policy(Vec::new());
    let codex_parent = runtime_paths.codex_self_exe.parent().expect("codex parent");
    let alias = runtime_paths
        .codex_linux_sandbox_exe
        .as_ref()
        .expect("linux sandbox alias");
    let alias_parent = alias.parent().expect("alias parent");

    add_helper_runtime_permissions(
        &mut policy,
        &helper_read_roots(&runtime_paths),
        cwd.as_path(),
    );

    assert!(
        policy.can_read_local_path_with_cwd(runtime_paths.codex_self_exe.as_path(), cwd.as_path(),)
    );
    assert!(policy.can_read_local_path_with_cwd(alias.as_path(), cwd.as_path()));
    assert!(!policy.can_read_local_path_with_cwd(codex_parent.as_path(), cwd.as_path()));
    assert!(!policy.can_read_local_path_with_cwd(alias_parent.as_path(), cwd.as_path()));
}

fn restricted_policy(entries: Vec<FileSystemSandboxEntry>) -> FileSystemSandboxPolicy {
    FileSystemSandboxPolicy::restricted(entries)
}

fn sandbox_context_with_cwd(
    policy: &FileSystemSandboxPolicy,
    cwd: PathUri,
) -> crate::FileSystemSandboxContext {
    codex_file_system::FileSystemSandboxContext::from_permission_profile_with_cwd(
        PermissionProfile::from_runtime_permissions(policy, NetworkSandboxPolicy::Restricted),
        cwd,
    )
}

fn non_native_cwd() -> PathUri {
    #[cfg(unix)]
    let uri = "file://server/share/checkout";
    #[cfg(windows)]
    let uri = "file:///usr/local/checkout";

    PathUri::parse(uri).expect("non-native cwd URI")
}

fn path_entry(path: AbsolutePathBuf, access: FileSystemAccessMode) -> FileSystemSandboxEntry {
    FileSystemSandboxEntry {
        path: path.into(),
        access,
        missing_path_behavior: None,
    }
}

fn special_entry(
    value: FileSystemSpecialPath,
    access: FileSystemAccessMode,
) -> FileSystemSandboxEntry {
    FileSystemSandboxEntry {
        path: FileSystemPath::Special { value },
        access,
        missing_path_behavior: None,
    }
}
