use super::*;
use crate::config::PermissionProfileSnapshot;
use crate::environment_selection::EnvironmentConfigOrigin;
use crate::exec::DEFAULT_EXEC_COMMAND_TIMEOUT_MS;
use crate::tools::sandboxing::ToolRuntime;
use codex_exec_server::Environment;
use codex_exec_server::LOCAL_ENVIRONMENT_ID;
use codex_protocol::config_types::WindowsSandboxLevel;
use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::EnvironmentConfig;
use codex_protocol::protocol::EnvironmentConfigState;
use codex_protocol::protocol::TurnEnvironmentSelection;
use codex_tools::ZshForkConfig;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use pretty_assertions::assert_eq;
use std::sync::Arc;
use std::time::Duration;
use tempfile::tempdir;

fn test_turn_environment(cwd: PathUri) -> TurnEnvironment {
    TurnEnvironment::new(
        TurnEnvironmentSelection {
            environment_id: LOCAL_ENVIRONMENT_ID.to_string(),
            cwd,
            workspace_roots: Vec::new(),
            config: EnvironmentConfigState::Ready(EnvironmentConfig {
                allow_login_shell: true,
                workspace_roots: Vec::new(),
                windows_sandbox_level: WindowsSandboxLevel::Disabled,
                windows_sandbox_private_desktop: true,
                use_legacy_landlock: false,
                permission_profile: PermissionProfileSnapshot::legacy(
                    PermissionProfile::read_only(),
                ),
                shell_environment_policy: Default::default(),
                exec_policy: None,
                mcp_policy: None,
                network_policy: None,
                selected_capability_roots: Vec::new(),
            }),
        },
        EnvironmentConfigOrigin::Thread,
        Arc::new(Environment::default_for_tests()),
        /*shell*/ None,
    )
}

#[test]
fn unified_exec_options_combines_default_timeout_with_network_denial_cancellation() {
    let cancellation = CancellationToken::new();
    let options = unified_exec_options(Some(cancellation.clone()));

    assert_eq!(options.capture_policy, ExecCapturePolicy::ShellTool);
    match options.expiration {
        ExecExpiration::TimeoutOrCancellation {
            timeout,
            cancellation: actual,
        } => {
            assert_eq!(
                timeout,
                Duration::from_millis(DEFAULT_EXEC_COMMAND_TIMEOUT_MS)
            );
            cancellation.cancel();
            assert!(actual.is_cancelled());
        }
        other => panic!("expected timeout-or-cancellation expiration, got {other:?}"),
    }
}

#[tokio::test]
async fn approval_key_includes_environment_id() {
    let manager = UnifiedExecProcessManager::default();
    let runtime = UnifiedExecRuntime::new(&manager, UnifiedExecShellMode::Direct);
    let mut request = test_request(
        SandboxPermissions::UseDefault,
        ExecApprovalRequirement::Skip {
            bypass_sandbox: false,
            proposed_execpolicy_amendment: None,
        },
    );
    request.turn_environment.selection.environment_id = "remote".to_string();
    let original_key = runtime
        .approval_action(&request, "call-1")
        .expect("build approval action")
        .cache_keys();
    request.turn_environment.selection.environment_id = "other".to_string();
    let other_key = runtime
        .approval_action(&request, "call-1")
        .expect("build approval action")
        .cache_keys();

    assert_ne!(original_key, other_key);
}

#[tokio::test]
async fn unified_exec_uses_the_trusted_sandbox_cwd() {
    let cwd_dir = tempdir().expect("create process temp dir");
    let sandbox_dir = tempdir().expect("create sandbox temp dir");
    let cwd = AbsolutePathBuf::try_from(cwd_dir.path().to_path_buf()).expect("absolute temp dir");
    let sandbox_cwd = AbsolutePathBuf::try_from(sandbox_dir.path().to_path_buf())
        .expect("absolute sandbox temp dir");
    let manager = UnifiedExecProcessManager::default();
    let runtime = UnifiedExecRuntime::new(&manager, UnifiedExecShellMode::Direct);
    let request = UnifiedExecRequest {
        command: vec!["pwd".to_string()],
        shell_type: ShellType::Sh,
        hook_command: "pwd".to_string(),
        process_id: 1000,
        cwd: cwd.into(),
        sandbox_cwd: sandbox_cwd.clone().into(),
        turn_environment: test_turn_environment(sandbox_cwd.clone().into()),
        env: HashMap::new(),
        exec_server_env_config: None,
        shell_snapshot: None,
        explicit_env_overrides: HashMap::new(),
        network: None,
        tty: false,
        sandbox_permissions: SandboxPermissions::UseDefault,
        additional_permissions: None,
        #[cfg(unix)]
        additional_permissions_preapproved: false,
        justification: None,
        exec_approval_requirement: ExecApprovalRequirement::Skip {
            bypass_sandbox: false,
            proposed_execpolicy_amendment: None,
        },
    };

    assert_eq!(
        runtime.sandbox_cwd(&request),
        Some(&PathUri::from_abs_path(&sandbox_cwd))
    );
}

