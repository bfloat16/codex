use codex_protocol::protocol::NetworkAccess;
use codex_protocol::protocol::SandboxPolicy;
use codex_utils_path_uri::PathUri;
use pretty_assertions::assert_eq;

use super::*;
use crate::FileSystemSandboxContext;
use crate::protocol::FsReadFileParams;
use crate::protocol::FsWriteFileParams;

#[tokio::test]
async fn no_platform_sandbox_policies_do_not_require_configured_sandbox_helper() {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let runtime_paths = ExecServerRuntimePaths::new(
        std::env::current_exe().expect("current exe"),
        /*codex_linux_sandbox_exe*/ None,
    )
    .expect("runtime paths");
    let handler = FileSystemHandler::new(runtime_paths);
    let sandbox_cwd = PathUri::from_host_native_path(temp_dir.path()).expect("tempdir URI");
    let sandbox_context = |sandbox_policy| {
        FileSystemSandboxContext::from_legacy_sandbox_policy(sandbox_policy, sandbox_cwd.clone())
            .expect("sandbox context")
    };

    for (file_name, sandbox_policy) in [
        ("danger.txt", SandboxPolicy::DangerFullAccess),
        (
            "external.txt",
            SandboxPolicy::ExternalSandbox {
                network_access: NetworkAccess::Restricted,
            },
        ),
    ] {
        let path =
            PathUri::from_host_native_path(temp_dir.path().join(file_name)).expect("path URI");

        handler
            .write_file(FsWriteFileParams {
                path: path.clone(),
                follow_symlinks: None,
                data_base64: STANDARD.encode("ok"),
                sandbox: Some(sandbox_context(sandbox_policy.clone())),
            })
            .await
            .expect("write file");

        let canonicalized = handler
            .canonicalize(FsCanonicalizeParams {
                path: path.clone(),
                sandbox: Some(sandbox_context(sandbox_policy.clone())),
            })
            .await
            .expect("canonicalize file");
        assert_eq!(
            canonicalized.path,
            PathUri::from_host_native_path(
                std::fs::canonicalize(temp_dir.path().join(file_name)).expect("canonical path"),
            )
            .expect("canonical path URI"),
        );

        let response = handler
            .read_file(FsReadFileParams {
                path,
                follow_symlinks: None,
                sandbox: Some(sandbox_context(sandbox_policy)),
            })
            .await
            .expect("read file");

        assert_eq!(response.data_base64, STANDARD.encode("ok"));
    }
}
