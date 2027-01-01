use std::path::PathBuf;

use serde::Deserialize;
use serde::Serialize;

#[derive(Debug, PartialEq, Eq, Clone, Copy, Serialize, Deserialize)]
pub enum ShellType {
    Zsh,
    Bash,
    PowerShell,
    Sh,
    Cmd,
}

impl ShellType {
    pub fn name(self) -> &'static str {
        match self {
            Self::Zsh => "zsh",
            Self::Bash => "bash",
            Self::PowerShell => "powershell",
            Self::Sh => "sh",
            Self::Cmd => "cmd",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedShell {
    pub shell_type: ShellType,
    pub shell_path: PathBuf,
}

impl DetectedShell {
    pub fn name(&self) -> &'static str {
        self.shell_type.name()
    }
}

pub fn detect_shell_type(shell_path: impl AsRef<std::path::Path>) -> Option<ShellType> {
    let shell_path = shell_path.as_ref();
    if let Some(raw) = shell_path.as_os_str().to_str() {
        match raw.to_ascii_lowercase().as_str() {
            "zsh" => return Some(ShellType::Zsh),
            "sh" => return Some(ShellType::Sh),
            "cmd" => return Some(ShellType::Cmd),
            "bash" | "git-bash" => return Some(ShellType::Bash),
            "pwsh" | "powershell" => return Some(ShellType::PowerShell),
            _ => {}
        }
    }
    let shell_name = shell_path.file_stem()?;
    let shell_name_path = std::path::Path::new(shell_name);
    if shell_name_path != shell_path {
        return detect_shell_type(shell_name_path);
    }
    None
}

#[cfg(unix)]
fn get_user_shell_path() -> Option<PathBuf> {
    let uid = unsafe { libc::getuid() };
    use std::ffi::CStr;
    use std::mem::MaybeUninit;
    use std::ptr;

    let mut passwd = MaybeUninit::<libc::passwd>::uninit();

    // We cannot use getpwuid here: it returns pointers into libc-managed
    // storage, which is not safe to read concurrently on all targets (the musl
    // static build used by the CLI can segfault when parallel callers race on
    // that buffer). getpwuid_r keeps the passwd data in caller-owned memory.
    let suggested_buffer_len = unsafe { libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX) };
    let buffer_len = usize::try_from(suggested_buffer_len)
        .ok()
        .filter(|len| *len > 0)
        .unwrap_or(1024);
    let mut buffer = vec![0; buffer_len];

    loop {
        let mut result = ptr::null_mut();
        let status = unsafe {
            libc::getpwuid_r(
                uid,
                passwd.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut result,
            )
        };

        if status == 0 {
            if result.is_null() {
                return None;
            }

            let passwd = unsafe { passwd.assume_init_ref() };
            if passwd.pw_shell.is_null() {
                return None;
            }

            let shell_path = unsafe { CStr::from_ptr(passwd.pw_shell) }
                .to_string_lossy()
                .into_owned();
            return Some(PathBuf::from(shell_path));
        }

        if status != libc::ERANGE {
            return None;
        }

        // Retry with a larger buffer until libc can materialize the passwd entry.
        let new_len = buffer.len().checked_mul(2)?;
        if new_len > 1024 * 1024 {
            return None;
        }
        buffer.resize(new_len, 0);
    }
}

#[cfg(not(unix))]
fn get_user_shell_path() -> Option<PathBuf> {
    None
}

fn file_exists(path: &std::path::Path) -> Option<PathBuf> {
    if std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        Some(PathBuf::from(path))
    } else {
        None
    }
}

// Store PowerShell can be inaccessible to the elevated sandbox account;
// WindowsApps also contains valid Codex frameworks.
fn is_inaccessible_windows_apps_powershell_path(path: &std::path::Path) -> bool {
    path.as_os_str()
        .to_string_lossy()
        .split(['\\', '/'])
        .skip_while(|component| !component.eq_ignore_ascii_case("WindowsApps"))
        .nth(1)
        .is_some_and(|component| {
            component.eq_ignore_ascii_case("pwsh.exe")
                || component.eq_ignore_ascii_case("powershell.exe")
                || component
                    .to_ascii_lowercase()
                    .starts_with("microsoft.powershell")
        })
}

fn targets_inaccessible_windows_apps_powershell(path: &std::path::Path) -> bool {
    is_inaccessible_windows_apps_powershell_path(path)
        || std::fs::canonicalize(path)
            .ok()
            .is_some_and(|resolved| is_inaccessible_windows_apps_powershell_path(&resolved))
}

fn is_elevated_sandbox_compatible_powershell_path(path: &std::path::Path) -> bool {
    if !path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
    {
        return false;
    }

    !targets_inaccessible_windows_apps_powershell(path)
}

