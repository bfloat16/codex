//! Best-effort desktop alerts. The TUI handles focus and BEL separately.

use std::env;
use std::path::Path;
use std::process::Command;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

use chrono::DateTime;
use chrono::FixedOffset;
use chrono::Local;
use chrono::TimeDelta;
use chrono::TimeZone;
use tokio::runtime::Handle;
use tokio::sync::Semaphore;

/// Only pass generic text. Desktop notifications may appear on the lock screen.
pub(crate) fn post(
    message: &'static str,
    countdown: Option<(Instant, tokio::sync::oneshot::Receiver<()>)>,
) {
    // Drop overlapping alerts before spawning tasks or retaining stale prompts.
    static SLOT: Semaphore = Semaphore::const_new(/*permits*/ 2);
    let (Ok(runtime), Ok(permit)) = (Handle::try_current(), SLOT.try_acquire()) else {
        return;
    };
    runtime.spawn(async move {
        let _permit = permit;
        let deadline = countdown.as_ref().map(|(end, _)| *end);
        let now = Instant::now();
        let Some(notice) = Notice::new(message, deadline, now, Local::now()) else {
            return;
        };
        let mut command = match env::consts::OS {
            "windows" => {
                let Some(root) = env::var_os("SystemRoot") else {
                    return;
                };
                let root = Path::new(&root);
                if !root.is_absolute() {
                    return;
                }
                notice.windows(root)
            }
            "macos" => notice.macos(),
            "linux" => notice.linux(),
            _ => return,
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut command = tokio::process::Command::from(command);
        command.kill_on_drop(true);
        let timeout = Duration::from_secs(/*secs*/ 5);
        if cfg!(windows)
            && let Some((end, cancelled)) = countdown
        {
            command.stdin(Stdio::piped());
            let Ok(mut child) = command.spawn() else {
                return;
            };
            // Keep stdin open while this exact approval is current. EOF dismisses the toast.
            let pipe = child.stdin.take();
            tokio::select! {
                _ = cancelled => (),
                _ = tokio::time::sleep_until(end.into()) => (),
                _ = child.wait() => return,
            }
            drop(pipe);
            let _ = tokio::time::timeout(timeout, child.wait()).await;
        } else {
            let _ = tokio::time::timeout(timeout, command.status()).await;
        }
    });
}

struct Notice {
    message: &'static str,
    expires: Option<DateTime<FixedOffset>>,
}

impl Notice {
    fn new(
        message: &'static str,
        deadline: Option<Instant>,
        now: Instant,
        wall_clock: DateTime<impl TimeZone>,
    ) -> Option<Self> {
        let expires = match deadline {
            Some(end) if end <= now => return None,
            Some(end) => {
                let left = TimeDelta::from_std(end.duration_since(now)).ok()?;
                Some(wall_clock.checked_add_signed(left)?.fixed_offset())
            }
            None => None,
        };
        Some(Self { message, expires })
    }

    // A fixed local deadline stays accurate without repeated notifications.
    fn body(&self) -> String {
        let message = self.message;
        match self.expires {
            Some(end) => {
                let time = end.format("%H:%M:%S");
                format!("{message} Respond by {time}.")
            }
            None => message.to_owned(),
        }
    }

    fn linux(&self) -> Command {
        let mut command = helper(
            Path::new("/usr/bin/notify-send"),
            &[
                "DBUS_SESSION_BUS_ADDRESS",
                "DISPLAY",
                "WAYLAND_DISPLAY",
                "XAUTHORITY",
                "XDG_RUNTIME_DIR",
            ],
        );
        command.args([
            "--app-name=Codex",
            "--hint=boolean:suppress-sound:true",
            "--hint=boolean:transient:true",
            "--",
            "Codex",
            &self.body(),
        ]);
        command
    }

    fn macos(&self) -> Command {
        let mut command = helper(Path::new("/usr/bin/osascript"), &[]);
        command.args([
            "-e",
            r#"on run argv
                display notification (item 1 of argv) with title "Codex"
            end run"#,
            "--",
            &self.body(),
        ]);
        command
    }

    fn windows(&self, root: &Path) -> Command {
        let exe = root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let mut command = helper(
            &exe,
            &[
                "SystemRoot",
                "WINDIR",
                "TEMP",
                "TMP",
                "USERPROFILE",
                "LOCALAPPDATA",
            ],
        );
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

            command.creation_flags(CREATE_NO_WINDOW);
        }
        command.env("CODEX_NOTICE_BODY", self.body());
        if let Some(end) = self.expires {
            command.env("CODEX_NOTICE_END_MS", end.timestamp_millis().to_string());
        }
        command.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            TOAST,
        ]);
        command
    }
}

