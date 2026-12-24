use super::*;
use pretty_assertions::assert_eq;

#[test]
fn inserts_no_profile_for_elevated_windows_sandbox() {
    let command = vec![
        "powershell.exe".to_string(),
        "-Command".to_string(),
        "Write-Output ok".to_string(),
    ];

    let rewritten = prepare_powershell_command_for_elevated_windows_sandbox(
        &command,
        Some(&ShellType::PowerShell),
        /*sandbox_requested*/ true,
        WindowsSandboxLevel::Elevated,
        /*environment_is_remote*/ false,
    );

    assert_eq!(
        rewritten,
        vec![
            "powershell.exe".to_string(),
            "-NoProfile".to_string(),
            "-Command".to_string(),
            "Write-Output ok".to_string(),
        ]
    );
}

#[test]
fn inserts_no_profile_before_encoded_command() {
    let command = vec![
        "powershell.exe".to_string(),
        "-EncodedCommand".to_string(),
        "VwByAGkAdABlAC0ATwB1AHQAcAB1AHQAIABvAGsA".to_string(),
    ];

    let rewritten = prepare_powershell_command_for_elevated_windows_sandbox(
        &command,
        Some(&ShellType::PowerShell),
        /*sandbox_requested*/ true,
        WindowsSandboxLevel::Elevated,
        /*environment_is_remote*/ false,
    );

    assert_eq!(
        rewritten,
        vec![
            "powershell.exe".to_string(),
            "-NoProfile".to_string(),
            "-EncodedCommand".to_string(),
            "VwByAGkAdABlAC0ATwB1AHQAcAB1AHQAIABvAGsA".to_string(),
        ]
    );
}

#[test]
fn preserves_existing_no_profile() {
    let command = vec![
        "pwsh.exe".to_string(),
        "-NoProfile".to_string(),
        "-Command".to_string(),
        "Write-Output ok".to_string(),
    ];

    let rewritten = prepare_powershell_command_for_elevated_windows_sandbox(
        &command,
        Some(&ShellType::PowerShell),
        /*sandbox_requested*/ true,
        WindowsSandboxLevel::Elevated,
        /*environment_is_remote*/ false,
    );

    assert_eq!(rewritten, command);
}

#[test]
fn leaves_legacy_restricted_token_backend_alone() {
    let command = vec![
        r"C:\Program Files\WindowsApps\Microsoft.PowerShell_7.6.4.0_x64__8wekyb3d8bbwe\pwsh.exe"
            .to_string(),
        "-Command".to_string(),
        "Write-Output ok".to_string(),
    ];

    let rewritten = prepare_powershell_command_for_elevated_windows_sandbox(
        &command,
        Some(&ShellType::PowerShell),
        /*sandbox_requested*/ true,
        WindowsSandboxLevel::RestrictedToken,
        /*environment_is_remote*/ false,
    );

    assert_eq!(rewritten, command);
}

#[test]
fn leaves_unsandboxed_attempts_alone() {
    let command = vec![
        r"C:\Program Files\WindowsApps\Microsoft.PowerShell_7.6.4.0_x64__8wekyb3d8bbwe\pwsh.exe"
            .to_string(),
        "-Command".to_string(),
        "Write-Output ok".to_string(),
    ];

    let rewritten = prepare_powershell_command_for_elevated_windows_sandbox(
        &command,
        Some(&ShellType::PowerShell),
        /*sandbox_requested*/ false,
        WindowsSandboxLevel::Elevated,
        /*environment_is_remote*/ false,
    );

    assert_eq!(rewritten, command);
}

#[test]
fn leaves_non_powershell_alone() {
    let command = vec![
        "/bin/bash".to_string(),
        "-lc".to_string(),
        "echo ok".to_string(),
    ];

    let rewritten = prepare_powershell_command_for_elevated_windows_sandbox(
        &command,
        Some(&ShellType::Bash),
        /*sandbox_requested*/ true,
        WindowsSandboxLevel::Elevated,
        /*environment_is_remote*/ false,
    );

    assert_eq!(rewritten, command);
}

#[test]
fn local_elevated_powershell_uses_discovered_fallback() {
    let command = vec![
        r"C:\Program Files\WindowsApps\Microsoft.PowerShell_7.6.4.0_x64__8wekyb3d8bbwe\pwsh.exe"
            .to_string(),
        "-Command".to_string(),
        "Write-Output ok".to_string(),
    ];
    let fallback_path = std::path::PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe");

    let rewritten = prepare_powershell_command_for_elevated_windows_sandbox_with_fallback(
        &command,
        Some(&ShellType::PowerShell),
        /*sandbox_requested*/ true,
        WindowsSandboxLevel::Elevated,
        /*environment_is_remote*/ false,
        |_| {
            Some(codex_shell_command::shell_detect::DetectedShell {
                shell_type: ShellType::PowerShell,
                shell_path: fallback_path.clone(),
            })
        },
    );

    assert_eq!(
        rewritten,
        vec![
            fallback_path.to_string_lossy().to_string(),
            "-NoProfile".to_string(),
            "-Command".to_string(),
            "Write-Output ok".to_string(),
        ]
    );
}

#[test]
fn remote_elevated_powershell_keeps_remote_store_path_and_no_profile() {
    let command = vec![
        r"C:\Program Files\WindowsApps\Microsoft.PowerShell_7.6.4.0_x64__8wekyb3d8bbwe\pwsh.exe"
            .to_string(),
        "-Command".to_string(),
        "Write-Output ok".to_string(),
    ];

    let mut discovery_called = false;
    let rewritten = prepare_powershell_command_for_elevated_windows_sandbox_with_fallback(
        &command,
        Some(&ShellType::PowerShell),
        /*sandbox_requested*/ true,
        WindowsSandboxLevel::Elevated,
        /*environment_is_remote*/ true,
        |_| {
            discovery_called = true;
            Some(codex_shell_command::shell_detect::DetectedShell {
                shell_type: ShellType::PowerShell,
                shell_path: std::path::PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            })
        },
    );

    assert!(!discovery_called);
    assert_eq!(
        rewritten,
        vec![
            command[0].clone(),
            "-NoProfile".to_string(),
            "-Command".to_string(),
            "Write-Output ok".to_string(),
        ]
    );
}
