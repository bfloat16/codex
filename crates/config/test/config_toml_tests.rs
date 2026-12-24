
use super::*;
use pretty_assertions::assert_eq;

const WORKSPACE_ID_A: &str = "123e4567-e89b-42d3-a456-426614174000";
const WORKSPACE_ID_B: &str = "123e4567-e89b-42d3-a456-426614174001";

#[test]
fn thread_unload_delay_requires_nonnegative_seconds() {
    for value in ["-1", "1.5", "\"60\""] {
        let error = toml::from_str::<ConfigToml>(&format!("thread_unload_delay_secs = {value}"))
            .expect_err("idle timeout must be a nonnegative integer");
        assert!(error.to_string().contains("thread_unload_delay_secs"));
    }
}

#[test]
fn forced_chatgpt_workspace_id_accepts_single_string() {
    let config: ConfigToml = toml::from_str(&format!(
        r#"forced_chatgpt_workspace_id = "{WORKSPACE_ID_A}""#
    ))
    .expect("single workspace id should deserialize");

    assert_eq!(
        config
            .forced_chatgpt_workspace_id
            .expect("workspace id should be set")
            .into_vec(),
        vec![WORKSPACE_ID_A.to_string()]
    );
}

#[test]
fn forced_chatgpt_workspace_id_accepts_string_list() {
    let config: ConfigToml = toml::from_str(&format!(
        r#"forced_chatgpt_workspace_id = ["{WORKSPACE_ID_A}", "{WORKSPACE_ID_B}"]"#
    ))
    .expect("workspace id list should deserialize");

    assert_eq!(
        config
            .forced_chatgpt_workspace_id
            .expect("workspace ids should be set")
            .into_vec(),
        vec![WORKSPACE_ID_A.to_string(), WORKSPACE_ID_B.to_string()]
    );
}

#[test]
fn forced_chatgpt_workspace_id_rejects_comma_separated_string() {
    let err = toml::from_str::<ConfigToml>(&format!(
        r#"forced_chatgpt_workspace_id = "{WORKSPACE_ID_A},{WORKSPACE_ID_B}""#
    ))
    .expect_err("comma-separated string should be rejected");

    let message = err.to_string();
    assert!(message.contains("TOML list of strings"));
    assert!(message.contains("comma-separated strings are not supported"));
}

#[test]
fn custom_provider_auth_command_must_not_be_empty() {
    let err = toml::from_str::<ConfigToml>(
        r#"
[model_providers.custom-provider]
name = "Custom Provider"

[model_providers.custom-provider.auth]
command = "   "
"#,
    )
    .expect_err("empty provider auth command should be rejected");

    assert!(
        err.to_string()
            .contains("model_providers.custom-provider: provider auth.command must not be empty")
    );
}

#[test]
fn model_providers_accept_independent_compact_modes() {
    let config = toml::from_str::<ConfigToml>(
        r#"
[model_providers.local-provider]
name = "Local Provider"
compact = "local"

[model_providers.remote-v1-provider]
name = "Remote V1 Provider"
compact = "remotev1"

[model_providers.remote-v2-provider]
name = "Remote V2 Provider"
compact = "remotev2"
"#,
    )
    .expect("provider compaction modes should deserialize");

    assert_eq!(
        config.model_providers,
        HashMap::from([
            (
                "local-provider".to_string(),
                ModelProviderInfo {
                    name: "Local Provider".to_string(),
                    compact: Some(codex_protocol::protocol::CompactionMode::Local),
                    ..ModelProviderInfo::default()
                },
            ),
            (
                "remote-v1-provider".to_string(),
                ModelProviderInfo {
                    name: "Remote V1 Provider".to_string(),
                    compact: Some(codex_protocol::protocol::CompactionMode::RemoteV1),
                    ..ModelProviderInfo::default()
                },
            ),
            (
                "remote-v2-provider".to_string(),
                ModelProviderInfo {
                    name: "Remote V2 Provider".to_string(),
                    compact: Some(codex_protocol::protocol::CompactionMode::RemoteV2),
                    ..ModelProviderInfo::default()
                },
            ),
        ])
    );
}
