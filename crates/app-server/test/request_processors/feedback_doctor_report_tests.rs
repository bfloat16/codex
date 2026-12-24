use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::tempdir;

#[test]
fn doctor_command_keeps_missing_workspace_out_of_process_cwd() {
    let codex_home = tempdir().expect("codex home");
    let workspace = codex_home.path().join("deleted-workspace");

    let command = doctor_command(Path::new("codex"), &workspace, codex_home.path());
    let command = command.as_std();

    assert_eq!(command.get_current_dir(), Some(codex_home.path()));
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        [
            "--cd".as_ref(),
            workspace.as_os_str(),
            "doctor".as_ref(),
            "--json".as_ref(),
            "--feedback".as_ref()
        ]
    );
    assert_eq!(
        command.get_envs().collect::<Vec<_>>(),
        [("CODEX_HOME".as_ref(), Some(codex_home.path().as_os_str()))]
    );
}

#[test]
fn doctor_report_tags_summarize_status_counts() {
    let report = json!({
        "overallStatus": "fail",
        "checks": {
            "runtime.provenance": {"id": "runtime.provenance", "status": "ok"},
            "websocket.reachability": {
                "id": "websocket.reachability",
                "status": "warning"
            },
            "auth.credentials": {"id": "auth.credentials", "status": "fail"}
        }
    });

    let tags = doctor_report_tags(&report);

    let expected = BTreeMap::from([
        ("doctor_fail_count".to_string(), "1".to_string()),
        (
            "doctor_failed_checks".to_string(),
            "auth.credentials".to_string(),
        ),
        ("doctor_ok_count".to_string(), "1".to_string()),
        ("doctor_overall_status".to_string(), "fail".to_string()),
        (
            "doctor_warning_checks".to_string(),
            "websocket.reachability".to_string(),
        ),
        ("doctor_warning_count".to_string(), "1".to_string()),
    ]);
    assert_eq!(tags, expected);
}
