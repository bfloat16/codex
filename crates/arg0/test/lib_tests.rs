use super::Arg0DispatchPaths;
use super::Arg0PathEntryGuard;
use super::LOCK_FILENAME;
use super::janitor_cleanup;
use super::linux_sandbox_exe_path;
#[cfg(unix)]
use super::run_main_with_arg0_guard;
#[cfg(unix)]
use anyhow::ensure;
use codex_install_context::CodexPackageLayout;
use codex_install_context::InstallContext;
use codex_install_context::InstallMethod;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;
use std::fs;
use std::fs::File;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::path::PathBuf;
use tempfile::TempDir;

struct PackagePathTestFixture {
    _temp_dir: TempDir,
    arg0_dir: PathBuf,
    existing_dir: PathBuf,
    install_context: InstallContext,
    path_dir: AbsolutePathBuf,
}

fn create_lock(dir: &Path) -> std::io::Result<File> {
    let lock_path = dir.join(LOCK_FILENAME);
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
}

fn package_path_test_fixture() -> anyhow::Result<PackagePathTestFixture> {
    let temp_dir = TempDir::new()?;
    let arg0_dir = temp_dir.path().join("arg0");
    let package_dir = temp_dir.path().join("package");
    let bin_dir = package_dir.join("bin");
    let path_dir = package_dir.join("codex-path");
    let existing_dir = temp_dir.path().join("existing-bin");
    fs::create_dir_all(&arg0_dir)?;
    fs::create_dir_all(&bin_dir)?;
    fs::create_dir_all(&path_dir)?;
    fs::create_dir_all(&existing_dir)?;
    let path_dir = AbsolutePathBuf::from_absolute_path(path_dir.canonicalize()?)?;
    let install_context = InstallContext {
        method: InstallMethod::Other,
        package_layout: Some(CodexPackageLayout {
            package_dir: AbsolutePathBuf::from_absolute_path(package_dir.canonicalize()?)?,
            bin_dir: AbsolutePathBuf::from_absolute_path(bin_dir.canonicalize()?)?,
            resources_dir: None,
            path_dir: Some(path_dir.clone()),
        }),
    };

    Ok(PackagePathTestFixture {
        _temp_dir: temp_dir,
        arg0_dir,
        existing_dir,
        install_context,
        path_dir,
    })
}

#[cfg(windows)]
#[test]
fn windows_batch_alias_preserves_unicode_executable_paths() -> anyhow::Result<()> {
    let root = TempDir::new()?;
    let profile = root.path().join("用户");
    let alias_directory = profile.join(".codex").join("tmp").join("arg0");
    let executable_directory = profile.join("bin");
    fs::create_dir_all(&alias_directory)?;
    fs::create_dir_all(&executable_directory)?;

    let system_root = std::env::var_os("SystemRoot")
        .ok_or_else(|| anyhow::anyhow!("missing Windows system root"))?;
    let command_shell = PathBuf::from(system_root).join("System32").join("cmd.exe");
    let executable = executable_directory.join("cmd.exe");
    fs::copy(&command_shell, &executable)?;

    let batch_path = alias_directory.join("apply_patch.bat");
    let executable_path = super::windows_batch_executable_path(&executable, &alias_directory);
    fs::write(
        &batch_path,
        format!("@echo off\r\n\"{executable_path}\" /d /c exit 37\r\n"),
    )?;

    let output = std::process::Command::new(command_shell)
        .args(["/d", "/c"])
        .raw_arg(format!("chcp 437>nul & call \"{}\"", batch_path.display()))
        .output()?;

    assert_eq!(output.status.code(), Some(37));
    Ok(())
}

#[cfg(windows)]
#[test]
fn windows_batch_alias_preserves_cross_volume_executable_paths() {
    assert_eq!(
        super::windows_batch_executable_path(
            Path::new(r"D:\Tools\codex.exe"),
            Path::new(r"C:\Users\person\.codex\tmp\arg0"),
        ),
        r"D:\Tools\codex.exe",
    );
}

#[test]
fn linux_sandbox_exe_path_prefers_codex_linux_sandbox_alias() -> std::io::Result<()> {
    let temp_dir = TempDir::new()?;
    let lock_file = create_lock(temp_dir.path())?;
    let alias_path = temp_dir.path().join("codex-linux-sandbox");
    let path_entry = Arg0PathEntryGuard::new(
        temp_dir,
        lock_file,
        Arg0DispatchPaths {
            codex_self_exe: Some(PathBuf::from("/usr/bin/codex")),
            codex_linux_sandbox_exe: Some(alias_path.clone()),
            main_execve_wrapper_exe: None,
        },
    );

    assert_eq!(
        linux_sandbox_exe_path(Some(&path_entry), Some(PathBuf::from("/usr/bin/codex"))),
        Some(alias_path),
    );
    Ok(())
}

