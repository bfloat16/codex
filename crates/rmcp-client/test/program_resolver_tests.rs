use super::*;
use crate::utils::create_env_for_mcp_server;
use anyhow::Result;
use std::fs;
use std::path::Path;
use tempfile::TempDir;
use tokio::process::Command;

/// Unix: Verifies the OS handles script execution without file extensions.
#[cfg(unix)]
#[tokio::test]
async fn test_unix_executes_script_without_extension() -> Result<()> {
    let env = TestExecutableEnv::new()?;
    // Linux can transiently report ETXTBSY while the freshly written test
    // script is becoming executable on the backing filesystem.
    let mut retries = 0;
    let output = loop {
        let mut cmd = Command::new(&env.program_name);
        cmd.envs(&env.mcp_env);

        let output = cmd.output().await;
        if !output
            .as_ref()
            .is_err_and(|err| err.kind() == std::io::ErrorKind::ExecutableFileBusy)
            || retries == 2
        {
            break output;
        }
        retries += 1;
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };

    assert!(
        output.is_ok(),
        "Unix should execute PATH-resolved scripts directly: {output:?}"
    );
    Ok(())
}

/// Windows: Verifies scripts fail to execute without the proper extension.
#[cfg(windows)]
#[tokio::test]
async fn test_windows_fails_without_extension() -> Result<()> {
    let env = TestExecutableEnv::new()?;
    let mut cmd = Command::new(&env.program_name);
    cmd.envs(&env.mcp_env);

    let output = cmd.output().await;
    assert!(
        output.is_err(),
        "Windows requires .cmd/.bat extension for direct execution"
    );
    Ok(())
}

/// Windows: Verifies scripts with an explicit extension execute correctly.
#[cfg(windows)]
#[tokio::test]
async fn test_windows_succeeds_with_extension() -> Result<()> {
    let env = TestExecutableEnv::new()?;
    // Append the `.cmd` extension to the program name
    let program_with_ext = format!("{}.cmd", env.program_name);
    let mut cmd = Command::new(&program_with_ext);
    cmd.envs(&env.mcp_env);

    let output = cmd.output().await;
    assert!(
        output.is_ok(),
        "Windows should execute scripts when the extension is provided"
    );
    Ok(())
}

/// Verifies program resolution enables successful execution on all platforms.
#[tokio::test]
async fn test_resolved_program_executes_successfully() -> Result<()> {
    let env = TestExecutableEnv::new()?;
    #[cfg(windows)]
    let env = {
        let mut env = env;
        let path = env
            .mcp_env
            .remove(std::ffi::OsStr::new("PATH"))
            .expect("test environment should include PATH");
        env.mcp_env.insert(OsString::from("Path"), path);
        env
    };
    let program = OsString::from(&env.program_name);

    // Apply platform-specific resolution
    let resolved = resolve(program, &env.mcp_env, std::env::current_dir()?.as_path())?;

    // Verify resolved path executes successfully
    let mut cmd = Command::new(resolved);
    cmd.envs(&env.mcp_env);
    let output = cmd.output().await;

    assert!(
        output.is_ok(),
        "Resolved program should execute successfully"
    );
    Ok(())
}

// Test fixture for creating temporary executables in a controlled environment.
struct TestExecutableEnv {
    // Held to prevent the temporary directory from being deleted.
    _temp_dir: TempDir,
    program_name: String,
    mcp_env: HashMap<OsString, OsString>,
}

impl TestExecutableEnv {
    const TEST_PROGRAM: &'static str = "test_mcp_server";

    fn new() -> Result<Self> {
        let temp_dir = TempDir::new()?;
        let dir_path = temp_dir.path();

        Self::create_executable(dir_path)?;

        // Build a clean environment with the temp dir in the PATH.
        let mut extra_env = HashMap::new();
        extra_env.insert(OsString::from("PATH"), Self::build_path_env_var(dir_path));

        #[cfg(windows)]
        extra_env.insert(OsString::from("PATHEXT"), Self::ensure_cmd_extension());

        let mcp_env = create_env_for_mcp_server(Some(extra_env), &[])?;

        Ok(Self {
            _temp_dir: temp_dir,
            program_name: Self::TEST_PROGRAM.to_string(),
            mcp_env,
        })
    }

    /// Creates a simple, platform-specific executable script.
    fn create_executable(dir: &Path) -> Result<()> {
        #[cfg(windows)]
        {
            let file = dir.join(format!("{}.cmd", Self::TEST_PROGRAM));
            fs::write(&file, "@echo off\nexit 0")?;
        }

        #[cfg(unix)]
        {
            let file = dir.join(Self::TEST_PROGRAM);
            fs::write(&file, "#!/bin/sh\nexit 0")?;
            Self::set_executable(&file)?;
        }

        Ok(())
    }

    #[cfg(unix)]
    fn set_executable(path: &Path) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms)?;
        Ok(())
    }

    /// Prepends the given directory to the system's PATH variable.
    fn build_path_env_var(dir: &Path) -> OsString {
        let mut path = OsString::from(dir.as_os_str());
        if let Some(current) = std::env::var_os("PATH") {
            let sep = if cfg!(windows) { ";" } else { ":" };
            path.push(sep);
            path.push(current);
        }
        path
    }

    /// Ensures `.CMD` is in the `PATHEXT` variable on Windows for script discovery.
    #[cfg(windows)]
    fn ensure_cmd_extension() -> OsString {
        let current = std::env::var_os("PATHEXT").unwrap_or_default();
        if current
            .to_string_lossy()
            .to_ascii_uppercase()
            .contains(".CMD")
        {
            current
        } else {
            let mut path_ext = OsString::from(".CMD;");
            path_ext.push(current);
            path_ext
        }
    }
}
