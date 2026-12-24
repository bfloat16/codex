use super::SpawnPrepOptions;
use super::deny_root_capabilities_for_path;
use super::legacy_session_capability_roots;
use super::prepare_legacy_spawn_context;
use super::prepare_spawn_context_common;
use super::root_capability_sids;
use crate::cap::load_or_create_cap_sids;
use crate::cap::workspace_write_cap_sid_for_root;
use crate::resolved_permissions::ResolvedWindowsSandboxPermissions;
use codex_protocol::models::PermissionProfile;
use codex_protocol::permissions::NetworkSandboxPolicy;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;
use std::collections::HashMap;
use std::path::Path;
use tempfile::TempDir;

fn workspace_profile(
    network_policy: NetworkSandboxPolicy,
    writable_roots: &[AbsolutePathBuf],
    exclude_tmpdir_env_var: bool,
    exclude_slash_tmp: bool,
) -> PermissionProfile {
    PermissionProfile::workspace_write_with(
        writable_roots,
        network_policy,
        exclude_tmpdir_env_var,
        exclude_slash_tmp,
    )
}

fn workspace_roots_for(root: &Path) -> Vec<AbsolutePathBuf> {
    vec![AbsolutePathBuf::from_absolute_path(root).expect("absolute workspace root")]
}

fn should_apply_network_block(permission_profile: &PermissionProfile) -> bool {
    ResolvedWindowsSandboxPermissions::try_from_permission_profile_for_workspace_roots(
        permission_profile,
        &[],
    )
    .expect("managed permission profile")
    .should_apply_network_block()
}

#[test]
fn no_network_env_rewrite_applies_for_workspace_write() {
    assert!(should_apply_network_block(
        &PermissionProfile::workspace_write()
    ));
}

#[test]
fn no_network_env_rewrite_skips_when_network_access_is_allowed() {
    assert!(!should_apply_network_block(&workspace_profile(
        NetworkSandboxPolicy::Enabled,
        &[],
        /*exclude_tmpdir_env_var*/ false,
        /*exclude_slash_tmp*/ false,
    )));
}

#[test]
fn legacy_spawn_env_applies_offline_network_rewrite() {
    let codex_home = TempDir::new().expect("tempdir");
    let cwd = TempDir::new().expect("tempdir");
    let mut env_map = HashMap::new();
    let workspace_roots = workspace_roots_for(cwd.path());

    let _context = prepare_legacy_spawn_context(
        &PermissionProfile::workspace_write(),
        workspace_roots.as_slice(),
        codex_home.path(),
        cwd.path(),
        &mut env_map,
        &["cmd.exe".to_string()],
        SpawnPrepOptions {
            inherit_path: true,
            add_git_safe_directory: false,
        },
    )
    .expect("legacy env prep");

    assert_eq!(env_map.get("SBX_NONET_ACTIVE"), Some(&"1".to_string()));
    assert_eq!(
        env_map.get("HTTP_PROXY"),
        Some(&"http://127.0.0.1:9".to_string())
    );
}

#[test]
fn common_spawn_env_keeps_network_env_unchanged() {
    let codex_home = TempDir::new().expect("tempdir");
    let cwd = TempDir::new().expect("tempdir");
    let mut env_map = HashMap::from([(
        "HTTP_PROXY".to_string(),
        "http://user.proxy:8080".to_string(),
    )]);
    let workspace_roots = workspace_roots_for(cwd.path());

    let context = prepare_spawn_context_common(
        &PermissionProfile::workspace_write(),
        workspace_roots.as_slice(),
        codex_home.path(),
        cwd.path(),
        &mut env_map,
        &["cmd.exe".to_string()],
        SpawnPrepOptions {
            inherit_path: true,
            add_git_safe_directory: true,
        },
    )
    .expect("preserve existing env prep");
    assert!(context.uses_write_capabilities);

    assert_eq!(env_map.get("SBX_NONET_ACTIVE"), None);
    assert_eq!(
        env_map.get("HTTP_PROXY"),
        Some(&"http://user.proxy:8080".to_string())
    );
}

#[test]
fn legacy_session_capability_roots_use_runtime_workspace_roots_for_workspace_root() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path().join("codex-home");
    let workspace_root = tmp.path().join("workspace");
    let command_cwd = workspace_root.join("subdir");
    std::fs::create_dir_all(&codex_home).expect("create codex home");
    std::fs::create_dir_all(&command_cwd).expect("create command cwd");

    let permission_profile = workspace_profile(
        NetworkSandboxPolicy::Restricted,
        &[],
        /*exclude_tmpdir_env_var*/ true,
        /*exclude_slash_tmp*/ true,
    );
    let workspace_roots = workspace_roots_for(workspace_root.as_path());
    let permissions =
        ResolvedWindowsSandboxPermissions::try_from_permission_profile_for_workspace_roots(
            &permission_profile,
            workspace_roots.as_slice(),
        )
        .expect("managed permission profile");

    let roots =
        legacy_session_capability_roots(&permissions, &command_cwd, &HashMap::new(), &codex_home);

    assert_eq!(
        roots,
        vec![dunce::canonicalize(&workspace_root).expect("canonical workspace root")]
    );
}