fn get_elevated_sandbox_compatible_powershell_path(
    binary_name: &str,
    fallback_paths: &[&str],
) -> Option<PathBuf> {
    if let Ok(mut paths) = which::which_all(binary_name)
        && let Some(path) = paths.find(|path| is_elevated_sandbox_compatible_powershell_path(path))
    {
        return Some(path);
    }

    for path in fallback_paths {
        let path = std::path::Path::new(path);
        if is_elevated_sandbox_compatible_powershell_path(path)
            && let Some(path) = file_exists(path)
        {
            return Some(path);
        }
    }

    None
}

fn get_shell_path(
    shell_type: ShellType,
    binary_name: &str,
    fallback_paths: &[&str],
) -> Option<PathBuf> {
    let default_shell_path = get_user_shell_path();
    if let Some(default_shell_path) = default_shell_path
        && detect_shell_type(&default_shell_path) == Some(shell_type)
        && file_exists(&default_shell_path).is_some()
    {
        return Some(default_shell_path);
    }

    if let Ok(path) = which::which(binary_name) {
        return Some(path);
    }

    for path in fallback_paths {
        if let Some(path) = file_exists(std::path::Path::new(path)) {
            return Some(path);
        }
    }

    None
}

const ZSH_FALLBACK_PATHS: &[&str] = &["/bin/zsh"];

fn get_zsh_shell() -> Option<DetectedShell> {
    let shell_path = get_shell_path(ShellType::Zsh, "zsh", ZSH_FALLBACK_PATHS);

    shell_path.map(|shell_path| DetectedShell {
        shell_type: ShellType::Zsh,
        shell_path,
    })
}

#[cfg(not(windows))]
const BASH_FALLBACK_PATHS: &[&str] = &["/bin/bash", "/usr/bin/bash"];

#[cfg(windows)]
const GIT_BASH_FALLBACK_PATHS: &[&str] = &[
    r#"C:\Program Files\Git\bin\bash.exe"#,
    r#"C:\Program Files (x86)\Git\bin\bash.exe"#,
];

fn get_bash_shell() -> Option<DetectedShell> {
    #[cfg(windows)]
    let shell_path = GIT_BASH_FALLBACK_PATHS
        .iter()
        .find_map(|path| file_exists(std::path::Path::new(path)))
        .or_else(|| {
            let git_path = which::which("git").ok()?;
            let git_root = git_path.parent()?.parent()?;
            file_exists(&git_root.join("bin").join("bash.exe"))
        });
    #[cfg(not(windows))]
    let shell_path = get_shell_path(ShellType::Bash, "bash", BASH_FALLBACK_PATHS);

    shell_path.map(|shell_path| DetectedShell {
        shell_type: ShellType::Bash,
        shell_path,
    })
}

const SH_FALLBACK_PATHS: &[&str] = &["/bin/sh"];

fn get_sh_shell() -> Option<DetectedShell> {
    let shell_path = get_shell_path(ShellType::Sh, "sh", SH_FALLBACK_PATHS);

    shell_path.map(|shell_path| DetectedShell {
        shell_type: ShellType::Sh,
        shell_path,
    })
}

// Note the `pwsh` and `powershell` fallback paths are where the respective
// shells are commonly installed on GitHub Actions Windows runners, but may not
// be present on all Windows machines:
// https://docs.github.com/en/actions/tutorials/build-and-test-code/powershell

