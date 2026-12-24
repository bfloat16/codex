use super::EffectiveAdditionalPermissions;
use super::implicit_granted_permissions;
use super::normalize_and_validate_additional_permissions;
use super::preapproved_permission_profile;
use crate::sandboxing::SandboxPermissions;
use codex_protocol::models::AdditionalPermissionProfile;
use codex_protocol::models::FileSystemPermissions;
use codex_protocol::models::NetworkPermissions;
use codex_protocol::permissions::FileSystemAccessMode;
use codex_protocol::permissions::FileSystemPath;
use codex_protocol::permissions::FileSystemSandboxEntry;
use codex_protocol::permissions::FileSystemSandboxPolicyContext;
use codex_protocol::permissions::FileSystemSpecialPath;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::GranularApprovalConfig;
use codex_sandboxing::policy_transforms::intersect_permission_profiles_with_context;
use codex_sandboxing::policy_transforms::merge_permission_profiles;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use pretty_assertions::assert_eq;
use tempfile::tempdir;

fn network_permissions() -> AdditionalPermissionProfile {
    AdditionalPermissionProfile {
        network: Some(NetworkPermissions {
            enabled: Some(true),
        }),
        ..Default::default()
    }
}

fn file_system_permissions(path: &std::path::Path) -> AdditionalPermissionProfile {
    AdditionalPermissionProfile {
        file_system: Some(FileSystemPermissions::from_read_write_roots(
            /*read*/ None,
            Some(vec![
                AbsolutePathBuf::from_absolute_path(path).expect("absolute path"),
            ]),
        )),
        ..Default::default()
    }
}

fn local_context(cwd: &PathUri) -> FileSystemSandboxPolicyContext<'_> {
    FileSystemSandboxPolicyContext {
        cwd,
        workspace_roots: std::slice::from_ref(cwd),
        temporary_directories: None,
        user_home_dir: None,
    }
}

#[test]
fn preapproved_permissions_work_when_request_permissions_tool_is_enabled_without_exec_permission_approvals_feature()
 {
    let cwd = tempdir().expect("tempdir");
    let cwd = PathUri::from_host_native_path(cwd.path()).expect("cwd URI");

    let normalized = normalize_and_validate_additional_permissions(
        /*additional_permissions_allowed*/ false,
        AskForApproval::Granular(GranularApprovalConfig {
            sandbox_approval: true,
            rules: true,
            skill_approval: true,
            request_permissions: false,
            mcp_elicitations: true,
        }),
        SandboxPermissions::WithAdditionalPermissions,
        Some(network_permissions()),
        /*permissions_preapproved*/ true,
        &local_context(&cwd),
    )
    .expect("preapproved permissions should be allowed");

    assert_eq!(normalized, Some(network_permissions()));
}

#[test]
fn fresh_additional_permissions_still_require_exec_permission_approvals_feature() {
    let cwd = tempdir().expect("tempdir");
    let cwd = PathUri::from_host_native_path(cwd.path()).expect("cwd URI");

    let err = normalize_and_validate_additional_permissions(
        /*additional_permissions_allowed*/ false,
        AskForApproval::OnRequest,
        SandboxPermissions::WithAdditionalPermissions,
        Some(network_permissions()),
        /*permissions_preapproved*/ false,
        &local_context(&cwd),
    )
    .expect_err("fresh inline permission requests should remain disabled");

    assert_eq!(
        err,
        "additional permissions are disabled; enable `features.exec_permission_approvals` before using `with_additional_permissions`"
    );
}

#[test]
fn implicit_sticky_grants_bypass_inline_permission_validation() {
    let cwd = tempdir().expect("tempdir");
    let granted_permissions = file_system_permissions(cwd.path());
    let implicit_permissions = implicit_granted_permissions(
        SandboxPermissions::UseDefault,
        /*additional_permissions*/ None,
        &EffectiveAdditionalPermissions {
            sandbox_permissions: SandboxPermissions::WithAdditionalPermissions,
            additional_permissions: Some(granted_permissions.clone()),
            permissions_preapproved: false,
        },
    );

    assert_eq!(implicit_permissions, Some(granted_permissions));
}

