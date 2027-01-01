use super::*;
use pretty_assertions::assert_eq;

#[test]
fn elevated_sandbox_filter_rejects_store_and_script_powershell_paths() {
    for path in [
        r"C:\Program Files\WindowsApps\Microsoft.PowerShell_7.6.4.0_x64__8wekyb3d8bbwe\pwsh.exe",
        r"C:\Program Files\WindowsApps\Microsoft.PowerShellPreview_8wekyb3d8bbwe\pwsh.exe",
        r"C:\Users\user\AppData\Local\Microsoft\WindowsApps\pwsh.exe",
        r"C:\Users\user\AppData\Local\Microsoft\WindowsApps\powershell.exe",
        r"C:\Users\user\AppData\Local\Microsoft\WindowsApps\Microsoft.PowerShell_8wekyb3d8bbwe\pwsh.exe",
        r"C:\PROGRAM FILES\WINDOWSAPPS\MICROSOFT.POWERSHELL\PWSH.EXE",
        r"C:\portable\pwsh.cmd",
    ] {
        assert!(!is_elevated_sandbox_compatible_powershell_path(
            std::path::Path::new(path)
        ));
    }

    for path in [
        r"C:\Program Files\PowerShell\7\pwsh.exe",
        r"C:\Program Files\WindowsApps\OpenAI.CodexPrimaryRuntime.v26-813-10124-0_26.813.10124.0_x64__3k8sg7r9htsxt\dependencies\native\powershell\pwsh.exe",
        r"C:\Program Files\WindowsApps\OpenAI.CodexPrimaryRuntime.v26-813-10124-0_26.813.10124.0_arm64__3k8sg7r9htsxt\dependencies\native\powershell\pwsh.exe",
        r"C:\PROGRAM FILES\WINDOWSAPPS\OPENAI.CODEXPRIMARYRUNTIME.V26-813-10124-0\DEPENDENCIES\NATIVE\POWERSHELL\PWSH.EXE",
        r"\\?\C:\Program Files\WindowsApps\OpenAI.CodexPrimaryRuntime.v26-813-10124-0\dependencies\native\powershell\pwsh.exe",
        r"C:\Users\user\.cache\codex-runtimes\codex-primary-runtime\dependencies\native\powershell\pwsh.exe",
        r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
        r"C:\portable\NotWindowsApps\pwsh.EXE",
    ] {
        assert!(is_elevated_sandbox_compatible_powershell_path(
            std::path::Path::new(path)
        ));
    }
}

#[test]
fn elevated_sandbox_filter_preserves_ordered_fallback() {
    let portable = PathBuf::from(
        r"C:\Users\user\.cache\codex-runtimes\codex-primary-runtime\dependencies\native\powershell\pwsh.exe",
    );
    let found = [
        PathBuf::from(
            r"C:\Program Files\WindowsApps\Microsoft.PowerShell_7.6.4.0_x64__8wekyb3d8bbwe\pwsh.exe",
        ),
        PathBuf::from(r"C:\Users\user\AppData\Local\Microsoft\WindowsApps\pwsh.exe"),
        PathBuf::from(r"C:\runtime\dependencies\bin\fallback\pwsh.cmd"),
        portable.clone(),
        PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe"),
    ]
    .into_iter()
    .find(|path| is_elevated_sandbox_compatible_powershell_path(path));

    assert_eq!(found, Some(portable));
}

#[test]
fn test_detect_shell_type() {
    assert_eq!(
        detect_shell_type(PathBuf::from("zsh")),
        Some(ShellType::Zsh)
    );
    assert_eq!(
        detect_shell_type(PathBuf::from("bash")),
        Some(ShellType::Bash)
    );
    assert_eq!(
        detect_shell_type(PathBuf::from("pwsh")),
        Some(ShellType::PowerShell)
    );
    assert_eq!(
        detect_shell_type(PathBuf::from("powershell")),
        Some(ShellType::PowerShell)
    );
    assert_eq!(detect_shell_type(PathBuf::from("fish")), None);
    assert_eq!(detect_shell_type(PathBuf::from("other")), None);
    assert_eq!(
        detect_shell_type(PathBuf::from("/bin/zsh")),
        Some(ShellType::Zsh)
    );
    assert_eq!(
        detect_shell_type(PathBuf::from("/bin/bash")),
        Some(ShellType::Bash)
    );
    assert_eq!(
        detect_shell_type(PathBuf::from("/usr/bin/bash")),
        Some(ShellType::Bash)
    );
    assert_eq!(
        detect_shell_type(PathBuf::from("powershell.exe")),
        Some(ShellType::PowerShell)
    );
    assert_eq!(
        detect_shell_type(PathBuf::from(if cfg!(windows) {
            "C:\\windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"
        } else {
            "/usr/local/bin/pwsh"
        })),
        Some(ShellType::PowerShell)
    );
    assert_eq!(
        detect_shell_type(PathBuf::from("pwsh.exe")),
        Some(ShellType::PowerShell)
    );
    assert_eq!(
        detect_shell_type(PathBuf::from("/usr/local/bin/pwsh")),
        Some(ShellType::PowerShell)
    );
    assert_eq!(
        detect_shell_type(PathBuf::from("/bin/sh")),
        Some(ShellType::Sh)
    );
    assert_eq!(detect_shell_type(PathBuf::from("sh")), Some(ShellType::Sh));
    assert_eq!(
        detect_shell_type(PathBuf::from("cmd")),
        Some(ShellType::Cmd)
    );
    assert_eq!(
        detect_shell_type(PathBuf::from("cmd.exe")),
        Some(ShellType::Cmd)
    );
    assert_eq!(
        detect_shell_type(PathBuf::from("PowerShell")),
        Some(ShellType::PowerShell)
    );
    assert_eq!(
        detect_shell_type(PathBuf::from("Bash")),
        Some(ShellType::Bash)
    );
    assert_eq!(
        detect_shell_type(PathBuf::from("git-bash")),
        Some(ShellType::Bash)
    );
}

#[test]
fn default_shell_uses_only_supported_shells() {
    let shell = try_default_user_shell();
    if cfg!(windows) {
        assert!(matches!(
            shell.map(|shell| shell.shell_type),
            Some(ShellType::Bash | ShellType::PowerShell | ShellType::Cmd) | None
        ));
    } else {
        assert!(shell.is_some());
    }
}
