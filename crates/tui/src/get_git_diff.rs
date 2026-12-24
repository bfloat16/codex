//! Utility to compute the current Git diff for the working directory.
//!
//! The implementation mirrors the behaviour of the TypeScript version in
//! `codex-cli`: it returns the diff for tracked changes as well as any
//! untracked files. When the current directory is not inside a Git
//! repository, the function returns `Ok((false, String::new()))`.

use std::path::Path;
use std::time::Duration;

use crate::workspace_command::WorkspaceCommand;
use crate::workspace_command::WorkspaceCommandExecutor;
use crate::workspace_command::WorkspaceCommandOutput;
use codex_git_utils::FsmonitorOverride;
use codex_git_utils::FsmonitorProbeRunner;
use codex_git_utils::detect_fsmonitor_override;

const DIFF_COMMAND_TIMEOUT: Duration = Duration::from_secs(/*secs*/ 30);
const MAX_PANEL_UNTRACKED_FILES: usize = 50;
const DISABLE_HOOKS_CONFIG: &str = if cfg!(windows) {
    "core.hooksPath=NUL"
} else {
    "core.hooksPath=/dev/null"
};
const EXECUTABLE_FILTER_CONFIG_PATTERN: &str = r"^filter\..*\.(clean|process)$";
const UNTRACKED_DIFF_ALIAS_CONFIG: &str = r#"alias.codex-diff=!f() { git diff "$@"; status=$?; if [ "$status" -eq 1 ]; then return 0; fi; return "$status"; }; f"#;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum GitDiffColor {
    Always,
    Never,
}

// `/diff` may execute Git through a remote workspace, so git-utils owns the
// probe policy while this adapter keeps command execution in the TUI layer.
// WorkspaceCommand bounds each call; `/diff` has no aggregate command deadline.
struct WorkspaceFsmonitorProbeRunner<'a> {
    runner: &'a dyn WorkspaceCommandExecutor,
    cwd: &'a Path,
}

impl FsmonitorProbeRunner for WorkspaceFsmonitorProbeRunner<'_> {
    async fn run_probe(&mut self, args: &[&str]) -> Option<Vec<u8>> {
        let argv = [
            "git",
            "--no-optional-locks",
            "-c",
            codex_git_utils::SAFE_BARE_REPOSITORY_CONFIG,
        ]
        .into_iter()
        .chain(args.iter().copied());
        let command = WorkspaceCommand::new(argv).cwd(self.cwd.to_path_buf());
        match self.runner.run(command).await {
            Ok(output) if output.success() => Some(output.stdout.into_bytes()),
            _ => None,
        }
    }
}

/// Return value of [`get_git_diff`].
///
/// * `bool` – Whether the current working directory is inside a Git repo.
/// * `String` – The concatenated diff (may be empty).
pub(crate) async fn get_git_diff(
    runner: &dyn WorkspaceCommandExecutor,
    cwd: &Path,
    color: GitDiffColor,
) -> Result<(bool, String), String> {
    get_git_diff_with_options(runner, cwd, color, /*fast*/ false).await
}

pub(crate) async fn get_git_diff_for_panel(
    runner: &dyn WorkspaceCommandExecutor,
    cwd: &Path,
) -> Result<(bool, String), String> {
    get_git_diff_with_options(runner, cwd, GitDiffColor::Never, /*fast*/ true).await
}

