use super::*;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

#[tokio::test]
async fn configured_resume_cwd_skips_prompt() -> color_eyre::Result<()> {
    let temp_dir = TempDir::new()?;
    let session_cwd = temp_dir.path().join("session");
    let config = crate::legacy_core::config::ConfigBuilder::default()
        .codex_home(temp_dir.path().to_path_buf())
        .build()
        .await?;
    let current_cwd = config.cwd.to_path_buf();
    let mut tui = crate::tui::test_support::make_test_tui()?;

    for (cwd_mode, expected_cwd) in [
        (ResumeCwdMode::Current, current_cwd.clone()),
        (ResumeCwdMode::Session, session_cwd.clone()),
    ] {
        let outcome = resolve_cwd_for_resume_or_fork(
            &mut tui,
            &config,
            Some(session_cwd.clone()),
            CwdPromptAction::Fork,
            ResumeCwdContext {
                current_cwd: &current_cwd,
                remembered_current_cwd: &current_cwd,
                allow_remember_current: true,
                mode: Some(cwd_mode),
            },
        )
        .await?;

        assert_eq!(outcome, ResolveCwdOutcome::Continue(Some(expected_cwd)));
    }
    Ok(())
}

#[tokio::test]
async fn matching_resume_cwd_skips_prompt_without_configured_mode() -> color_eyre::Result<()> {
    let temp_dir = TempDir::new()?;
    let config = crate::legacy_core::config::ConfigBuilder::default()
        .codex_home(temp_dir.path().to_path_buf())
        .build()
        .await?;
    let current_cwd = config.cwd.to_path_buf();
    let mut tui = crate::tui::test_support::make_test_tui()?;

    let outcome = resolve_cwd_for_resume_or_fork(
        &mut tui,
        &config,
        Some(current_cwd.clone()),
        CwdPromptAction::Resume,
        ResumeCwdContext {
            current_cwd: &current_cwd,
            remembered_current_cwd: &current_cwd,
            allow_remember_current: true,
            mode: None,
        },
    )
    .await?;

    assert_eq!(outcome, ResolveCwdOutcome::Continue(Some(current_cwd)));
    Ok(())
}

#[tokio::test]
async fn configured_session_cwd_rejects_missing_metadata() -> color_eyre::Result<()> {
    let temp_dir = TempDir::new()?;
    let config = crate::legacy_core::config::ConfigBuilder::default()
        .codex_home(temp_dir.path().to_path_buf())
        .build()
        .await?;
    let current_cwd = config.cwd.to_path_buf();
    let mut tui = crate::tui::test_support::make_test_tui()?;

    let error = resolve_cwd_for_resume_or_fork(
        &mut tui,
        &config,
        /*history_cwd*/ None,
        CwdPromptAction::Resume,
        ResumeCwdContext {
            current_cwd: &current_cwd,
            remembered_current_cwd: &current_cwd,
            allow_remember_current: true,
            mode: Some(ResumeCwdMode::Session),
        },
    )
    .await
    .expect_err("session mode should reject unavailable metadata");

    assert_eq!(
        error.to_string(),
        "failed to determine the working directory recorded for the selected session"
    );
    Ok(())
}
