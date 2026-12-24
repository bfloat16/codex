use pretty_assertions::assert_eq;

use super::*;

#[test]
fn terminal_title_reports_default_items_and_git_project_name() {
    let check = terminal_title_check_from_inputs(TerminalTitleInputs {
        configured_items: None,
        cwd: PathBuf::from("/repo/subdir"),
        project_root: Some(ProjectTitleRoot {
            source: "git repo root",
            path: PathBuf::from("/repo"),
        }),
    });

    assert_eq!(check.summary, "terminal title default");
    assert!(
        check
            .details
            .contains(&"terminal title items: activity, project-name".to_string())
    );
    assert!(
        check
            .details
            .contains(&"terminal title project source: git repo root".to_string())
    );
    assert!(
        check
            .details
            .contains(&"terminal title project value: repo".to_string())
    );
}

#[test]
fn terminal_title_reports_disabled_configuration() {
    let check = terminal_title_check_from_inputs(TerminalTitleInputs {
        configured_items: Some(Vec::new()),
        cwd: PathBuf::from("/workspace"),
        project_root: None,
    });

    assert_eq!(check.summary, "terminal title disabled");
    assert!(
        check
            .details
            .contains(&"terminal title items: none".to_string())
    );
    assert!(
        check
            .details
            .contains(&"terminal title activity: false".to_string())
    );
    assert!(
        !check
            .details
            .iter()
            .any(|detail| detail.starts_with("terminal title project "))
    );
}

#[test]
fn terminal_title_reports_project_config_fallback() {
    let check = terminal_title_check_from_inputs(TerminalTitleInputs {
        configured_items: Some(vec!["project".to_string()]),
        cwd: PathBuf::from("/workspace/project/subdir"),
        project_root: Some(ProjectTitleRoot {
            source: "project config",
            path: PathBuf::from("/workspace/project"),
        }),
    });

    assert_eq!(check.summary, "terminal title configured");
    assert!(
        check
            .details
            .contains(&"terminal title project source: project config".to_string())
    );
    assert!(
        check
            .details
            .contains(&"terminal title project value: project".to_string())
    );
}

#[test]
fn terminal_title_accepts_thread_usage_items() {
    let check = terminal_title_check_from_inputs(TerminalTitleInputs {
        configured_items: Some(vec![
            "thread-credits".to_string(),
            "estimated-thread-cost".to_string(),
        ]),
        cwd: PathBuf::from("/workspace/project"),
        project_root: None,
    });

    assert_eq!(check.status, CheckStatus::Ok);
    assert_eq!(check.summary, "terminal title configured");
    assert!(
        check
            .details
            .contains(&"terminal title items: thread-credits, estimated-thread-cost".to_string())
    );
    assert!(check.issues.is_empty());
}

#[test]
fn terminal_title_omits_project_when_project_item_is_not_selected() {
    let check = terminal_title_check_from_inputs(TerminalTitleInputs {
        configured_items: Some(vec!["model".to_string()]),
        cwd: PathBuf::from("/workspace/project"),
        project_root: Some(ProjectTitleRoot {
            source: "project config",
            path: PathBuf::from("/workspace/project"),
        }),
    });

    assert_eq!(check.summary, "terminal title configured");
    assert!(
        !check
            .details
            .iter()
            .any(|detail| detail.starts_with("terminal title project "))
    );
}

#[test]
fn terminal_title_warns_for_invalid_configured_items() {
    let check = terminal_title_check_from_inputs(TerminalTitleInputs {
        configured_items: Some(vec![
            "project".to_string(),
            "bogus".to_string(),
            "activity".to_string(),
            "bogus".to_string(),
        ]),
        cwd: PathBuf::from("/workspace/project"),
        project_root: Some(ProjectTitleRoot {
            source: "project config",
            path: PathBuf::from("/workspace/project"),
        }),
    });

    assert_eq!(check.status, CheckStatus::Warning);
    assert_eq!(
        check.summary,
        "terminal title configured with invalid items"
    );
    assert!(
        check
            .details
            .contains(&"terminal title items: project-name, activity".to_string())
    );
    assert!(
        check
            .details
            .contains(&r#"terminal title invalid items: "bogus""#.to_string())
    );
    assert_eq!(check.issues.len(), 1);
}

#[test]
fn terminal_title_warns_when_all_configured_items_are_invalid() {
    let check = terminal_title_check_from_inputs(TerminalTitleInputs {
        configured_items: Some(vec!["bogus".to_string()]),
        cwd: PathBuf::from("/workspace/project"),
        project_root: None,
    });

    assert_eq!(check.status, CheckStatus::Warning);
    assert!(
        check
            .details
            .contains(&"terminal title items: none".to_string())
    );
    assert!(
        check
            .details
            .contains(&r#"terminal title invalid items: "bogus""#.to_string())
    );
}

#[test]
fn terminal_title_project_value_uses_tui_truncation_shape() {
    let check = terminal_title_check_from_inputs(TerminalTitleInputs {
        configured_items: Some(vec!["project".to_string()]),
        cwd: PathBuf::from("/workspace/abcdefghijklmnopqrstuvwxyz"),
        project_root: Some(ProjectTitleRoot {
            source: "project config",
            path: PathBuf::from("/workspace/abcdefghijklmnopqrstuvwxyz"),
        }),
    });

    assert!(
        check
            .details
            .contains(&"terminal title project value: abcdefghijklmnopqrstu...".to_string())
    );
}
