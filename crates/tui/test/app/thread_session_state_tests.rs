use super::*;
use crate::app::side::SideThreadState;
use crate::app::test_support::make_test_app;
use crate::app::thread_events::ThreadEventChannel;
use crate::legacy_core::config::PermissionProfileSnapshot;
use crate::test_support::PathBufExt;
use crate::test_support::test_path_buf;
use codex_app_server_protocol::AskForApproval;
use codex_config::types::ApprovalsReviewer;
use codex_protocol::config_types::ServiceTier;
use codex_protocol::models::BUILT_IN_PERMISSION_PROFILE_WORKSPACE;
use codex_protocol::models::ManagedFileSystemPermissions;
use codex_protocol::models::PermissionProfile;
use codex_protocol::permissions::FileSystemAccessMode;
use codex_protocol::permissions::FileSystemPath;
use codex_protocol::permissions::FileSystemSandboxEntry;
use codex_protocol::permissions::FileSystemSpecialPath;
use codex_protocol::permissions::NetworkSandboxPolicy;
use pretty_assertions::assert_eq;
use std::path::PathBuf;

fn test_thread_session(thread_id: ThreadId, cwd: PathBuf) -> ThreadSessionState {
    ThreadSessionState {
        thread_id,
        forked_from_id: None,
        fork_parent_title: None,
        thread_name: None,
        model: "gpt-test".to_string(),
        model_provider_id: "test-provider".to_string(),
        service_tier: None,
        approval_policy: AskForApproval::Never,
        approvals_reviewer: ApprovalsReviewer::User,
        permission_profile: PermissionProfile::read_only(),
        active_permission_profile: None,
        cwd: cwd.abs(),
        runtime_workspace_roots: vec![cwd.abs()],
        instruction_source_paths: Vec::new(),
        reasoning_effort: None,
        collaboration_mode: None,
        personality: None,
        message_history: None,
        network_proxy: None,
        rollout_path: Some(PathBuf::new()),
    }
}

#[tokio::test]
async fn permission_settings_sync_updates_active_snapshot_without_rewriting_side_thread() {
    let mut app = make_test_app().await;
    let main_thread_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000401").expect("valid thread");
    let side_thread_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000402").expect("valid thread");
    let main_session = test_thread_session(main_thread_id, test_path_buf("/tmp/main"));
    let side_session = ThreadSessionState {
        approval_policy: AskForApproval::OnRequest,
        permission_profile: PermissionProfile::workspace_write(),
        ..test_thread_session(side_thread_id, test_path_buf("/tmp/side"))
    };

    app.primary_thread_id = Some(main_thread_id);
    app.active_thread_id = Some(main_thread_id);
    app.primary_session_configured = Some(main_session.clone());
    app.thread_event_channels.insert(
        main_thread_id,
        ThreadEventChannel::new_with_session(/*capacity*/ 4, main_session.clone(), Vec::new()),
    );
    app.thread_event_channels.insert(
        side_thread_id,
        ThreadEventChannel::new_with_session(/*capacity*/ 4, side_session.clone(), Vec::new()),
    );
    app.side_threads
        .insert(side_thread_id, SideThreadState::new(main_thread_id));
    app.config.permissions.approval_policy =
        codex_config::Constrained::allow_any(AskForApproval::OnRequest.to_core());
    app.config.approvals_reviewer = ApprovalsReviewer::AutoReview;
    let expected_permission_profile = PermissionProfile::workspace_write();
    let expected_active_permission_profile =
        ActivePermissionProfile::new(BUILT_IN_PERMISSION_PROFILE_WORKSPACE);
    app.chat_widget.handle_thread_session(main_session.clone());
    app.chat_widget
        .set_permission_profile_from_session_snapshot(PermissionProfileSnapshot::active(
            expected_permission_profile.clone(),
            expected_active_permission_profile.clone(),
        ))
        .expect("set widget permission profile");
    app.config
        .permissions
        .set_permission_profile(expected_permission_profile.clone())
        .expect("set permission profile");

    app.sync_active_thread_permission_settings_to_cached_session()
        .await;

    let expected_main_session = ThreadSessionState {
        approval_policy: AskForApproval::OnRequest,
        approvals_reviewer: ApprovalsReviewer::AutoReview,
        permission_profile: expected_permission_profile,
        active_permission_profile: Some(expected_active_permission_profile),
        ..main_session
    };
    assert_eq!(
        app.primary_session_configured,
        Some(expected_main_session.clone())
    );

    let main_store_session = app
        .thread_event_channels
        .get(&main_thread_id)
        .expect("main thread channel")
        .store
        .lock()
        .await
        .session
        .clone();
    assert_eq!(main_store_session, Some(expected_main_session));

    let side_store_session = app
        .thread_event_channels
        .get(&side_thread_id)
        .expect("side thread channel")
        .store
        .lock()
        .await
        .session
        .clone();
    assert_eq!(side_store_session, Some(side_session));
}