#[test]
fn root_capability_sids_only_include_active_roots() {
    let temp = TempDir::new().expect("tempdir");
    let codex_home = temp.path().join("codex-home");
    let workspace = temp.path().join("workspace");
    let active_root = temp.path().join("active-root");
    let stale_root = temp.path().join("stale-root");
    std::fs::create_dir_all(&codex_home).expect("create codex home");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    std::fs::create_dir_all(&active_root).expect("create active root");
    std::fs::create_dir_all(&stale_root).expect("create stale root");

    let stale_sid =
        workspace_write_cap_sid_for_root(&codex_home, &workspace, &stale_root).expect("stale sid");
    let active_sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &active_root)
        .expect("active sid");
    let workspace_sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &workspace)
        .expect("workspace sid");
    let caps = load_or_create_cap_sids(&codex_home).expect("load caps");

    let sid_strs = root_capability_sids(
        &codex_home,
        &workspace,
        vec![workspace.clone(), active_root],
    )
    .expect("root capabilities")
    .into_iter()
    .map(|root_sid| root_sid.sid_str)
    .collect::<Vec<_>>();

    assert_eq!(sid_strs.len(), 2);
    assert!(sid_strs.contains(&workspace_sid));
    assert!(sid_strs.contains(&active_sid));
    assert!(!sid_strs.contains(&stale_sid));
    assert!(!sid_strs.contains(&caps.workspace));
}

#[test]
fn legacy_deny_path_includes_nested_active_root_sid() {
    let temp = TempDir::new().expect("tempdir");
    let codex_home = temp.path().join("codex-home");
    let workspace = temp.path().join("workspace");
    let protected_dir = workspace.join(".codex");
    let nested_root = protected_dir.join("nested-root");
    let unrelated_root = temp.path().join("unrelated-root");
    std::fs::create_dir_all(&codex_home).expect("create codex home");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    std::fs::create_dir_all(&nested_root).expect("create nested root");
    std::fs::create_dir_all(&unrelated_root).expect("create unrelated root");

    let workspace_sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &workspace)
        .expect("workspace sid");
    let nested_sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &nested_root)
        .expect("nested sid");
    let unrelated_sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &unrelated_root)
        .expect("unrelated sid");
    let root_sids = root_capability_sids(
        &codex_home,
        &workspace,
        vec![workspace.clone(), nested_root, unrelated_root],
    )
    .expect("root capabilities");

    let deny_sid_strs = deny_root_capabilities_for_path(&protected_dir, &root_sids)
        .into_iter()
        .map(|root_sid| root_sid.sid_str.clone())
        .collect::<Vec<_>>();

    assert_eq!(deny_sid_strs, vec![workspace_sid, nested_sid]);
    assert!(!deny_sid_strs.contains(&unrelated_sid));
}

#[test]
fn legacy_capability_roots_use_effective_write_roots() {
    let temp = TempDir::new().expect("tempdir");
    let codex_home = temp.path().join("codex-home");
    let workspace = temp.path().join("workspace");
    let active_root = temp.path().join("active-root");
    let sandbox_root = codex_home.join(".sandbox");
    std::fs::create_dir_all(&codex_home).expect("create codex home");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    std::fs::create_dir_all(&active_root).expect("create active root");
    std::fs::create_dir_all(&sandbox_root).expect("create sandbox root");

    let writable_roots = vec![
        AbsolutePathBuf::try_from(active_root.as_path()).expect("active root"),
        AbsolutePathBuf::try_from(codex_home.as_path()).expect("codex home"),
        AbsolutePathBuf::try_from(sandbox_root.as_path()).expect("sandbox root"),
    ];
    let permission_profile = workspace_profile(
        NetworkSandboxPolicy::Restricted,
        &writable_roots,
        /*exclude_tmpdir_env_var*/ true,
        /*exclude_slash_tmp*/ true,
    );
    let workspace_roots = workspace_roots_for(workspace.as_path());
    let permissions =
        ResolvedWindowsSandboxPermissions::try_from_permission_profile_for_workspace_roots(
            &permission_profile,
            workspace_roots.as_slice(),
        )
        .expect("managed permission profile");

    let roots =
        legacy_session_capability_roots(&permissions, &workspace, &HashMap::new(), &codex_home);

    assert!(roots.contains(&dunce::canonicalize(&workspace).expect("workspace")));
    assert!(roots.contains(&dunce::canonicalize(&active_root).expect("active root")));
    assert!(!roots.contains(&dunce::canonicalize(&codex_home).expect("codex home")));
    assert!(!roots.contains(&dunce::canonicalize(&sandbox_root).expect("sandbox root")));
}
