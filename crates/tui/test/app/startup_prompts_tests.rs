
use super::*;
use crate::test_support::PathBufExt;
use pretty_assertions::assert_eq;
use ratatui::text::Line;
use std::path::PathBuf;
use tempfile::tempdir;
use tokio::sync::mpsc::unbounded_channel;

#[test]
fn normalize_harness_overrides_resolves_relative_add_dirs() -> Result<()> {
    let temp_dir = tempdir()?;
    let base_cwd = temp_dir.path().join("base").abs();
    std::fs::create_dir_all(base_cwd.as_path())?;

    let overrides = ConfigOverrides {
        additional_writable_roots: vec![PathBuf::from("rel")],
        ..Default::default()
    };
    let mut normalized = normalize_harness_overrides_for_cwd(overrides, &base_cwd)?;
    let destination = temp_dir.path().join("worktree").abs();
    normalized.cwd = Some(destination.to_path_buf());
    let normalized = normalize_harness_overrides_for_cwd(normalized, &destination)?;

    assert_eq!(
        (normalized.cwd, normalized.additional_writable_roots),
        (
            Some(destination.to_path_buf()),
            vec![base_cwd.join("rel").into_path_buf()]
        )
    );
    Ok(())
}

fn skill_error(path: &str, message: &str) -> SkillErrorInfo {
    SkillErrorInfo {
        path: PathBuf::from(path),
        message: message.to_string(),
    }
}

fn render_line_text(line: &Line<'static>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

fn render_skill_load_warning_cells(errors: &[SkillErrorInfo]) -> String {
    let (tx, mut rx) = unbounded_channel();
    let app_event_tx = AppEventSender::new(tx);

    for message in skill_load_warning_messages(errors) {
        app_event_tx.send(AppEvent::InsertHistoryCell(Box::new(
            history_cell::new_warning_event(message),
        )));
    }

    let mut rendered = Vec::new();
    while let Ok(AppEvent::InsertHistoryCell(cell)) = rx.try_recv() {
        rendered.extend(
            cell.display_lines(/*width*/ 120)
                .iter()
                .map(render_line_text),
        );
    }
    rendered.join("\n")
}

#[test]
fn skill_load_warning_state_suppresses_repeated_active_errors() {
    let mut state = SkillLoadWarningState::default();
    let error = skill_error("/repo/.codex/skills/abc/SKILL.md", "invalid description");

    assert_eq!(
        state.newly_active_errors(std::slice::from_ref(&error)),
        vec![error.clone()]
    );
    assert_eq!(
        state.newly_active_errors(std::slice::from_ref(&error)),
        Vec::<SkillErrorInfo>::new()
    );
}

#[test]
fn skill_load_warning_state_reemits_after_error_clears() {
    let mut state = SkillLoadWarningState::default();
    let error = skill_error("/repo/.codex/skills/abc/SKILL.md", "invalid description");

    assert_eq!(
        state.newly_active_errors(std::slice::from_ref(&error)),
        vec![error.clone()]
    );
    assert_eq!(state.newly_active_errors(&[]), Vec::<SkillErrorInfo>::new());
    assert_eq!(
        state.newly_active_errors(std::slice::from_ref(&error)),
        vec![error]
    );
}

#[test]
fn skill_load_warning_state_displays_new_message_for_active_path() {
    let mut state = SkillLoadWarningState::default();
    let initial = skill_error("/repo/.codex/skills/abc/SKILL.md", "invalid description");
    let changed = skill_error("/repo/.codex/skills/abc/SKILL.md", "invalid frontmatter");

    assert_eq!(
        state.newly_active_errors(std::slice::from_ref(&initial)),
        vec![initial]
    );
    assert_eq!(
        state.newly_active_errors(std::slice::from_ref(&changed)),
        vec![changed]
    );
}

#[test]
fn skill_load_warning_state_clear_allows_active_error_again() {
    let mut state = SkillLoadWarningState::default();
    let error = skill_error("/repo/.codex/skills/abc/SKILL.md", "invalid description");

    assert_eq!(
        state.newly_active_errors(std::slice::from_ref(&error)),
        vec![error.clone()]
    );
    assert_eq!(
        state.newly_active_errors(std::slice::from_ref(&error)),
        Vec::<SkillErrorInfo>::new()
    );

    state.clear();

    assert_eq!(
        state.newly_active_errors(std::slice::from_ref(&error)),
        vec![error]
    );
}

#[test]
fn repeated_active_skill_load_warning_renders_once() {
    let mut state = SkillLoadWarningState::default();
    let error = skill_error("/repo/.codex/skills/abc/SKILL.md", "invalid description");

    let first_errors = state.newly_active_errors(std::slice::from_ref(&error));
    let repeated_errors = state.newly_active_errors(std::slice::from_ref(&error));
    let rendered = [
        render_skill_load_warning_cells(&first_errors),
        render_skill_load_warning_cells(&repeated_errors),
    ]
    .into_iter()
    .filter(|output| !output.is_empty())
    .collect::<Vec<_>>()
    .join("\n");

    insta::assert_snapshot!(rendered, @r"
⚠ Skipped loading 1 skill(s) due to invalid SKILL.md files.
⚠ /repo/.codex/skills/abc/SKILL.md: invalid description
");
}