#[tokio::test]
async fn zsh_fork_first_attempt_preserves_parent_sandbox_override() {
    let manager = UnifiedExecProcessManager::default();
    let request = test_request(
        SandboxPermissions::RequireEscalated,
        ExecApprovalRequirement::NeedsApproval {
            reason: None,
            proposed_execpolicy_amendment: None,
            force_user_approval: false,
        },
    );
    let direct_runtime = UnifiedExecRuntime::new(&manager, UnifiedExecShellMode::Direct);
    let zsh_fork_runtime = UnifiedExecRuntime::new(&manager, zsh_fork_mode());

    assert_eq!(
        direct_runtime.sandbox_permissions(&request),
        SandboxPermissions::RequireEscalated,
        "direct unified exec should preserve a parent require_escalated request"
    );
    assert_eq!(
        zsh_fork_runtime.sandbox_permissions(&request),
        SandboxPermissions::RequireEscalated,
        "zsh-fork unified exec should preserve the same parent require_escalated request"
    );
}

#[tokio::test]
async fn zsh_fork_first_attempt_preserves_additional_permissions_request() {
    let manager = UnifiedExecProcessManager::default();
    let request = test_request(
        SandboxPermissions::WithAdditionalPermissions,
        ExecApprovalRequirement::NeedsApproval {
            reason: None,
            proposed_execpolicy_amendment: None,
            force_user_approval: false,
        },
    );
    let zsh_fork_runtime = UnifiedExecRuntime::new(&manager, zsh_fork_mode());

    assert_eq!(
        zsh_fork_runtime.sandbox_permissions(&request),
        SandboxPermissions::WithAdditionalPermissions,
        "zsh-fork unified exec should keep bounded additional-permissions requests sandboxed"
    );
}

#[tokio::test]
async fn zsh_fork_execpolicy_allow_preserves_parent_sandbox_override() {
    let manager = UnifiedExecProcessManager::default();
    let request = test_request(
        SandboxPermissions::UseDefault,
        ExecApprovalRequirement::Skip {
            bypass_sandbox: true,
            proposed_execpolicy_amendment: None,
        },
    );
    let runtime = UnifiedExecRuntime::new(&manager, zsh_fork_mode());

    assert_eq!(
        runtime.exec_approval_requirement(&request),
        Some(ExecApprovalRequirement::Skip {
            bypass_sandbox: true,
            proposed_execpolicy_amendment: None,
        }),
        "zsh-fork unified exec should preserve exec-policy allow decisions that bypass the sandbox"
    );
}

fn test_request(
    sandbox_permissions: SandboxPermissions,
    exec_approval_requirement: ExecApprovalRequirement,
) -> UnifiedExecRequest {
    let cwd = AbsolutePathBuf::try_from(std::env::current_dir().unwrap())
        .expect("current dir is absolute");
    UnifiedExecRequest {
        command: vec!["zsh".to_string(), "-c".to_string(), "echo hi".to_string()],
        shell_type: ShellType::Zsh,
        hook_command: "echo hi".to_string(),
        process_id: 1000,
        cwd: cwd.clone().into(),
        sandbox_cwd: cwd.clone().into(),
        turn_environment: test_turn_environment(cwd.into()),
        env: HashMap::new(),
        exec_server_env_config: None,
        shell_snapshot: None,
        explicit_env_overrides: HashMap::new(),
        network: None,
        tty: false,
        sandbox_permissions,
        additional_permissions: None,
        #[cfg(unix)]
        additional_permissions_preapproved: false,
        justification: None,
        exec_approval_requirement,
    }
}

fn zsh_fork_mode() -> UnifiedExecShellMode {
    let cwd = std::env::current_dir().expect("read current dir");
    UnifiedExecShellMode::ZshFork(ZshForkConfig {
        shell_zsh_path: AbsolutePathBuf::try_from(cwd.join("zsh")).expect("absolute zsh path"),
        main_execve_wrapper_exe: AbsolutePathBuf::try_from(cwd.join("execve-wrapper"))
            .expect("absolute wrapper path"),
    })
}
