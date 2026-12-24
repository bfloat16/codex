use super::add_dir_warning_message;
use codex_protocol::models::ManagedFileSystemPermissions;
use codex_protocol::models::PermissionProfile;
use codex_protocol::permissions::FileSystemAccessMode;
use codex_protocol::permissions::FileSystemPath;
use codex_protocol::permissions::FileSystemSandboxEntry;
use codex_protocol::permissions::FileSystemSpecialPath;
use codex_protocol::permissions::NetworkSandboxPolicy;
use pretty_assertions::assert_eq;
use std::path::Path;
use std::path::PathBuf;

#[test]
fn returns_none_for_workspace_write() {
    let profile = PermissionProfile::workspace_write();
    let dirs = vec![PathBuf::from("/tmp/example")];
    assert_eq!(
        add_dir_warning_message(&dirs, &profile, Path::new("/tmp/project")),
        None
    );
}

#[test]
fn returns_none_for_danger_full_access() {
    let profile = PermissionProfile::Disabled;
    let dirs = vec![PathBuf::from("/tmp/example")];
    assert_eq!(
        add_dir_warning_message(&dirs, &profile, Path::new("/tmp/project")),
        None
    );
}

#[test]
fn returns_none_for_external_sandbox() {
    let profile: PermissionProfile = PermissionProfile::External {
        network: NetworkSandboxPolicy::Enabled,
    };
    let dirs = vec![PathBuf::from("/tmp/example")];
    assert_eq!(
        add_dir_warning_message(&dirs, &profile, Path::new("/tmp/project")),
        None
    );
}

#[test]
fn warns_for_read_only() {
    let profile = PermissionProfile::read_only();
    let dirs = vec![PathBuf::from("relative"), PathBuf::from("/abs")];
    let message = add_dir_warning_message(&dirs, &profile, Path::new("/tmp/project"))
        .expect("expected warning for read-only sandbox");
    assert_eq!(
        message,
        "Ignoring --add-dir (relative, /abs) because the effective permissions do not allow additional writable roots. Switch to workspace-write or danger-full-access to allow them."
    );
}

#[test]
fn warns_when_profile_can_write_elsewhere_but_not_cwd() {
    let profile: PermissionProfile = PermissionProfile::Managed {
        network: NetworkSandboxPolicy::Restricted,
        file_system: ManagedFileSystemPermissions::Restricted {
            entries: vec![
                FileSystemSandboxEntry {
                    path: FileSystemPath::Special {
                        value: FileSystemSpecialPath::Root,
                    },
                    access: FileSystemAccessMode::Read,
                    missing_path_behavior: None,
                },
                FileSystemSandboxEntry {
                    path: FileSystemPath::Path {
                        path: codex_utils_absolute_path::AbsolutePathBuf::try_from("/tmp/writable")
                            .expect("absolute path")
                            .into(),
                    },
                    access: FileSystemAccessMode::Write,
                    missing_path_behavior: None,
                },
            ],
            glob_scan_max_depth: None,
        },
    };
    let dirs = vec![PathBuf::from("/tmp/extra")];

    assert_eq!(
        add_dir_warning_message(&dirs, &profile, Path::new("/tmp/project")),
        Some("Ignoring --add-dir (/tmp/extra) because the effective permissions do not allow additional writable roots. Switch to workspace-write or danger-full-access to allow them.".to_string())
    );
}

#[test]
fn returns_none_when_no_additional_dirs() {
    let profile = PermissionProfile::read_only();
    let dirs: Vec<PathBuf> = Vec::new();
    assert_eq!(
        add_dir_warning_message(&dirs, &profile, Path::new("/tmp/project")),
        None
    );
}
