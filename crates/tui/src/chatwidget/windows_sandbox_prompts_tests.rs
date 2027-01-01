use super::*;
use crate::chatwidget::test_support::configured_widget;
use crate::chatwidget::test_support::draw_bottom_pane;

#[tokio::test]
async fn windows_sandbox_setup_and_retry() -> std::io::Result<()> {
    let home = tempfile::tempdir()?;
    let (mut widget, _events) = configured_widget(home.path()).await?;
    let preset = builtin_approval_presets()
        .into_iter()
        .find(|preset| preset.id == "auto")
        .expect("auto preset");
    widget.open_windows_sandbox_enable_prompt(preset.clone(), /*profile_selection*/ None);
    let setup = draw_bottom_pane(&widget.bottom_pane, /*width*/ 88);
    widget.open_windows_sandbox_fallback_prompt(preset, /*profile_selection*/ None);
    let retry = draw_bottom_pane(&widget.bottom_pane, /*width*/ 88);
    insta::assert_snapshot!(format!("{setup}\n\n{retry}"));
    Ok(())
}
