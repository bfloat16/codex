use crate::exec_policy::AllowPrefixRules;
use crate::exec_policy::ExecApprovalRequest;
use crate::exec_policy::ExecPolicyManager;
use crate::file_deletion::detect_file_deletion;
use crate::safety::PatchSandboxRoute;
use crate::safety::SafetyCheck;
use crate::safety::assess_patch_safety;
use crate::sandboxing::SandboxPermissions;
use codex_apply_patch::ApplyPatchAction;
use codex_apply_patch::MaybeApplyPatchVerified;
use codex_apply_patch::maybe_parse_apply_patch_verified;
use codex_protocol::config_types::WindowsSandboxLevel;
use codex_protocol::models::PermissionProfile;
use codex_protocol::permissions::FileSystemSandboxPolicyContext;
use codex_protocol::protocol::AskForApproval;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use pretty_assertions::assert_eq;
use std::sync::Arc;

fn cmd(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn detects_unix_and_windows_direct_deletion_commands() {
    for case in [
        cmd(&["rm", "foo.txt"]),
        cmd(&["rm", "-rf", "dist"]),
        cmd(&["rmdir", "empty_dir"]),
        cmd(&["unlink", "a.tmp"]),
        cmd(&["shred", "secret.key"]),
        cmd(&["trash", "old.log"]),
        cmd(&["gio", "trash", "old.log"]),
        cmd(&["del", "foo.txt"]),
        cmd(&["Remove-Item", "-Force", "foo.txt"]),
    ] {
        assert!(
            detect_file_deletion(&case).is_some(),
            "expected deletion detection for {case:?}"
        );
    }
}

#[test]
fn detects_shell_wrapped_compound_and_piped_deletions() {
    for case in [
        cmd(&["bash", "-lc", "echo hi && rm -f target.txt"]),
        cmd(&["sh", "-c", "for f in *.tmp; do rm \"$f\"; done"]),
        cmd(&["bash", "-lc", "find . -name '*.bak' -delete"]),
        cmd(&["bash", "-lc", "find . -name '*.bak' -exec rm {} +"]),
        cmd(&["bash", "-lc", "ls *.tmp | xargs rm -f"]),
        cmd(&["bash", "-lc", "sudo env FOO=1 rm -rf build"]),
        cmd(&["cmd.exe", "/c", "echo hi && del /f foo.txt"]),
        cmd(&["cmd.exe", "/c", "rd /s /q build"]),
        cmd(&["pwsh", "-Command", "Remove-Item -Recurse -Force build"]),
        cmd(&["powershell.exe", "-Command", "ri foo.txt"]),
        cmd(&[
            "pwsh",
            "-Command",
            "[System.IO.File]::Delete('C:\\tmp\\foo.txt')",
        ]),
    ] {
        assert!(
            detect_file_deletion(&case).is_some(),
            "expected deletion detection for {case:?}"
        );
    }
}

#[test]
fn detects_git_and_inline_script_deletions_while_ignoring_dry_runs_and_reads() {
    assert!(detect_file_deletion(&cmd(&["git", "rm", "foo.rs"])).is_some());
    assert!(detect_file_deletion(&cmd(&["git", "clean", "-fd"])).is_some());
    assert!(
        detect_file_deletion(&cmd(&["python3", "-c", "import os; os.remove('foo.txt')"])).is_some()
    );
    assert!(
        detect_file_deletion(&cmd(&["node", "-e", "require('fs').rmSync('foo.txt')"])).is_some()
    );

    // Dry runs and ordinary non-deletion commands must NOT trigger.
    for safe in [
        cmd(&["git", "rm", "--dry-run", "foo.rs"]),
        cmd(&["git", "clean", "-n"]),
        cmd(&["git", "status"]),
        cmd(&["ls", "-la"]),
        cmd(&["rg", "rm -rf", "src/"]),
        cmd(&["bash", "-lc", "echo 'do not rm this'"]),
        cmd(&["find", ".", "-name", "*.rs"]),
    ] {
        assert_eq!(
            detect_file_deletion(&safe),
            None,
            "did not expect deletion detection for {safe:?}"
        );
    }
}

#[tokio::test]
async fn apply_patch_read_only_always_rejects_and_delete_always_asks_even_in_bypass_mode() {
    let temp = tempfile::tempdir().expect("tempdir");
    let cwd = AbsolutePathBuf::from_absolute_path(temp.path()).expect("abs cwd");
    let cwd_uri = PathUri::from(cwd.clone());
    let victim_path = temp.path().join("victim.txt");
    std::fs::write(&victim_path, "hello\n").expect("write victim");

    let delete_patch = "*** Begin Patch\n*** Delete File: victim.txt\n*** End Patch".to_string();
    let MaybeApplyPatchVerified::Body(delete_action) = maybe_parse_apply_patch_verified(
        &["apply_patch".to_string(), delete_patch],
        &cwd_uri,
        codex_exec_server::LOCAL_FS.as_ref(),
        /*sandbox*/ None,
    )
    .await
    else {
        panic!("expected verified delete patch");
    };

    let target_uri = PathUri::from(cwd.join("new_file.txt"));
    let add_action = ApplyPatchAction::new_add_for_test(&target_uri, "hello".to_string());

    let context = FileSystemSandboxPolicyContext {
        cwd: &cwd_uri,
        workspace_roots: std::slice::from_ref(&cwd_uri),
        user_home_dir: None,
        temporary_directories: None,
    };

    // 1. Strict read-only mode rejects BOTH add and delete even with OnRequest/UnlessTrusted.
    let ro_profile = PermissionProfile::read_only();
    let ro_fs = ro_profile.file_system_sandbox_policy();
    for policy in [
        AskForApproval::Never,
        AskForApproval::OnRequest,
        AskForApproval::UnlessTrusted,
    ] {
        assert!(
            matches!(
                assess_patch_safety(
                    &add_action,
                    policy,
                    &ro_profile,
                    &ro_fs,
                    &context,
                    PatchSandboxRoute::ExecutorManaged,
                ),
                SafetyCheck::Reject { .. }
            ),
            "read-only must reject add under {policy:?}"
        );
        assert!(
            matches!(
                assess_patch_safety(
                    &delete_action,
                    policy,
                    &ro_profile,
                    &ro_fs,
                    &context,
                    PatchSandboxRoute::ExecutorManaged,
                ),
                SafetyCheck::Reject { .. }
            ),
            "read-only must reject delete under {policy:?}"
        );
    }

    // 2. Bypass Permissions (Never + Disabled) auto-approves add, but MUST STILL ask on delete.
    let bypass_profile = PermissionProfile::Disabled;
    let bypass_fs = bypass_profile.file_system_sandbox_policy();
    assert_eq!(
        assess_patch_safety(
            &add_action,
            AskForApproval::Never,
            &bypass_profile,
            &bypass_fs,
            &context,
            PatchSandboxRoute::ExecutorManaged,
        ),
        SafetyCheck::AutoApprove
    );
    assert_eq!(
        assess_patch_safety(
            &delete_action,
            AskForApproval::Never,
            &bypass_profile,
            &bypass_fs,
            &context,
            PatchSandboxRoute::ExecutorManaged,
        ),
        SafetyCheck::AskUser
    );
}

#[tokio::test]
async fn shell_deletion_forces_user_approval_in_bypass_mode_and_forbids_in_read_only() {
    let manager = ExecPolicyManager::new(Arc::new(codex_execpolicy::Policy::empty()));
    let rm_cmd = cmd(&["rm", "victim.txt"]);

    // Bypass Permissions (Never + Disabled): deletion STILL forces human approval without prefix rule.
    let bypass_req = manager
        .create_exec_approval_requirement_for_command(ExecApprovalRequest {
            command: &rm_cmd,
            approval_policy: AskForApproval::Never,
            permission_profile: PermissionProfile::Disabled,
            environment_policy: None,
            windows_sandbox_level: WindowsSandboxLevel::Disabled,
            sandbox_permissions: SandboxPermissions::UseDefault,
            prefix_rule: None,
            allow_prefix_rules: AllowPrefixRules::Honor,
        })
        .await;
    assert!(
        matches!(
            bypass_req,
            crate::tools::sandboxing::ExecApprovalRequirement::NeedsApproval {
                proposed_execpolicy_amendment: None,
                force_user_approval: true,
                ..
            }
        ),
        "expected bypass-immune NeedsApproval for rm in Bypass mode, got {bypass_req:?}"
    );

    // Read-Only mode: deletion is strictly forbidden.
    let ro_req = manager
        .create_exec_approval_requirement_for_command(ExecApprovalRequest {
            command: &rm_cmd,
            approval_policy: AskForApproval::Never,
            permission_profile: PermissionProfile::read_only(),
            environment_policy: None,
            windows_sandbox_level: WindowsSandboxLevel::Disabled,
            sandbox_permissions: SandboxPermissions::UseDefault,
            prefix_rule: None,
            allow_prefix_rules: AllowPrefixRules::Honor,
        })
        .await;
    assert!(
        matches!(
            ro_req,
            crate::tools::sandboxing::ExecApprovalRequirement::Forbidden { .. }
        ),
        "expected Forbidden for rm in Read-Only mode, got {ro_req:?}"
    );
}

#[tokio::test]
async fn bypass_deletion_approval_mode_skips_forced_prompt_except_in_read_only() {
    use crate::file_deletion::DeletionApprovalMode;

    let manager = ExecPolicyManager::new(Arc::new(codex_execpolicy::Policy::empty()));
    let rm_cmd = cmd(&["rm", "victim.txt"]);

    // With DeletionApprovalMode::Bypass under AskForApproval::Never, deletion is skipped.
    let bypass_req = manager
        .create_exec_approval_requirement_for_command_with_deletion_mode(
            ExecApprovalRequest {
                command: &rm_cmd,
                approval_policy: AskForApproval::Never,
                permission_profile: PermissionProfile::Disabled,
                environment_policy: None,
                windows_sandbox_level: WindowsSandboxLevel::Disabled,
                sandbox_permissions: SandboxPermissions::UseDefault,
                prefix_rule: None,
                allow_prefix_rules: AllowPrefixRules::Honor,
            },
            DeletionApprovalMode::Bypass,
        )
        .await;
    assert!(
        matches!(
            bypass_req,
            crate::tools::sandboxing::ExecApprovalRequirement::Skip { .. }
        ),
        "expected Skip for rm with DeletionApprovalMode::Bypass, got {bypass_req:?}"
    );

    // Read-Only mode MUST still forbid deletions even with DeletionApprovalMode::Bypass.
    let ro_req = manager
        .create_exec_approval_requirement_for_command_with_deletion_mode(
            ExecApprovalRequest {
                command: &rm_cmd,
                approval_policy: AskForApproval::Never,
                permission_profile: PermissionProfile::read_only(),
                environment_policy: None,
                windows_sandbox_level: WindowsSandboxLevel::Disabled,
                sandbox_permissions: SandboxPermissions::UseDefault,
                prefix_rule: None,
                allow_prefix_rules: AllowPrefixRules::Honor,
            },
            DeletionApprovalMode::Bypass,
        )
        .await;
    assert!(
        matches!(
            ro_req,
            crate::tools::sandboxing::ExecApprovalRequirement::Forbidden { .. }
        ),
        "expected Forbidden for rm in Read-Only mode even with Bypass, got {ro_req:?}"
    );

    // Patch deletion with DeletionApprovalMode::Bypass auto-approves under Never + Disabled,
    // but still rejects in Read-Only mode.
    let temp = tempfile::tempdir().expect("tempdir");
    let cwd = AbsolutePathBuf::from_absolute_path(temp.path()).expect("abs cwd");
    let cwd_uri = PathUri::from(cwd);
    std::fs::write(temp.path().join("victim.txt"), "hello\n").expect("write victim");
    let delete_patch = "*** Begin Patch\n*** Delete File: victim.txt\n*** End Patch".to_string();
    let MaybeApplyPatchVerified::Body(delete_action) = maybe_parse_apply_patch_verified(
        &["apply_patch".to_string(), delete_patch],
        &cwd_uri,
        codex_exec_server::LOCAL_FS.as_ref(),
        /*sandbox*/ None,
    )
    .await
    else {
        panic!("expected verified delete patch");
    };
    let context = FileSystemSandboxPolicyContext {
        cwd: &cwd_uri,
        workspace_roots: std::slice::from_ref(&cwd_uri),
        user_home_dir: None,
        temporary_directories: None,
    };
    let bypass_profile = PermissionProfile::Disabled;
    let bypass_fs = bypass_profile.file_system_sandbox_policy();
    assert_eq!(
        crate::safety::assess_patch_safety_with_deletion_mode(
            &delete_action,
            AskForApproval::Never,
            &bypass_profile,
            &bypass_fs,
            &context,
            PatchSandboxRoute::ExecutorManaged,
            DeletionApprovalMode::Bypass,
        ),
        SafetyCheck::AutoApprove
    );
    let ro_profile = PermissionProfile::read_only();
    let ro_fs = ro_profile.file_system_sandbox_policy();
    assert!(matches!(
        crate::safety::assess_patch_safety_with_deletion_mode(
            &delete_action,
            AskForApproval::Never,
            &ro_profile,
            &ro_fs,
            &context,
            PatchSandboxRoute::ExecutorManaged,
            DeletionApprovalMode::Bypass,
        ),
        SafetyCheck::Reject { .. }
    ));
}

#[test]
fn detects_nested_wrappers_windows_paths_encoded_ps_and_substitutions() {
    use base64::Engine;
    let ps_utf16: Vec<u8> = "Remove-Item victim.txt"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let ps_encoded = base64::engine::general_purpose::STANDARD.encode(ps_utf16);

    for case in [
        cmd(&["bash", "-lc", "sh -c 'rm victim.txt'"]),
        cmd(&["env", "bash", "-c", "rm victim.txt"]),
        cmd(&["sudo", "bash", "-ce", "rm victim.txt"]),
        cmd(&["bash", "-lce", "rm victim.txt"]),
        cmd(&["cmd.exe", "/c", "pwsh -Command Remove-Item victim.txt"]),
        cmd(&["cmd.exe", "/c", "C:\\msys64\\usr\\bin\\rm.exe victim.txt"]),
        cmd(&["cmd.exe", "/c", "git", "rm", "victim.txt"]),
        cmd(&["cmd.exe", "/cdel victim.txt"]),
        cmd(&["pwsh", "-Command", "git", "rm", "victim.txt"]),
        cmd(&[
            "pwsh",
            "-Command",
            "Microsoft.PowerShell.Management\\Remove-Item victim.txt",
        ]),
        cmd(&["pwsh", "-EncodedCommand", &ps_encoded]),
        cmd(&["git", "clean", "-fd", "-e*.json"]),
        cmd(&["git", "rm", "-rf", "--", "-nfile"]),
        cmd(&["bash", "-lc", "echo `rm victim.txt`"]),
        cmd(&["bash", "-lc", "echo \"$(rm victim.txt)\""]),
        cmd(&["find", ".", "-exec", "sh", "-c", "rm {}", ";"]),
        cmd(&["python3", "-cimport os; os.remove('victim.txt')"]),
    ] {
        assert!(
            detect_file_deletion(&case).is_some(),
            "expected deletion detection for bypass vector {case:?}"
        );
    }
}
