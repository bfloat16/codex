use pretty_assertions::assert_eq;

use super::*;

#[test]
fn warns_when_git_repo_has_no_git_executable() {
    let check = git_check_from_inputs(GitCheckInputs {
        repo_root: Some(PathBuf::from("/repo")),
        ..GitCheckInputs::default()
    });

    assert_eq!(check.status, CheckStatus::Warning);
    assert_eq!(
        check.summary,
        "Git repository detected but git executable was not found"
    );
}

#[test]
fn reports_git_candidates_and_repo_metadata() {
    let check = git_check_from_inputs(GitCheckInputs {
        selected_git: Some(PathBuf::from("/usr/bin/git")),
        git_candidates: vec![PathBuf::from("/usr/bin/git"), PathBuf::from("/opt/bin/git")],
        repo_root: Some(PathBuf::from("/repo")),
        git_entry: Some("directory".to_string()),
    });

    let report = super::super::DoctorReport {
        schema_version: 1,
        generated_at: "2026-01-01T00:00:00Z".to_string(),
        overall_status: check.status,
        codex_version: "test".to_string(),
        checks: vec![check],
    };
    insta::assert_snapshot!(super::super::render_human_report(
        &report,
        super::super::HumanOutputOptions {
            show_details: true,
            show_all: false,
            ascii: true,
            color_enabled: false,
        },
    ));
}