// Keep helpers outside the workspace and avoid passing credentials or a search path.
fn helper(exe: &Path, session_vars: &[&str]) -> Command {
    let mut command = Command::new(exe);
    command.env_clear();
    if let Some(dir) = exe.parent() {
        command.current_dir(dir);
    }
    for key in ["HOME", "LANG", "LC_ALL", "LC_CTYPE"]
        .iter()
        .chain(session_vars)
    {
        if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
    command
}

// Use the inbox PowerShell app ID. Neither the script nor the XML parses message text.
const TOAST: &str = r#"
$ErrorActionPreference = 'Stop'
$null = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]
$null = [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime]
$xml = [Windows.Data.Xml.Dom.XmlDocument]::new()
$template = '<toast><visual><binding template="ToastGeneric"><text>Codex</text><text/></binding></visual><audio silent="true"/></toast>'
$xml.LoadXml($template)
$xml.GetElementsByTagName('text').Item(1).InnerText = $env:CODEX_NOTICE_BODY
$toast = [Windows.UI.Notifications.ToastNotification]::new($xml)
if ($env:CODEX_NOTICE_END_MS) {
    $end = [DateTimeOffset]::FromUnixTimeMilliseconds([long]$env:CODEX_NOTICE_END_MS)
    if ($end -le [DateTimeOffset]::Now) { exit }
    $toast.ExpirationTime = $end
    try {
        $null = [Windows.UI.Notifications.NotificationData, Windows.UI.Notifications, ContentType = WindowsRuntime]
        function Get-CountdownData {
            $left = $end - [DateTimeOffset]::Now
            $values = [System.Collections.Generic.Dictionary[string,string]]::new()
            $values.Add('remaining', ('Auto-decline in {0:mm\:ss}' -f $left))
            return [Windows.UI.Notifications.NotificationData]::new($values)
        }
        $xml.LoadXml($template.Replace('<text/>', '<text/><text>{remaining}</text>'))
        $xml.GetElementsByTagName('text').Item(1).InnerText = $env:CODEX_NOTICE_BODY
        $timed = [Windows.UI.Notifications.ToastNotification]::new($xml)
        $timed.ExpirationTime = $end
        $timed.Tag = [guid]::NewGuid().ToString('N').Substring(0,16)
        $timed.Data = Get-CountdownData
        $toast = $timed
    } catch { $timed = $null }
}
$app = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe'
$notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($app)
if ($end) {
    $stream = [Console]::OpenStandardInput()
    $closed = $stream.ReadAsync([byte[]]::new(1),0,1)
    if ($closed.IsCompleted -or $end -le [DateTimeOffset]::Now) { exit }
}
$notifier.Show($toast)
if ($end) {
    try {
        while (!$closed.Wait(1000) -and $end -gt [DateTimeOffset]::Now) {
            if ($timed -and $notifier.Update((Get-CountdownData),$timed.Tag) -ne 'Succeeded') { break }
        }
    } finally { $notifier.Hide($toast) }
}
"#;

#[cfg(test)]
#[path = "native/native_tests.rs"]
mod tests;
