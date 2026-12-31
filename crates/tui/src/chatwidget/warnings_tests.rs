use crate::app_event::AppEvent;
use crate::chatwidget::test_support::configured_widget;
use crate::history_cell::HistoryCell;
use crate::history_cell::StartupWarningsCell;
use crate::keymap::RuntimeKeymap;
use crate::keymap::primary_binding;
use crate::legacy_core::config::ConfigBuilder;
use crate::legacy_core::config::ConfigOverrides;
use codex_app_server_protocol::ConfigWarningNotification;
use codex_app_server_protocol::McpServerStartupFailureReason;
use codex_app_server_protocol::McpServerStartupState;
use codex_app_server_protocol::McpServerStatusUpdatedNotification;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::WarningNotification;
use codex_config::LoaderOverrides;
use pretty_assertions::assert_eq;
use tokio::sync::mpsc::UnboundedReceiver;

fn config_warning(summary: String) -> ServerNotification {
    ServerNotification::ConfigWarning(ConfigWarningNotification {
        summary,
        details: None,
        path: None,
        range: None,
    })
}

fn startup_history(rx: &mut UnboundedReceiver<AppEvent>) -> StartupWarningsCell {
    let mut warnings = StartupWarningsCell::default();
    warnings.transcript_hint = primary_binding(&RuntimeKeymap::defaults().app.open_transcript)
        .map(|binding| binding.display_label());
    while let Ok(event) = rx.try_recv() {
        if let AppEvent::InsertHistoryCell(cell) = event {
            let incoming = cell
                .as_any()
                .downcast_ref::<StartupWarningsCell>()
                .expect("startup warnings should stay together under the header");
            warnings.merge(incoming);
        }
    }
    warnings
}

fn render(warnings: &StartupWarningsCell) -> String {
    warnings
        .display_lines(/*width*/ 80)
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn deletion_bypass_is_shown_once_across_config_and_session_warnings() -> std::io::Result<()> {
    let home = tempfile::tempdir()?;
    let config = ConfigBuilder::default()
        .codex_home(home.path().to_path_buf())
        .loader_overrides(LoaderOverrides::without_managed_config_for_tests())
        .harness_overrides(ConfigOverrides {
            cwd: Some(home.path().to_path_buf()),
            bypass_deletion_approval: Some(true),
            ..Default::default()
        })
        .build()
        .await?;
    let message = config
        .startup_warnings
        .into_iter()
        .find(|warning| warning.contains("--dangerously-bypass-deletion-approval"))
        .expect("deletion bypass warning");
    let (mut widget, mut rx) = configured_widget(home.path()).await?;
    let thread_id = widget.thread_id.take();
    widget.handle_server_notification(config_warning(message.clone()), /*replay_kind*/ None);
    widget.thread_id = thread_id;
    widget.handle_server_notification(
        ServerNotification::Warning(WarningNotification {
            thread_id: thread_id.map(|id| id.to_string()),
            message: message.clone(),
        }),
        /*replay_kind*/ None,
    );
    let warnings = startup_history(&mut rx);
    assert_eq!(warnings.messages, vec![message]);
    insta::assert_snapshot!(render(&warnings), @"⚠ Deletion approval bypass enabled · ctrl + t for details");
    Ok(())
}

#[tokio::test]
async fn bypass_and_config_warnings_do_not_inflate_mcp_failures() -> std::io::Result<()> {
    let home = tempfile::tempdir()?;
    let (mut widget, mut rx) = configured_widget(home.path()).await?;
    widget.transcript.active_cell = None;
    let thread_id = widget.thread_id().map(|id| id.to_string());
    let message = "`--dangerously-bypass-hook-trust` is enabled.".to_string();
    widget.handle_server_notification(
        ServerNotification::Warning(WarningNotification {
            thread_id: thread_id.clone(),
            message: message.clone(),
        }),
        /*replay_kind*/ None,
    );
    widget.handle_server_notification(
        config_warning("Invalid theme".into()),
        /*replay_kind*/ None,
    );
    widget.set_mcp_startup_expected_servers(["search".to_string()]);
    widget.handle_server_notification(
        ServerNotification::McpServerStatusUpdated(McpServerStatusUpdatedNotification {
            thread_id,
            name: "search".into(),
            status: McpServerStartupState::Failed,
            error: Some("Sign in to search".into()),
            failure_reason: Some(McpServerStartupFailureReason::ReauthenticationRequired),
        }),
        /*replay_kind*/ None,
    );
    widget.warning_display_state.startup_complete = true;
    widget.handle_server_notification(config_warning(message), /*replay_kind*/ None);
    let warnings = startup_history(&mut rx);
    insta::assert_snapshot!(render(&warnings), @r"
    ⚠ Hook trust bypass enabled
    ⚠ 1 startup warning
    ⚠ 1 MCP startup issue (1 needs sign-in) · ctrl + t for details
    ");
    Ok(())
}
