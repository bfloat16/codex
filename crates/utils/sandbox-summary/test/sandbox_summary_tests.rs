use super::*;
use codex_protocol::permissions::NetworkSandboxPolicy;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;

#[test]
fn summarizes_external_sandbox_without_network_access_suffix() {
    let summary = summarize_sandbox_policy(&SandboxPolicy::ExternalSandbox {
        network_access: NetworkAccess::Restricted,
    });
    assert_eq!(summary, "external-sandbox");
}

#[test]
fn summarizes_external_sandbox_with_enabled_network() {
    let summary = summarize_sandbox_policy(&SandboxPolicy::ExternalSandbox {
        network_access: NetworkAccess::Enabled,
    });
    assert_eq!(summary, "external-sandbox (network access enabled)");
}

#[test]
fn summarizes_read_only_with_enabled_network() {
    let summary = summarize_sandbox_policy(&SandboxPolicy::ReadOnly {
        network_access: true,
    });
    assert_eq!(summary, "read-only (network access enabled)");
}

#[test]
fn workspace_write_summary_still_includes_network_access() {
    let root = if cfg!(windows) { "C:\\repo" } else { "/repo" };
    let writable_root = AbsolutePathBuf::try_from(root).unwrap();
    let summary = summarize_sandbox_policy(&SandboxPolicy::WorkspaceWrite {
        writable_roots: vec![writable_root.clone()],
        network_access: true,
        exclude_tmpdir_env_var: true,
        exclude_slash_tmp: true,
    });
    assert_eq!(
        summary,
        format!(
            "workspace-write [workdir, {}] (network access enabled)",
            writable_root.to_string_lossy()
        )
    );
}

#[test]
fn permission_profile_summary_uses_runtime_workspace_roots_and_hides_internal_writes() {
    let cwd = AbsolutePathBuf::try_from(if cfg!(windows) { "C:\\repo" } else { "/repo" }).unwrap();
    let extra_root = AbsolutePathBuf::try_from(if cfg!(windows) {
        "C:\\repo-extra"
    } else {
        "/repo-extra"
    })
    .unwrap();
    let hidden_root = AbsolutePathBuf::try_from(if cfg!(windows) {
        "C:\\Users\\test\\.codex\\memories"
    } else {
        "/Users/test/.codex/memories"
    })
    .unwrap();
    let profile = PermissionProfile::workspace_write_with(
        std::slice::from_ref(&hidden_root),
        NetworkSandboxPolicy::Restricted,
        /*exclude_tmpdir_env_var*/ false,
        /*exclude_slash_tmp*/ false,
    );

    let summary = summarize_permission_profile(&profile, &cwd, &[cwd.clone(), extra_root.clone()]);

    assert_eq!(
        summary,
        format!(
            "workspace-write [workdir, /tmp, $TMPDIR, {}]",
            extra_root.display()
        )
    );
}
