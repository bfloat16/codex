use super::*;
use pretty_assertions::assert_eq;

#[test]
fn monitor_lifetime_respects_session_watch_and_rejects_invalid_deadlines() {
    for (ms, persistent, expected) in [
        (None, false, Some(Duration::from_secs(300))),
        (Some(1000), false, Some(Duration::from_secs(1))),
        (Some(9000), true, None),
    ] {
        let args: MonitorArgs = serde_json::from_value(json!({"command":"watch", "description":"build", "timeout_ms":ms, "persistent":persistent})).unwrap();
        assert_eq!(args.spec().unwrap().timeout, expected);
    }
    for ms in [999, 3_600_001] {
        let args: MonitorArgs = serde_json::from_value(
            json!({"command":"watch", "description":"build", "timeout_ms":ms}),
        )
        .unwrap();
        assert!(args.spec().is_err());
    }
}

#[test]
fn monitor_rejects_conflicting_sources_and_hidden_commands() {
    for mut value in [
        json!({}),
        json!({"command":" "}),
        json!({"command":"echo \u{202e}secret"}),
        json!({"command":"a","ws":{"url":"ws://localhost"}}),
        json!({"command":"a","mcp":{"task_id":"source"}}),
        json!({"mcp":{"task_id":""}}),
    ] {
        value["description"] = json!("events");
        let args: MonitorArgs = serde_json::from_value(value).unwrap();
        assert!(args.source().is_err());
    }
}
