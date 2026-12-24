use super::*;
use codex_protocol::config_types::EnvironmentVariablePattern;
use codex_protocol::config_types::ShellEnvironmentPolicy;
use codex_protocol::shell_environment;

#[test]
fn remote_env_policy_uses_core_env_without_remote_source_vars() {
    let policy = ExecutorStdioServerLauncher::remote_env_policy(&[]);

    assert_eq!(policy.inherit, ShellEnvironmentPolicyInherit::Core);
    assert!(policy.include_only.is_empty());
}

#[test]
fn remote_env_policy_includes_remote_source_vars_without_full_env() {
    let policy = ExecutorStdioServerLauncher::remote_env_policy(&["REMOTE_TOKEN".to_string()]);

    assert_eq!(policy.inherit, ShellEnvironmentPolicyInherit::All);
    assert!(
        policy.include_only.contains(&"REMOTE_TOKEN".to_string()),
        "remote source var should be included in executor env policy"
    );
    assert!(
        policy
            .include_only
            .contains(&crate::utils::DEFAULT_ENV_VARS[0].to_string()),
        "remote default env vars should remain available"
    );
}

#[test]
fn remote_env_policy_effectively_filters_unrequested_vars() {
    let exec_policy = ExecutorStdioServerLauncher::remote_env_policy(&["REMOTE_TOKEN".to_string()]);
    let policy = ShellEnvironmentPolicy {
        inherit: exec_policy.inherit,
        ignore_default_excludes: exec_policy.ignore_default_excludes,
        exclude: exec_policy
            .exclude
            .iter()
            .map(|pattern| EnvironmentVariablePattern::new_case_insensitive(pattern))
            .collect(),
        r#set: exec_policy.r#set,
        include_only: exec_policy
            .include_only
            .iter()
            .map(|pattern| EnvironmentVariablePattern::new_case_insensitive(pattern))
            .collect(),
        use_profile: false,
    };

    let env = shell_environment::create_env_from_vars(
        [
            ("PATH".to_string(), "/remote/bin".to_string()),
            ("REMOTE_TOKEN".to_string(), "remote-secret".to_string()),
            (
                "UNREQUESTED_SECRET".to_string(),
                "must-not-pass".to_string(),
            ),
        ],
        &policy,
        /*thread_id*/ None,
    );

    assert_eq!(env.get("PATH").map(String::as_str), Some("/remote/bin"));
    assert_eq!(
        env.get("REMOTE_TOKEN").map(String::as_str),
        Some("remote-secret")
    );
    assert!(!env.contains_key("UNREQUESTED_SECRET"));
}
