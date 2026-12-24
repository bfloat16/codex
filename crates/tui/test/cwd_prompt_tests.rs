use super::*;
use crate::legacy_core::config::ConfigBuilder;
use crate::test_backend::VT100Backend;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use ratatui::Terminal;
use ratatui::widgets::FrameExt;
use tempfile::TempDir;

fn new_prompt() -> CwdPromptScreen {
    CwdPromptScreen::new(
        FrameRequester::test_dummy(),
        CwdPromptAction::Resume,
        "/Users/example/current".to_string(),
        "/Users/example/session".to_string(),
        "/Users/example/current".to_string(),
        /*allow_remember_current*/ true,
    )
}

#[test]
fn cwd_prompt_snapshot() {
    let screen = new_prompt();
    let mut terminal =
        Terminal::new(VT100Backend::new(/*width*/ 80, /*height*/ 14)).expect("terminal");
    terminal
        .draw(|frame| frame.render_widget_ref(&screen, frame.area()))
        .expect("render cwd prompt");
    insta::assert_snapshot!("cwd_prompt_modal", terminal.backend());
}

#[test]
fn cwd_prompt_fork_snapshot() {
    let screen = CwdPromptScreen::new(
        FrameRequester::test_dummy(),
        CwdPromptAction::Fork,
        "/Users/example/current".to_string(),
        "/Users/example/session".to_string(),
        "/Users/example/current".to_string(),
        /*allow_remember_current*/ true,
    );
    let mut terminal =
        Terminal::new(VT100Backend::new(/*width*/ 80, /*height*/ 14)).expect("terminal");
    terminal
        .draw(|frame| frame.render_widget_ref(&screen, frame.area()))
        .expect("render cwd prompt");
    insta::assert_snapshot!("cwd_prompt_fork_modal", terminal.backend());
}

#[test]
fn cwd_prompt_remote_exec_snapshot() {
    let screen = CwdPromptScreen::new(
        FrameRequester::test_dummy(),
        CwdPromptAction::Resume,
        "/Users/example/current".to_string(),
        "/Users/example/session".to_string(),
        "/Users/example/current".to_string(),
        /*allow_remember_current*/ false,
    );
    let mut terminal =
        Terminal::new(VT100Backend::new(/*width*/ 80, /*height*/ 13)).expect("terminal");
    terminal
        .draw(|frame| frame.render_widget_ref(&screen, frame.area()))
        .expect("render remote exec cwd prompt");
    let rendered = terminal.backend().to_string();
    let rendered = rendered
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n");
    insta::assert_snapshot!("cwd_prompt_remote_exec_modal", rendered);
}

#[test]
fn cwd_prompt_remembered_current_snapshot() {
    let screen = CwdPromptScreen::new(
        FrameRequester::test_dummy(),
        CwdPromptAction::Resume,
        "/Users/example/current".to_string(),
        "/Users/example/session".to_string(),
        "/Users/example/launched".to_string(),
        /*allow_remember_current*/ true,
    );
    let mut terminal =
        Terminal::new(VT100Backend::new(/*width*/ 80, /*height*/ 14)).expect("terminal");
    terminal
        .draw(|frame| frame.render_widget_ref(&screen, frame.area()))
        .expect("render remembered current cwd prompt");
    let rendered = terminal.backend().to_string();
    let rendered = rendered
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n");
    insta::assert_snapshot!("cwd_prompt_remembered_current_modal", rendered);
}

#[test]
fn cwd_prompt_selects_session_by_default() {
    let mut screen = new_prompt();
    screen.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(screen.selection(), Some(CwdSelection::Session));
}

#[test]
fn cwd_prompt_can_select_current() {
    let mut screen = new_prompt();
    screen.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    screen.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(screen.selection(), Some(CwdSelection::Current));
}

#[test]
fn cwd_prompt_omits_unusable_remembered_current_choice() {
    let mut screen = CwdPromptScreen::new(
        FrameRequester::test_dummy(),
        CwdPromptAction::Resume,
        "/Users/example/current".to_string(),
        "/Users/example/session".to_string(),
        "/Users/example/current".to_string(),
        /*allow_remember_current*/ false,
    );

    screen.handle_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::NONE));
    assert_eq!(screen.selection(), None);
    screen.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(screen.highlighted, CwdSelection::SessionAndRemember);
}

#[test]
fn cwd_prompt_ctrl_c_exits_instead_of_selecting() {
    let mut screen = new_prompt();
    screen.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(screen.selection(), None);
    assert!(screen.is_done());
}

#[tokio::test]
async fn cwd_prompt_remembered_choices_select_and_persist_matching_directory() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let config = ConfigBuilder::default()
        .codex_home(temp_dir.path().to_path_buf())
        .build()
        .await?;
    let current_cwd = Path::new("/Users/example/current");
    let session_cwd = Path::new("/Users/example/session");
    let remembered_current_cwd = Path::new("/Users/example/launched");

    for (key, expected_selection, expected_mode, expected_cwd) in [
        (
            '3',
            CwdSelection::SessionAndRemember,
            "session",
            session_cwd,
        ),
        (
            '4',
            CwdSelection::CurrentAndRemember,
            "current",
            remembered_current_cwd,
        ),
    ] {
        let mut screen = new_prompt();
        screen.handle_key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE));
        let selection = screen.selection().expect("remembered choice is selected");

        assert_eq!(selection, expected_selection);
        assert_eq!(
            selection.selected_cwd(current_cwd, session_cwd, remembered_current_cwd),
            expected_cwd
        );
        assert_eq!(
            persist_remembered_cwd_selection(&LocalSettings::from(&config), selection).await,
            None
        );
        let persisted: toml::Value = toml::from_str(&std::fs::read_to_string(
            temp_dir.path().join("config.toml"),
        )?)?;
        assert_eq!(persisted["tui"]["resume_cwd"].as_str(), Some(expected_mode));
    }

    Ok(())
}

#[tokio::test]
async fn cwd_prompt_persistence_failure_snapshot() -> Result<()> {
    let temp_dir = TempDir::new()?;
    let config = ConfigBuilder::default()
        .codex_home(temp_dir.path().to_path_buf())
        .build()
        .await?;
    let config_path = temp_dir.path().join("config.toml");
    std::fs::create_dir(&config_path)?;

    let error_line = persist_remembered_cwd_selection(
        &LocalSettings::from(&config),
        CwdSelection::CurrentAndRemember,
    )
    .await
    .expect("saving to a directory should fail");
    let mut terminal =
        Terminal::new(VT100Backend::new(/*width*/ 100, /*height*/ 1)).expect("terminal");
    terminal
        .draw(|frame| frame.render_widget(error_line, frame.area()))
        .expect("render persistence error");
    let rendered = terminal.backend().to_string();

    insta::assert_snapshot!("cwd_prompt_persistence_failure", rendered);
    Ok(())
}