async fn get_git_diff_with_options(
    runner: &dyn WorkspaceCommandExecutor,
    cwd: &Path,
    color: GitDiffColor,
    fast: bool,
) -> Result<(bool, String), String> {
    // First check if we are inside a Git repository.
    if !inside_git_repo(runner, cwd).await? {
        return Ok((false, String::new()));
    }

    // Probe once per `/diff` and reuse the result for all subsequent Git commands.
    let fsmonitor = if fast {
        FsmonitorOverride::Disabled
    } else {
        let mut probe_runner = WorkspaceFsmonitorProbeRunner { runner, cwd };
        detect_fsmonitor_override(&mut probe_runner).await
    };

    // Keep `/diff` informational: repository configuration must not select executable diff helpers.
    let diff_config_overrides = diff_filter_config_overrides(runner, cwd, fsmonitor).await?;
    let color_arg = match color {
        GitDiffColor::Always => "--color",
        GitDiffColor::Never => "--no-color",
    };
    let tracked_diff_args = [
        "diff",
        "--no-textconv",
        "--no-ext-diff",
        "--submodule=short",
        "--ignore-submodules=dirty",
        color_arg,
    ];
    let (tracked_diff_res, untracked_output_res) = tokio::join!(
        run_git_capture_diff(
            runner,
            cwd,
            fsmonitor,
            &diff_config_overrides,
            &tracked_diff_args,
        ),
        run_git_capture_stdout(
            runner,
            cwd,
            fsmonitor,
            &["ls-files", "--others", "--exclude-standard", "--full-name"]
        ),
    );
    let tracked_diff = tracked_diff_res?;
    let untracked_output = untracked_output_res?;
    let mut untracked_files = untracked_output
        .lines()
        .map(str::trim)
        .filter(|file| !file.is_empty())
        .take(if fast {
            MAX_PANEL_UNTRACKED_FILES
        } else {
            usize::MAX
        });
    let diff_config_overrides = &diff_config_overrides;
    let mut untracked_diff = String::new();
    while let Some(first) = untracked_files.next() {
        let second = untracked_files.next();
        let third = untracked_files.next();
        let fourth = untracked_files.next();
        let diffs = tokio::try_join!(
            run_untracked_diff(
                runner,
                cwd,
                fsmonitor,
                diff_config_overrides,
                color_arg,
                Some(first),
            ),
            run_untracked_diff(
                runner,
                cwd,
                fsmonitor,
                diff_config_overrides,
                color_arg,
                second,
            ),
            run_untracked_diff(
                runner,
                cwd,
                fsmonitor,
                diff_config_overrides,
                color_arg,
                third,
            ),
            run_untracked_diff(
                runner,
                cwd,
                fsmonitor,
                diff_config_overrides,
                color_arg,
                fourth,
            ),
        )?;
        for diff in [diffs.0, diffs.1, diffs.2, diffs.3].into_iter().flatten() {
            untracked_diff.push_str(&diff);
        }
    }

    Ok((true, format!("{tracked_diff}{untracked_diff}")))
}

fn null_device() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

async fn run_untracked_diff(
    runner: &dyn WorkspaceCommandExecutor,
    cwd: &Path,
    fsmonitor: FsmonitorOverride,
    config_overrides: &[(String, String)],
    color_arg: &str,
    file: Option<&str>,
) -> Result<Option<String>, String> {
    let Some(file) = file else {
        return Ok(None);
    };
    let args = [
        "-c",
        UNTRACKED_DIFF_ALIAS_CONFIG,
        "codex-diff",
        "--no-textconv",
        "--no-ext-diff",
        "--submodule=short",
        "--ignore-submodules=dirty",
        color_arg,
        "--no-index",
        "--",
        null_device(),
        file,
    ];
    run_git_capture_diff(runner, cwd, fsmonitor, config_overrides, &args)
        .await
        .map(Some)
}

/// Helper that executes `git` with the given `args` and returns `stdout` as a
/// UTF-8 string. Any non-zero exit status is considered an *error*.
async fn run_git_capture_stdout(
    runner: &dyn WorkspaceCommandExecutor,
    cwd: &Path,
    fsmonitor: FsmonitorOverride,
    args: &[&str],
) -> Result<String, String> {
    let output = run_git_command(runner, cwd, fsmonitor, &[], args).await?;
    if output.success() {
        Ok(output.stdout)
    } else {
        Err(format!(
            "git {:?} failed with status {}",
            args, output.exit_code
        ))
    }
}