#[cfg(windows)]
const PWSH_FALLBACK_PATHS: &[&str] = &[r#"C:\Program Files\PowerShell\7\pwsh.exe"#];
#[cfg(not(windows))]
const PWSH_FALLBACK_PATHS: &[&str] = &["/usr/local/bin/pwsh"];

#[cfg(windows)]
const POWERSHELL_FALLBACK_PATHS: &[&str] =
    &[r#"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"#];
#[cfg(not(windows))]
const POWERSHELL_FALLBACK_PATHS: &[&str] = &[];

fn get_powershell_shell() -> Option<DetectedShell> {
    let shell_path =
        get_shell_path(ShellType::PowerShell, "pwsh", PWSH_FALLBACK_PATHS).or_else(|| {
            get_shell_path(
                ShellType::PowerShell,
                "powershell",
                POWERSHELL_FALLBACK_PATHS,
            )
        });

    shell_path.map(|shell_path| DetectedShell {
        shell_type: ShellType::PowerShell,
        shell_path,
    })
}

/// Returns a replacement only when shell_path targets Store PowerShell and
/// an elevated sandbox-compatible PowerShell executable can be discovered.
///
/// The caller owns the elevated-sandbox policy decision. Normal shell discovery
/// intentionally keeps the user's ordered PATH selection unchanged.
pub fn fallback_powershell_shell_for_elevated_windows_sandbox(
    shell_path: &std::path::Path,
) -> Option<DetectedShell> {
    if !cfg!(windows) || !targets_inaccessible_windows_apps_powershell(shell_path) {
        return None;
    }

    let shell_path = get_elevated_sandbox_compatible_powershell_path("pwsh", PWSH_FALLBACK_PATHS)
        .or_else(|| {
        get_elevated_sandbox_compatible_powershell_path("powershell", POWERSHELL_FALLBACK_PATHS)
    })?;

    Some(DetectedShell {
        shell_type: ShellType::PowerShell,
        shell_path,
    })
}

/// Existing Windows executables in default-shell preference order. Probe every
/// installation of a family before switching command languages.
#[cfg(windows)]
pub fn windows_shell_candidates() -> Vec<DetectedShell> {
    let mut shells = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut add = |shell_type, shell_path: PathBuf| {
        if shell_path.is_absolute()
            && shell_path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            && seen.insert(shell_path.to_string_lossy().to_ascii_lowercase())
            && shell_path.is_file()
        {
            shells.push(DetectedShell {
                shell_type,
                shell_path,
            });
        }
    };
    for path in GIT_BASH_FALLBACK_PATHS {
        add(ShellType::Bash, path.into());
    }
    if let Ok(git_paths) = which::which_all("git.exe") {
        for git in git_paths {
            if let Some(root) = git.parent().and_then(std::path::Path::parent) {
                add(ShellType::Bash, root.join("bin/bash.exe"));
            }
        }
    }
    for (name, paths) in [
        ("pwsh.exe", PWSH_FALLBACK_PATHS),
        ("powershell.exe", POWERSHELL_FALLBACK_PATHS),
    ] {
        if let Ok(found) = which::which_all(name) {
            for path in found {
                add(ShellType::PowerShell, path);
            }
        }
        for path in paths {
            add(ShellType::PowerShell, path.into());
        }
    }
    let system =
        PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
            .join("System32");
    add(
        ShellType::PowerShell,
        system.join("WindowsPowerShell/v1.0/powershell.exe"),
    );
    add(ShellType::Cmd, system.join("cmd.exe"));
    shells
}

fn get_cmd_shell() -> Option<DetectedShell> {
    let shell_path = get_shell_path(ShellType::Cmd, "cmd", &[]);

    shell_path.map(|shell_path| DetectedShell {
        shell_type: ShellType::Cmd,
        shell_path,
    })
}

pub fn ultimate_fallback_shell() -> DetectedShell {
    if cfg!(windows) {
        DetectedShell {
            shell_type: ShellType::Cmd,
            shell_path: PathBuf::from("cmd.exe"),
        }
    } else {
        DetectedShell {
            shell_type: ShellType::Sh,
            shell_path: PathBuf::from("/bin/sh"),
        }
    }
}

/// Uses the model-provided path only to select a shell type, then discovers its executable.
pub fn get_shell_by_model_provided_path(shell_path: &PathBuf) -> DetectedShell {
    detect_shell_type(shell_path)
        .and_then(get_shell)
        .unwrap_or_else(ultimate_fallback_shell)
}

pub fn get_shell(shell_type: ShellType) -> Option<DetectedShell> {
    match shell_type {
        ShellType::Zsh => get_zsh_shell(),
        ShellType::Bash => get_bash_shell(),
        ShellType::PowerShell => get_powershell_shell(),
        ShellType::Sh => get_sh_shell(),
        ShellType::Cmd => get_cmd_shell(),
    }
}

pub fn default_user_shell() -> DetectedShell {
    default_user_shell_from_path(get_user_shell_path())
}

fn default_user_shell_candidate(user_shell_path: Option<PathBuf>) -> Option<DetectedShell> {
    #[cfg(windows)]
    {
        let _ = user_shell_path;
        windows_shell_candidates().into_iter().next()
    }
    #[cfg(not(windows))]
    {
        let user_default_shell = user_shell_path
            .and_then(|shell| detect_shell_type(&shell))
            .and_then(get_shell);

        if cfg!(target_os = "macos") {
            user_default_shell
                .or_else(|| get_shell(ShellType::Zsh))
                .or_else(|| get_shell(ShellType::Bash))
        } else {
            user_default_shell
                .or_else(|| get_shell(ShellType::Bash))
                .or_else(|| get_shell(ShellType::Zsh))
        }
    }
}

/// Returns the preferred local shell when a supported shell is installed.
pub fn try_default_user_shell() -> Option<DetectedShell> {
    default_user_shell_candidate(get_user_shell_path())
}

pub fn default_user_shell_from_path(user_shell_path: Option<PathBuf>) -> DetectedShell {
    default_user_shell_candidate(user_shell_path).unwrap_or_else(ultimate_fallback_shell)
}

/// Returns the startup error shown when Windows has no supported shell.
pub fn default_user_shell_unavailable_message() -> &'static str {
    "Codex on Windows requires Git Bash, PowerShell (pwsh or powershell), or cmd.exe. Install one of:\n  - Git for Windows: https://git-scm.com/downloads/win\n  - PowerShell: https://aka.ms/powershell"
}

/// Rejects startup when no supported Windows shell is installed.
pub fn ensure_default_user_shell() -> Result<(), &'static str> {
    if cfg!(windows) && try_default_user_shell().is_none() {
        Err(default_user_shell_unavailable_message())
    } else {
        Ok(())
    }
}

#[cfg(test)]
#[path = "../test/shell_detect_tests.rs"]
mod tests;
