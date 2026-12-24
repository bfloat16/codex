use super::*;
use codex_protocol::models::ManagedFileSystemPermissions;
use codex_protocol::permissions::FileSystemAccessMode;
use codex_protocol::permissions::FileSystemSandboxEntry;
use codex_protocol::permissions::FileSystemSpecialPath;
use codex_protocol::permissions::project_roots_glob_pattern;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

fn workspace_roots_for(root: &Path) -> Vec<AbsolutePathBuf> {
    vec![AbsolutePathBuf::from_absolute_path(root).expect("absolute workspace root")]
}

#[test]
fn permission_profile_workspace_write_uses_windows_temp_env_vars() {
    let tmp = TempDir::new().expect("tempdir");
    let cwd = tmp.path().join("workspace");
    let temp_dir = tmp.path().join("temp");
    std::fs::create_dir_all(&cwd).expect("create cwd");
    std::fs::create_dir_all(&temp_dir).expect("create temp dir");

    let mut env_map = HashMap::new();
    env_map.insert("TEMP".to_string(), temp_dir.to_string_lossy().to_string());
    env_map.insert("TMP".to_string(), temp_dir.to_string_lossy().to_string());

    let permissions = ResolvedWindowsSandboxPermissions::try_from_permission_profile(
        &PermissionProfile::workspace_write(),
    )
    .expect("managed permission profile");
    let roots = permissions
        .writable_roots_for_cwd(&cwd, &env_map)
        .into_iter()
        .map(|root| root.root)
        .collect::<std::collections::HashSet<_>>();

    let expected_roots = [
        temp_dir,
        dunce::canonicalize(&cwd).expect("canonicalize cwd"),
    ]
    .into_iter()
    .collect::<std::collections::HashSet<_>>();

    assert_eq!(expected_roots, roots);
}

#[test]
fn permission_profile_workspace_root_uses_runtime_workspace_roots() {
    let tmp = TempDir::new().expect("tempdir");
    let workspace_root = tmp.path().join("workspace");
    let command_cwd = workspace_root.join("subdir");
    std::fs::create_dir_all(&command_cwd).expect("create command cwd");

    let permission_profile = PermissionProfile::Managed {
        file_system: ManagedFileSystemPermissions::Restricted {
            entries: vec![FileSystemSandboxEntry {
                path: FileSystemPath::Special {
                    value: FileSystemSpecialPath::project_roots(/*subpath*/ None),
                },
                access: FileSystemAccessMode::Write,
                missing_path_behavior: None,
            }],
            glob_scan_max_depth: None,
        },
        network: NetworkSandboxPolicy::Restricted,
    };
    let workspace_roots = workspace_roots_for(workspace_root.as_path());
    let permissions =
        ResolvedWindowsSandboxPermissions::try_from_permission_profile_for_workspace_roots(
            &permission_profile,
            workspace_roots.as_slice(),
        )
        .expect("managed permission profile");

    let roots = permissions
        .writable_roots_for_cwd(&command_cwd, &HashMap::new())
        .into_iter()
        .map(|root| root.root)
        .collect::<Vec<_>>();

    assert_eq!(
        roots,
        vec![dunce::canonicalize(&workspace_root).expect("canonical workspace root")]
    );
}

#[test]
fn permission_profile_workspace_roots_expand_all_runtime_workspace_roots() {
    let tmp = TempDir::new().expect("tempdir");
    let first =
        AbsolutePathBuf::from_absolute_path(tmp.path().join("first")).expect("absolute first root");
    let second = AbsolutePathBuf::from_absolute_path(tmp.path().join("second"))
        .expect("absolute second root");
    let permission_profile = PermissionProfile::Managed {
        file_system: ManagedFileSystemPermissions::Restricted {
            entries: vec![
                FileSystemSandboxEntry {
                    path: FileSystemPath::Special {
                        value: FileSystemSpecialPath::project_roots(/*subpath*/ None),
                    },
                    access: FileSystemAccessMode::Write,
                    missing_path_behavior: None,
                },
                FileSystemSandboxEntry {
                    path: FileSystemPath::Special {
                        value: FileSystemSpecialPath::project_roots(Some(".git".into())),
                    },
                    access: FileSystemAccessMode::Deny,
                    missing_path_behavior: None,
                },
                FileSystemSandboxEntry {
                    path: FileSystemPath::GlobPattern {
                        pattern: project_roots_glob_pattern(Path::new("**/*.env")),
                    },
                    access: FileSystemAccessMode::Deny,
                    missing_path_behavior: None,
                },
            ],
            glob_scan_max_depth: None,
        },
        network: NetworkSandboxPolicy::Restricted,
    };

    let permissions =
        ResolvedWindowsSandboxPermissions::try_from_permission_profile_for_workspace_roots(
            &permission_profile,
            &[first.clone(), second.clone()],
        )
        .expect("managed permission profile");

    assert_eq!(
        permissions.file_system,
        FileSystemSandboxPolicy::restricted(vec![
            FileSystemSandboxEntry {
                path: FileSystemPath::Path {
                    path: first.clone().into(),
                },
                access: FileSystemAccessMode::Write,
                missing_path_behavior: None,
            },
            FileSystemSandboxEntry {
                path: FileSystemPath::Path {
                    path: second.clone().into(),
                },
                access: FileSystemAccessMode::Write,
                missing_path_behavior: None,
            },
            FileSystemSandboxEntry {
                path: FileSystemPath::Path {
                    path: first.join(".git").into(),
                },
                access: FileSystemAccessMode::Deny,
                missing_path_behavior: None,
            },
            FileSystemSandboxEntry {
                path: FileSystemPath::Path {
                    path: second.join(".git").into(),
                },
                access: FileSystemAccessMode::Deny,
                missing_path_behavior: None,
            },
            FileSystemSandboxEntry {
                path: FileSystemPath::GlobPattern {
                    pattern: AbsolutePathBuf::resolve_path_against_base(
                        "**/*.env",
                        first.as_path(),
                    )
                    .to_string_lossy()
                    .into_owned(),
                },
                access: FileSystemAccessMode::Deny,
                missing_path_behavior: None,
            },
            FileSystemSandboxEntry {
                path: FileSystemPath::GlobPattern {
                    pattern: AbsolutePathBuf::resolve_path_against_base(
                        "**/*.env",
                        second.as_path(),
                    )
                    .to_string_lossy()
                    .into_owned(),
                },
                access: FileSystemAccessMode::Deny,
                missing_path_behavior: None,
            },
        ])
    );
}

