use super::RunnerLogonError;
use super::RunnerStartupError;
use super::is_refreshable_sandbox_creds_error;
use crate::ipc_framed::ErrorPayload;
use crate::ipc_framed::ErrorStage;
use pretty_assertions::assert_eq;
use windows_sys::Win32::Foundation::ERROR_ACCOUNT_DISABLED;
use windows_sys::Win32::Foundation::ERROR_LOGON_FAILURE;
use windows_sys::Win32::Foundation::ERROR_NO_SUCH_LOGON_SESSION;
use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;

#[test]
fn refreshable_sandbox_creds_error_recognizes_credential_and_child_start_failures() {
    assert_eq!(
        [
            ERROR_ACCOUNT_DISABLED,
            ERROR_LOGON_FAILURE,
            ERROR_NO_SUCH_LOGON_SESSION,
            ERROR_NOT_FOUND,
        ]
        .map(|code| {
            let err = anyhow::Error::new(RunnerLogonError { code }).context("runner launch failed");
            is_refreshable_sandbox_creds_error(&err, &[])
        }),
        [true, true, true, false]
    );

    assert_eq!(
        [
            (ErrorStage::SpawnChild, ERROR_NO_SUCH_LOGON_SESSION),
            (ErrorStage::SpawnChild, ERROR_NOT_FOUND),
            (ErrorStage::ReadSpawnRequest, ERROR_NO_SUCH_LOGON_SESSION),
        ]
        .map(|(stage, windows_error_code)| {
            let err = anyhow::Error::new(RunnerStartupError::new(ErrorPayload {
                message: "runner startup failed".to_string(),
                stage,
                windows_error_code: Some(windows_error_code),
            }));
            is_refreshable_sandbox_creds_error(&err, &["cmd.exe".to_string()])
        }),
        [true, false, false]
    );

    let windows_apps_commands = [
        vec![r"C:\Users\user\AppData\Local\Microsoft\WindowsApps\pwsh.exe".to_string()],
        vec![
            r"C:\Program Files\WindowsApps\Microsoft.PowerShell_7.6.3.0_x64__8wekyb3d8bbwe\pwsh.exe"
                .to_string(),
        ],
    ];
    assert_eq!(
        windows_apps_commands.map(|command| {
            let err = anyhow::Error::new(RunnerStartupError::new(ErrorPayload {
                message: "runner startup failed".to_string(),
                stage: ErrorStage::SpawnChild,
                windows_error_code: Some(ERROR_NO_SUCH_LOGON_SESSION),
            }));
            is_refreshable_sandbox_creds_error(&err, &command)
        }),
        [false, false]
    );
}