#[test]
fn explicit_inline_permissions_do_not_use_implicit_sticky_grant_path() {
    let cwd = tempdir().expect("tempdir");
    let requested_permissions = file_system_permissions(cwd.path());
    let implicit_permissions = implicit_granted_permissions(
        SandboxPermissions::WithAdditionalPermissions,
        Some(&requested_permissions),
        &EffectiveAdditionalPermissions {
            sandbox_permissions: SandboxPermissions::WithAdditionalPermissions,
            additional_permissions: Some(requested_permissions.clone()),
            permissions_preapproved: false,
        },
    );

    assert_eq!(implicit_permissions, None);
}

#[test]
fn relative_deny_glob_grants_remain_preapproved_after_materialization() {
    let cwd = tempdir().expect("tempdir");
    let requested_permissions = AdditionalPermissionProfile {
        file_system: Some(FileSystemPermissions {
            entries: vec![
                FileSystemSandboxEntry {
                    path: FileSystemPath::Special {
                        value: FileSystemSpecialPath::project_roots(/*subpath*/ None),
                    },
                    access: FileSystemAccessMode::Write,
                    missing_path_behavior: None,
                },
                FileSystemSandboxEntry {
                    path: FileSystemPath::GlobPattern {
                        pattern: "**/*.env".to_string(),
                    },
                    access: FileSystemAccessMode::Deny,
                    missing_path_behavior: None,
                },
            ],
            glob_scan_max_depth: None,
        }),
        ..Default::default()
    };
    let cwd_uri = PathUri::from_host_native_path(cwd.path()).expect("cwd URI");
    let stored_grant = intersect_permission_profiles_with_context(
        requested_permissions.clone(),
        requested_permissions.clone(),
        &local_context(&cwd_uri),
    );
    let effective_permissions =
        merge_permission_profiles(Some(&requested_permissions), Some(&stored_grant))
            .expect("merged permissions");

    assert_eq!(
        preapproved_permission_profile(
            &effective_permissions,
            &stored_grant,
            &local_context(&cwd_uri),
        ),
        Some(stored_grant)
    );
}

#[test]
fn symbolic_tmpdir_preapproval_requires_executor_metadata() {
    let cwd = PathUri::parse("file:///C:/workspace").expect("Windows cwd");
    let temporary_directory = PathUri::parse("file:///C:/Temp").expect("Windows temp dir");
    let concrete = FileSystemSandboxEntry::new(
        temporary_directory.clone().into(),
        FileSystemAccessMode::Write,
    );
    let symbolic = FileSystemSandboxEntry {
        path: FileSystemPath::Special {
            value: FileSystemSpecialPath::Tmpdir,
        },
        access: FileSystemAccessMode::Write,
        missing_path_behavior: None,
    };
    let effective = AdditionalPermissionProfile {
        file_system: Some(FileSystemPermissions {
            entries: vec![concrete.clone(), symbolic],
            glob_scan_max_depth: None,
        }),
        ..Default::default()
    };
    let granted = AdditionalPermissionProfile {
        file_system: Some(FileSystemPermissions {
            entries: vec![concrete],
            glob_scan_max_depth: None,
        }),
        ..Default::default()
    };

    assert_eq!(
        preapproved_permission_profile(&effective, &granted, &local_context(&cwd)),
        None
    );

    let empty_temporary_directories = [];
    let empty_tmpdir_context = FileSystemSandboxPolicyContext {
        temporary_directories: Some(&empty_temporary_directories),
        ..local_context(&cwd)
    };
    assert_eq!(
        preapproved_permission_profile(&effective, &granted, &empty_tmpdir_context),
        None
    );

    let temporary_directories = [temporary_directory];
    let tmpdir_context = FileSystemSandboxPolicyContext {
        temporary_directories: Some(&temporary_directories),
        ..local_context(&cwd)
    };
    assert_eq!(
        preapproved_permission_profile(&effective, &granted, &tmpdir_context),
        Some(granted)
    );
}