#[test]
fn token_mode_for_profile_without_writable_roots_uses_readonly_capability() {
    let tmp = TempDir::new().expect("tempdir");
    let cwd = tmp.path().join("workspace");
    std::fs::create_dir_all(&cwd).expect("create cwd");
    let workspace_roots = workspace_roots_for(cwd.as_path());

    let token_mode = token_mode_for_permission_profile(
        &PermissionProfile::read_only(),
        workspace_roots.as_slice(),
        &cwd,
        &HashMap::new(),
    )
    .expect("token mode");

    assert_eq!(WindowsSandboxTokenMode::ReadOnlyCapability, token_mode);
}

#[test]
fn token_mode_for_profile_with_writable_roots_uses_write_capabilities() {
    let tmp = TempDir::new().expect("tempdir");
    let cwd = tmp.path().join("workspace");
    std::fs::create_dir_all(&cwd).expect("create cwd");
    let workspace_roots = workspace_roots_for(cwd.as_path());

    let token_mode = token_mode_for_permission_profile(
        &PermissionProfile::workspace_write(),
        workspace_roots.as_slice(),
        &cwd,
        &HashMap::new(),
    )
    .expect("token mode");

    assert_eq!(WindowsSandboxTokenMode::WritableRootsCapability, token_mode);
}

#[test]
fn permission_profile_rejects_disabled_profiles() {
    let err = ResolvedWindowsSandboxPermissions::try_from_permission_profile(
        &PermissionProfile::Disabled,
    )
    .expect_err("disabled profile should not resolve for sandbox enforcement");

    assert!(
        err.to_string()
            .contains("only managed permission profiles can be enforced")
    );
}

#[test]
fn permission_profile_rejects_unrestricted_managed_filesystem() {
    let permission_profile = PermissionProfile::Managed {
        file_system: ManagedFileSystemPermissions::Unrestricted,
        network: NetworkSandboxPolicy::Restricted,
    };

    let err = ResolvedWindowsSandboxPermissions::try_from_permission_profile(&permission_profile)
        .expect_err("unrestricted profile should not resolve for sandbox enforcement");

    assert!(
        err.to_string()
            .contains("only restricted managed filesystem permissions can be enforced")
    );
}

#[test]
fn token_mode_rejects_full_disk_write_entries() {
    let tmp = TempDir::new().expect("tempdir");
    let cwd = tmp.path().join("workspace");
    std::fs::create_dir_all(&cwd).expect("create cwd");
    let permission_profile = PermissionProfile::Managed {
        file_system: ManagedFileSystemPermissions::Restricted {
            entries: vec![FileSystemSandboxEntry {
                path: FileSystemPath::Special {
                    value: FileSystemSpecialPath::Root,
                },
                access: FileSystemAccessMode::Write,
                missing_path_behavior: None,
            }],
            glob_scan_max_depth: None,
        },
        network: NetworkSandboxPolicy::Restricted,
    };
    let workspace_roots = workspace_roots_for(cwd.as_path());

    let err = token_mode_for_permission_profile(
        &permission_profile,
        workspace_roots.as_slice(),
        &cwd,
        &HashMap::new(),
    )
    .expect_err("full disk writes should not resolve to a token mode");

    assert!(
        err.to_string()
            .contains("full-disk filesystem writes, which cannot be enforced")
    );
}
