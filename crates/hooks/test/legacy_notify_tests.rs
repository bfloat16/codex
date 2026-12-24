use anyhow::Result;
use codex_protocol::ThreadId;
use codex_protocol::shell_environment::CODEX_EXEC_SERVER_NOISE_AUTH_TOKEN_ENV_VAR;
use codex_utils_absolute_path::test_support::PathBufExt;
use codex_utils_absolute_path::test_support::test_path_buf;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

use super::*;
use crate::HookEventAfterAgent;

fn expected_notification_json() -> Value {
    let cwd = test_path_buf("/Users/example/project");
    json!({
        "type": "agent-turn-complete",
        "thread-id": "b5f6c1c2-1111-2222-3333-444455556666",
        "turn-id": "12345",
        "cwd": cwd.display().to_string(),
        "client": "codex-tui",
        "input-messages": ["Rename `foo` to `bar` and update the callsites."],
        "last-assistant-message": "Rename complete and verified `cargo build` succeeds.",
    })
}

#[test]
fn test_user_notification() -> Result<()> {
    let notification = UserNotification::AgentTurnComplete {
        thread_id: "b5f6c1c2-1111-2222-3333-444455556666".to_string(),
        turn_id: "12345".to_string(),
        cwd: test_path_buf("/Users/example/project")
            .display()
            .to_string(),
        client: Some("codex-tui".to_string()),
        input_messages: vec!["Rename `foo` to `bar` and update the callsites.".to_string()],
        last_assistant_message: Some(
            "Rename complete and verified `cargo build` succeeds.".to_string(),
        ),
    };
    let serialized = serde_json::to_string(&notification)?;
    let actual: Value = serde_json::from_str(&serialized)?;
    assert_eq!(actual, expected_notification_json());
    Ok(())
}

#[test]
fn legacy_notify_json_matches_historical_wire_shape() -> Result<()> {
    let payload = HookPayload {
        session_id: ThreadId::new(),
        cwd: test_path_buf("/Users/example/project").abs(),
        client: Some("codex-tui".to_string()),
        triggered_at: chrono::Utc::now(),
        hook_event: HookEvent::AfterAgent {
            event: HookEventAfterAgent {
                thread_id: ThreadId::from_string("b5f6c1c2-1111-2222-3333-444455556666")
                    .expect("valid thread id"),
                turn_id: "12345".to_string(),
                input_messages: vec!["Rename `foo` to `bar` and update the callsites.".to_string()],
                last_assistant_message: Some(
                    "Rename complete and verified `cargo build` succeeds.".to_string(),
                ),
            },
        },
    };

    let serialized = legacy_notify_json(&payload)?;
    let actual: Value = serde_json::from_str(&serialized)?;
    assert_eq!(actual, expected_notification_json());

    Ok(())
}

#[test]
fn legacy_notify_command_replays_session_snapshot_and_scrubs_credentials() {
    let argv = vec!["notify-command".to_string()];
    let environment = vec![
        (
            OsString::from("CODEX_LEGACY_NOTIFY_SNAPSHOT"),
            OsString::from("captured"),
        ),
        (
            OsString::from(CODEX_EXEC_SERVER_NOISE_AUTH_TOKEN_ENV_VAR),
            OsString::from("restricted-token"),
        ),
    ];

    let command = command_from_argv(&argv, environment)
        .expect("legacy notification command should be configured");
    let configured_environment = command
        .as_std()
        .get_envs()
        .filter_map(|(name, value)| value.map(|value| (name.to_os_string(), value.to_os_string())))
        .collect::<Vec<_>>();

    assert_eq!(
        configured_environment,
        vec![(
            OsString::from("CODEX_LEGACY_NOTIFY_SNAPSHOT"),
            OsString::from("captured"),
        )]
    );
}
