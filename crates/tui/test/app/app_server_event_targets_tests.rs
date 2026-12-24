use super::ServerNotificationThreadTarget;
use super::server_notification_thread_target;
use crate::test_support::PathBufExt;
use crate::test_support::test_path_buf;
use codex_app_server_protocol::GuardianWarningNotification;
use codex_app_server_protocol::McpServerStartupState;
use codex_app_server_protocol::McpServerStatusUpdatedNotification;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ThreadSettings;
use codex_app_server_protocol::ThreadSettingsUpdatedNotification;
use codex_app_server_protocol::WarningNotification;
use codex_protocol::ThreadId;
use codex_protocol::config_types::CollaborationMode;
use codex_protocol::config_types::ModeKind;
use codex_protocol::config_types::Settings;
use codex_protocol::openai_models::ReasoningEffort;
use pretty_assertions::assert_eq;

fn test_thread_settings() -> ThreadSettings {
    ThreadSettings {
        cwd: test_path_buf("/tmp/thread-settings").abs(),
        approval_policy: codex_app_server_protocol::AskForApproval::Never,
        approvals_reviewer: codex_app_server_protocol::ApprovalsReviewer::User,
        sandbox_policy: codex_app_server_protocol::SandboxPolicy::ReadOnly {
            network_access: false,
        },
        active_permission_profile: None,
        model: "gpt-5.4".to_string(),
        model_provider: "openai".to_string(),
        service_tier: None,
        effort: Some(ReasoningEffort::High),
        summary: None,
        collaboration_mode: CollaborationMode {
            mode: ModeKind::Default,
            settings: Settings {
                model: "gpt-5.4".to_string(),
                reasoning_effort: Some(ReasoningEffort::High),
                developer_instructions: None,
            },
        },
        multi_agent_mode: Default::default(),
        personality: None,
    }
}

#[test]
fn warning_notifications_without_threads_are_global() {
    let notification = ServerNotification::Warning(WarningNotification {
        thread_id: None,
        message: "warning".to_string(),
    });

    let target = server_notification_thread_target(&notification);

    assert_eq!(target, ServerNotificationThreadTarget::Global);
}

#[test]
fn warning_notifications_route_to_threads_when_thread_id_is_present() {
    let thread_id = ThreadId::new();
    let notification = ServerNotification::Warning(WarningNotification {
        thread_id: Some(thread_id.to_string()),
        message: "warning".to_string(),
    });

    let target = server_notification_thread_target(&notification);

    assert_eq!(target, ServerNotificationThreadTarget::Thread(thread_id));
}

#[test]
fn guardian_warning_notifications_route_to_threads() {
    let thread_id = ThreadId::new();
    let notification = ServerNotification::GuardianWarning(GuardianWarningNotification {
        thread_id: thread_id.to_string(),
        message: "warning".to_string(),
    });

    let target = server_notification_thread_target(&notification);

    assert_eq!(target, ServerNotificationThreadTarget::Thread(thread_id));
}

#[test]
fn mcp_startup_notifications_route_to_threads() {
    let thread_id = ThreadId::new();
    let notification =
        ServerNotification::McpServerStatusUpdated(McpServerStatusUpdatedNotification {
            thread_id: Some(thread_id.to_string()),
            name: "sentry".to_string(),
            status: McpServerStartupState::Failed,
            error: Some("sentry is not logged in".to_string()),
            failure_reason: None,
        });

    let target = server_notification_thread_target(&notification);

    assert_eq!(target, ServerNotificationThreadTarget::Thread(thread_id));
}

#[test]
fn mcp_startup_notifications_without_threads_are_app_scoped() {
    let notification =
        ServerNotification::McpServerStatusUpdated(McpServerStatusUpdatedNotification {
            thread_id: None,
            name: "sentry".to_string(),
            status: McpServerStartupState::Failed,
            error: Some("sentry is not logged in".to_string()),
            failure_reason: None,
        });

    let target = server_notification_thread_target(&notification);

    assert_eq!(target, ServerNotificationThreadTarget::AppScoped);
}

#[test]
fn thread_settings_updated_notifications_route_to_threads() {
    let thread_id = ThreadId::new();
    let notification =
        ServerNotification::ThreadSettingsUpdated(ThreadSettingsUpdatedNotification {
            thread_id: thread_id.to_string(),
            thread_settings: test_thread_settings(),
        });

    let target = server_notification_thread_target(&notification);

    assert_eq!(target, ServerNotificationThreadTarget::Thread(thread_id));
}
