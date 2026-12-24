use super::*;
use pretty_assertions::assert_eq;

fn make_vars(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

#[test]
#[cfg(target_os = "windows")]
fn core_inherit_preserves_windows_startup_vars_case_insensitively() {
    let vars = make_vars(&[
        ("Shell", "C:\\Program Files\\Git\\bin\\bash.exe"),
        ("SystemRoot", "C:\\Windows"),
        ("WinDir", "C:\\Windows"),
        ("AppData", "C:\\Users\\codex\\AppData\\Roaming"),
        ("TmpDir", "C:\\Temp\\custom"),
        ("OPENAI_API_KEY", "secret"),
    ]);

    let policy = ShellEnvironmentPolicy {
        inherit: ShellEnvironmentPolicyInherit::Core,
        ignore_default_excludes: true,
        ..Default::default()
    };

    // Check a few sample vars instead of the full Windows core list.
    let result = populate_env(vars, &policy, /*thread_id*/ None);
    let expected = HashMap::from([
        (
            "Shell".to_string(),
            "C:\\Program Files\\Git\\bin\\bash.exe".to_string(),
        ),
        ("SystemRoot".to_string(), "C:\\Windows".to_string()),
        ("WinDir".to_string(), "C:\\Windows".to_string()),
        (
            "AppData".to_string(),
            "C:\\Users\\codex\\AppData\\Roaming".to_string(),
        ),
        ("TmpDir".to_string(), "C:\\Temp\\custom".to_string()),
    ]);

    assert_eq!(result, expected);

    let policy = ShellEnvironmentPolicy {
        inherit: ShellEnvironmentPolicyInherit::All,
        ignore_default_excludes: true,
        r#set: HashMap::from([("gh_host".to_string(), "github.trusted.example".to_string())]),
        ..Default::default()
    };
    assert_eq!(
        populate_env(
            make_vars(&[("GH_HOST", "github.stale.example")]),
            &policy,
            /*thread_id*/ None,
        ),
        HashMap::from([("gh_host".to_string(), "github.trusted.example".to_string(),)]),
    );
}

#[test]
#[cfg(target_os = "windows")]
fn create_env_inserts_pathext_on_windows_when_missing() {
    let policy = ShellEnvironmentPolicy {
        inherit: ShellEnvironmentPolicyInherit::None,
        ignore_default_excludes: true,
        ..Default::default()
    };

    let result = create_env_from_vars(Vec::new(), &policy, /*thread_id*/ None);
    let expected = HashMap::from([("PATHEXT".to_string(), ".COM;.EXE;.BAT;.CMD".to_string())]);

    assert_eq!(result, expected);
}
