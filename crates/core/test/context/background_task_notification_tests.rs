use super::*;
use crate::context::is_contextual_user_fragment;
use codex_protocol::models::ContentItem;
use pretty_assertions::assert_eq;

#[test]
fn terminal_notification_renders_expected_xml_and_matches_contextual_fragment() {
    let notification = BackgroundTaskNotification::terminal(
        /*process_id*/ 1042,
        "call-1".to_string(),
        "cargo test --workspace",
        Some("/tmp/codex-tasks/sess/proc-1042.output".to_string()),
        BackgroundTaskNotificationStatus::Completed,
        Some(0),
    );
    let rendered = notification.render();
    assert!(BackgroundTaskNotification::matches_text(&rendered));
    assert!(is_contextual_user_fragment(&ContentItem::InputText {
        text: rendered.clone(),
    }));
    assert_eq!(
        rendered,
        concat!(
            "<task-notification>\n",
            "[SYSTEM NOTIFICATION - NOT USER INPUT]\n",
            "<task-id>1042</task-id>\n",
            "<tool-use-id>call-1</tool-use-id>\n",
            "<output-file>/tmp/codex-tasks/sess/proc-1042.output</output-file>\n",
            "<status>completed</status>\n",
            "<exit-code>0</exit-code>\n",
            "<summary>Background command &quot;cargo test --workspace&quot; completed (exit code 0)</summary>\n",
            "</task-notification>"
        )
    );
}

#[test]
fn stall_notification_omits_status_and_bounds_preview() {
    let long_tail = format!("{}Proceed? (y/n) ", "x".repeat(2_000));
    let notification = BackgroundTaskNotification::stalled_on_prompt(
        /*process_id*/ 1001,
        "call-2".to_string(),
        "npm install <pkg> & more",
        Some("/tmp/proc-1001.output".to_string()),
        &long_tail,
        /*tty*/ false,
    );
    let rendered = notification.render();
    assert!(!rendered.contains("<status>"));
    assert!(rendered.contains("<last-output>"));
    assert!(rendered.contains("&lt;pkg&gt; &amp; more"));
    assert!(rendered.len() < 1_500);
}