#[test]
fn path_env_can_prepend_package_path_before_arg0_alias_dir() -> anyhow::Result<()> {
    let fixture = package_path_test_fixture()?;

    let package_path = super::path_env_with_package_path_dir(
        &fixture.install_context,
        Some(fixture.existing_dir.as_os_str().to_owned()),
    )
    .expect("package path dir should update PATH");
    let updated_path = super::path_env_with_entry(&fixture.arg0_dir, Some(package_path));

    assert_eq!(
        std::env::split_paths(&updated_path).collect::<Vec<_>>(),
        vec![
            fixture.arg0_dir,
            fixture.path_dir.as_path().to_path_buf(),
            fixture.existing_dir
        ],
    );
    Ok(())
}

#[test]
fn package_path_survives_arg0_alias_setup_failure() -> anyhow::Result<()> {
    let fixture = package_path_test_fixture()?;

    let (path_entry_guard, updated_path_env_var) = super::prepare_path_env_var_with_aliases(
        &fixture.install_context,
        Some(fixture.existing_dir.as_os_str().to_owned()),
        |path_for_aliases| {
            assert_eq!(
                std::env::split_paths(
                    &path_for_aliases.expect("package PATH should be passed to alias setup")
                )
                .collect::<Vec<_>>(),
                vec![
                    fixture.path_dir.as_path().to_path_buf(),
                    fixture.existing_dir.clone()
                ],
            );
            Err(std::io::Error::other("alias setup failed"))
        },
    );

    assert!(path_entry_guard.is_none());
    let updated_path_env_var =
        updated_path_env_var.expect("package PATH should survive alias setup failure");
    assert_eq!(
        std::env::split_paths(&updated_path_env_var).collect::<Vec<_>>(),
        vec![
            fixture.path_dir.as_path().to_path_buf(),
            fixture.existing_dir
        ],
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn run_main_with_arg0_guard_keeps_aliases_alive_until_main_returns() -> anyhow::Result<()> {
    let temp_dir = TempDir::new()?;
    let alias_path = temp_dir.path().join("codex-helper-alias");
    fs::write(&alias_path, b"")?;
    let lock_file = create_lock(temp_dir.path())?;
    let path_entry = Arg0PathEntryGuard::new(
        temp_dir,
        lock_file,
        Arg0DispatchPaths {
            codex_self_exe: Some(PathBuf::from("/usr/bin/codex")),
            codex_linux_sandbox_exe: Some(alias_path.clone()),
            main_execve_wrapper_exe: Some(alias_path),
        },
    );

    super::build_runtime()?.block_on(run_main_with_arg0_guard(
        /*path_entry_guard*/ Some(path_entry),
        Some(PathBuf::from("/usr/bin/codex")),
        |paths| async move {
            let alias_path = paths
                .codex_linux_sandbox_exe
                .or(paths.main_execve_wrapper_exe)
                .expect("unix dispatch should create at least one alias path");
            ensure!(
                alias_path.exists(),
                "alias path disappeared before main future was polled: {}",
                alias_path.display()
            );

            tokio::task::yield_now().await;

            ensure!(
                alias_path.exists(),
                "alias path disappeared while main future was running: {}",
                alias_path.display()
            );
            Ok(())
        },
    ))
}

#[test]
fn janitor_skips_dirs_without_lock_file() -> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("no-lock");
    fs::create_dir(&dir)?;

    janitor_cleanup(root.path())?;

    assert!(dir.exists());
    Ok(())
}

#[test]
fn janitor_skips_dirs_with_held_lock() -> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("locked");
    fs::create_dir(&dir)?;
    let lock_file = create_lock(&dir)?;
    lock_file.try_lock()?;

    janitor_cleanup(root.path())?;

    assert!(dir.exists());
    Ok(())
}

#[test]
fn janitor_removes_dirs_with_unlocked_lock() -> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("stale");
    fs::create_dir(&dir)?;
    create_lock(&dir)?;

    janitor_cleanup(root.path())?;

    assert!(!dir.exists());
    Ok(())
}