#[tokio::test]
async fn permission_settings_sync_preserves_active_profile_only_rules() {
    let mut app = make_test_app().await;
    let thread_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000403").expect("valid thread");
    let profile: PermissionProfile = PermissionProfile::Managed {
        network: NetworkSandboxPolicy::Restricted,
        file_system: ManagedFileSystemPermissions::Restricted {
            entries: vec![
                FileSystemSandboxEntry {
                    path: FileSystemPath::Special {
                        value: FileSystemSpecialPath::Root,
                    },
                    access: FileSystemAccessMode::Read,
                    missing_path_behavior: None,
                },
                FileSystemSandboxEntry {
                    path: FileSystemPath::GlobPattern {
                        pattern: "**/.env".to_string(),
                    },
                    access: FileSystemAccessMode::Deny,
                    missing_path_behavior: None,
                },
            ],
            glob_scan_max_depth: None,
        },
    };
    let session = ThreadSessionState {
        permission_profile: profile.clone(),
        ..test_thread_session(thread_id, test_path_buf("/tmp/main"))
    };

    app.primary_thread_id = Some(thread_id);
    app.active_thread_id = Some(thread_id);
    app.primary_session_configured = Some(session.clone());
    app.thread_event_channels.insert(
        thread_id,
        ThreadEventChannel::new_with_session(/*capacity*/ 4, session.clone(), Vec::new()),
    );
    app.chat_widget.handle_thread_session(session.clone());
    app.config.permissions.approval_policy =
        codex_config::Constrained::allow_any(AskForApproval::OnRequest.to_core());

    app.sync_active_thread_permission_settings_to_cached_session()
        .await;

    let expected_session = ThreadSessionState {
        approval_policy: AskForApproval::OnRequest,
        permission_profile: profile,
        ..session
    };
    assert_eq!(
        app.primary_session_configured,
        Some(expected_session.clone())
    );

    let store_session = app
        .thread_event_channels
        .get(&thread_id)
        .expect("thread channel")
        .store
        .lock()
        .await
        .session
        .clone();
    assert_eq!(store_session, Some(expected_session));
}

#[tokio::test]
async fn service_tier_sync_updates_active_cached_session() {
    let mut app = make_test_app().await;
    let thread_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000406").expect("valid thread");
    let session = ThreadSessionState {
        service_tier: Some(ServiceTier::Fast.request_value().to_string()),
        ..test_thread_session(thread_id, test_path_buf("/tmp/main"))
    };

    app.primary_thread_id = Some(thread_id);
    app.active_thread_id = Some(thread_id);
    app.primary_session_configured = Some(session.clone());
    app.thread_event_channels.insert(
        thread_id,
        ThreadEventChannel::new_with_session(/*capacity*/ 4, session.clone(), Vec::new()),
    );
    app.chat_widget.handle_thread_session(session);
    app.chat_widget.set_service_tier(/*service_tier*/ None);

    app.sync_active_thread_service_tier_to_cached_session()
        .await;

    let expected_session = ThreadSessionState {
        service_tier: None,
        ..test_thread_session(thread_id, test_path_buf("/tmp/main"))
    };
    assert_eq!(
        app.primary_session_configured,
        Some(expected_session.clone())
    );

    let store_session = app
        .thread_event_channels
        .get(&thread_id)
        .expect("thread channel")
        .store
        .lock()
        .await
        .session
        .clone();
    assert_eq!(store_session, Some(expected_session));
}

#[tokio::test]
async fn thread_read_fallback_uses_active_permission_settings() {
    let mut app = make_test_app().await;
    let primary_thread_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000404").expect("valid thread");
    let read_thread_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000405").expect("valid thread");
    let primary_session = ThreadSessionState {
        permission_profile: PermissionProfile::workspace_write(),
        ..test_thread_session(primary_thread_id, test_path_buf("/tmp/primary"))
    };
    let read_thread = Thread {
        originator: None,
        environments: None,
        id: read_thread_id.to_string(),
        extra: None,
        session_id: read_thread_id.to_string(),
        forked_from_id: None,
        parent_thread_id: None,
        preview: "read thread".to_string(),
        ephemeral: false,
        section: None,
        section_entered_at: None,
        project_id: None,
        daybreak_enabled: None,
        history_mode: Default::default(),
        model_provider: "read-provider".to_string(),
        model: None,
        reasoning_effort: None,
        created_at: 1,
        updated_at: 2,
        recency_at: Some(2),
        status: codex_app_server_protocol::ThreadStatus::Idle,
        path: None,
        cwd: test_path_buf("/tmp/read").abs(),
        cli_version: "0.0.0".to_string(),
        source: codex_app_server_protocol::SessionSource::Unknown,
        can_accept_direct_input: None,
        thread_source: None,
        agent_nickname: None,
        agent_role: None,
        git_info: None,
        name: Some("read thread".to_string()),
        turns: Vec::new(),
    };

    app.primary_session_configured = Some(primary_session.clone());
    app.chat_widget.handle_thread_session(primary_session);

    let session = app
        .session_state_for_thread_read(read_thread_id, &read_thread)
        .await;

    let expected_permission_profile = app
        .chat_widget
        .config_ref()
        .permissions
        .permission_profile()
        .clone();
    assert_eq!(session.permission_profile, expected_permission_profile);
    assert_ne!(
        session.permission_profile,
        app.config.permissions.permission_profile().clone(),
        "thread/read fallback must use the active widget permissions rather than stale app \
         config defaults"
    );
}
