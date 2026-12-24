use super::*;
use pretty_assertions::assert_eq;

fn make_vars(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

#[test]
fn core_inherit_preserves_non_windows_core_vars_case_insensitively() {
    let vars = make_vars(&[
        ("path", "/usr/bin"),
        ("home", "/home/codex"),
        ("TmpDir", "/tmp/custom"),
        ("OPENAI_API_KEY", "secret"),
    ]);

    let policy = ShellEnvironmentPolicy {
        inherit: ShellEnvironmentPolicyInherit::Core,
        ignore_default_excludes: true,
        ..Default::default()
    };

    let result = populate_env(vars, &policy, /*thread_id*/ None);
    let expected = HashMap::from([
        ("path".to_string(), "/usr/bin".to_string()),
        ("home".to_string(), "/home/codex".to_string()),
        ("TmpDir".to_string(), "/tmp/custom".to_string()),
    ]);

    assert_eq!(result, expected);
}
