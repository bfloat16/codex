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

use super::*;

#[test]
fn remote_sandbox_context_drops_unused_cwd() {
    let policy = FileSystemSandboxPolicy::restricted(vec![FileSystemSandboxEntry {
        path: FileSystemPath::Path {
            path: absolute_test_path("remote-root").into(),
        },
        access: FileSystemAccessMode::Read,
        missing_path_behavior: None,
    }]);
    let permissions =
        PermissionProfile::from_runtime_permissions(&policy, NetworkSandboxPolicy::Restricted);
    let sandbox_context = FileSystemSandboxContext::from_permission_profile_with_cwd(
        permissions,
        path_uri("host-checkout"),
    );

    let remote_context =
        remote_sandbox_context(Some(&sandbox_context)).expect("remote sandbox context");

    assert_eq!(remote_context.cwd, None);
}

#[test]
fn remote_sandbox_context_preserves_required_cwd() {
    let policy = FileSystemSandboxPolicy::restricted(vec![FileSystemSandboxEntry {
        path: FileSystemPath::Special {
            value: FileSystemSpecialPath::project_roots(/*subpath*/ None),
        },
        access: FileSystemAccessMode::Write,
        missing_path_behavior: None,
    }]);
    let permissions =
        PermissionProfile::from_runtime_permissions(&policy, NetworkSandboxPolicy::Restricted);
    let cwd = path_uri("host-checkout");
    let sandbox_context =
        FileSystemSandboxContext::from_permission_profile_with_cwd(permissions, cwd.clone());

    let remote_context =
        remote_sandbox_context(Some(&sandbox_context)).expect("remote sandbox context");

    assert_eq!(remote_context.cwd, Some(cwd));
}

#[test]
fn transport_errors_map_to_broken_pipe() {
    let errors = [
        ExecServerError::Closed,
        ExecServerError::Disconnected("exec-server transport disconnected".to_string()),
    ];

    let mapped_errors = errors
        .into_iter()
        .map(|error| {
            let error = map_remote_error(error);
            (error.kind(), error.to_string())
        })
        .collect::<Vec<_>>();

    assert_eq!(
        mapped_errors,
        vec![
            (
                io::ErrorKind::BrokenPipe,
                "exec-server transport closed".to_string()
            ),
            (
                io::ErrorKind::BrokenPipe,
                "exec-server transport closed".to_string()
            ),
        ]
    );
}

fn absolute_test_path(name: &str) -> AbsolutePathBuf {
    let path = std::env::temp_dir().join(name);
    AbsolutePathBuf::from_absolute_path(&path).expect("absolute path")
}

fn path_uri(name: &str) -> PathUri {
    PathUri::from_abs_path(&absolute_test_path(name))
}