/// Like [`run_git_capture_stdout`] but treats exit status 1 as success and
/// returns stdout. Git returns 1 for diffs when differences are present.
async fn run_git_capture_diff(
    runner: &dyn WorkspaceCommandExecutor,
    cwd: &Path,
    fsmonitor: FsmonitorOverride,
    config_overrides: &[(String, String)],
    args: &[&str],
) -> Result<String, String> {
    let output = run_git_command(runner, cwd, fsmonitor, config_overrides, args).await?;
    if output.success() || output.exit_code == 1 {
        Ok(output.stdout)
    } else {
        Err(format!(
            "git {:?} failed with status {}",
            args, output.exit_code
        ))
    }
}

/// Return Git configuration overrides that prevent configured filter drivers
/// from executing while generating diffs.
async fn diff_filter_config_overrides(
    runner: &dyn WorkspaceCommandExecutor,
    cwd: &Path,
    fsmonitor: FsmonitorOverride,
) -> Result<Vec<(String, String)>, String> {
    let args = [
        "config",
        "--null",
        "--name-only",
        "--get-regexp",
        EXECUTABLE_FILTER_CONFIG_PATTERN,
    ];
    let output = run_git_command(runner, cwd, fsmonitor, &[], &args).await?;
    if output.exit_code != 0 && output.exit_code != 1 {
        return Err(format!(
            "git {:?} failed with status {}",
            args, output.exit_code
        ));
    }

    let mut drivers = output
        .stdout
        .split('\0')
        .filter_map(|key| {
            key.strip_suffix(".clean")
                .or_else(|| key.strip_suffix(".process"))
        })
        .map(str::to_string)
        .collect::<Vec<_>>();
    drivers.sort();
    drivers.dedup();

    Ok(drivers
        .into_iter()
        .flat_map(|driver| {
            [
                (format!("{driver}.clean"), String::new()),
                (format!("{driver}.process"), String::new()),
                (format!("{driver}.required"), "false".to_string()),
            ]
        })
        .collect())
}

/// Determine if the current directory is inside a Git repository.
async fn inside_git_repo(
    runner: &dyn WorkspaceCommandExecutor,
    cwd: &Path,
) -> Result<bool, String> {
    // `rev-parse` does not inspect the worktree, and probing before this check
    // would also run extra Git commands outside repositories.
    let output = run_git_command(
        runner,
        cwd,
        FsmonitorOverride::Disabled,
        &[],
        &["rev-parse", "--is-inside-work-tree"],
    )
    .await?;
    Ok(output.success())
}

async fn run_git_command(
    runner: &dyn WorkspaceCommandExecutor,
    cwd: &Path,
    fsmonitor: FsmonitorOverride,
    config_overrides: &[(String, String)],
    args: &[&str],
) -> Result<WorkspaceCommandOutput, String> {
    let argv = [
        "git",
        "--no-optional-locks",
        "-c",
        codex_git_utils::SAFE_BARE_REPOSITORY_CONFIG,
        "-c",
        fsmonitor.git_config_arg(),
        "-c",
        DISABLE_HOOKS_CONFIG,
    ]
    .into_iter()
    .chain(args.iter().copied());
    let mut command = WorkspaceCommand::new(argv)
        .cwd(cwd.to_path_buf())
        .timeout(DIFF_COMMAND_TIMEOUT)
        .disable_output_cap();
    if !config_overrides.is_empty() {
        command = command.env("GIT_CONFIG_COUNT", config_overrides.len().to_string());
        for (index, (key, value)) in config_overrides.iter().enumerate() {
            command = command
                .env(format!("GIT_CONFIG_KEY_{index}"), key)
                .env(format!("GIT_CONFIG_VALUE_{index}"), value);
        }
    }
    runner.run(command).await.map_err(|err| err.to_string())
}

#[cfg(test)]
#[path = "../test/get_git_diff_tests.rs"]
mod tests;
