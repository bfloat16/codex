use super::apply_rollout_item;
use super::rollout_item_affects_thread_metadata;
use crate::model::ThreadMetadata;
use chrono::DateTime;
use chrono::Utc;
use codex_history::RolloutItem;
use codex_protocol::ThreadId;
use codex_protocol::config_types::ApprovalsReviewer;
use codex_protocol::config_types::CollaborationMode;
use codex_protocol::config_types::ModeKind;
use codex_protocol::config_types::ReasoningSummary;
use codex_protocol::config_types::Settings;
use codex_protocol::items::TurnItem;
use codex_protocol::items::UserMessageItem;
use codex_protocol::models::ContentItem;
use codex_protocol::models::PermissionProfile;
use codex_protocol::models::ResponseItem;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ItemCompletedEvent;
use codex_protocol::protocol::SandboxPolicy;
use codex_protocol::protocol::SessionMeta;
use codex_protocol::protocol::SessionMetaLine;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::ThreadGoal;
use codex_protocol::protocol::ThreadGoalStatus;
use codex_protocol::protocol::ThreadGoalUpdatedEvent;
use codex_protocol::protocol::ThreadHistoryMode;
use codex_protocol::protocol::ThreadSettingsAppliedEvent;
use codex_protocol::protocol::ThreadSettingsSnapshot;
use codex_protocol::protocol::TurnContextItem;
use codex_protocol::protocol::USER_MESSAGE_BEGIN;
use codex_protocol::protocol::UserMessageEvent;
use codex_protocol::user_input::UserInput;

use pretty_assertions::assert_eq;
use std::path::PathBuf;
use uuid::Uuid;

#[test]
fn response_item_user_messages_do_not_set_title_or_first_user_message() {
    let mut metadata = metadata_for_test();
    let item = RolloutItem::ResponseItem(
        ResponseItem::Message {
            id: None,
            role: "user".to_string(),
            content: vec![ContentItem::InputText {
                text: "hello from response item".to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        }
        .into(),
    );

    apply_rollout_item(&mut metadata, &item, "test-provider");

    assert_eq!(metadata.first_user_message, None);
    assert_eq!(metadata.preview, None);
    assert_eq!(metadata.title, "");
}

#[test]
fn event_msg_user_messages_set_title_and_first_user_message() {
    let mut metadata = metadata_for_test();
    let item = RolloutItem::EventMsg(EventMsg::UserMessage(UserMessageEvent {
        client_id: None,
        message: format!("{USER_MESSAGE_BEGIN} actual user request"),
        images: Some(vec![]),
        local_images: vec![],
        text_elements: vec![],
        ..Default::default()
    }));

    apply_rollout_item(&mut metadata, &item, "test-provider");

    assert_eq!(
        metadata.first_user_message.as_deref(),
        Some("actual user request")
    );
    assert_eq!(metadata.preview.as_deref(), Some("actual user request"));
    assert_eq!(metadata.title, "actual user request");
}

#[test]
fn completed_user_message_items_set_title_and_first_user_message() {
    let mut metadata = metadata_for_test();
    let item = RolloutItem::EventMsg(EventMsg::ItemCompleted(ItemCompletedEvent {
        thread_id: ThreadId::default(),
        turn_id: "turn-1".to_string(),
        item: TurnItem::UserMessage(UserMessageItem::new(&[UserInput::Text {
            text: format!("{USER_MESSAGE_BEGIN} actual user request"),
            text_elements: Vec::new(),
        }])),
        started_at_ms: Some(0),
        completed_at_ms: 0,
    }));

    apply_rollout_item(&mut metadata, &item, "test-provider");

    assert_eq!(
        metadata.first_user_message.as_deref(),
        Some("actual user request")
    );
    assert_eq!(metadata.preview.as_deref(), Some("actual user request"));
    assert_eq!(metadata.title, "actual user request");
}

#[test]
fn event_msg_image_only_user_message_sets_image_placeholder_preview() {
    let mut metadata = metadata_for_test();
    let item = RolloutItem::EventMsg(EventMsg::UserMessage(UserMessageEvent {
        client_id: None,
        message: String::new(),
        images: Some(vec!["https://example.com/image.png".to_string()]),
        local_images: vec![],
        text_elements: vec![],
        ..Default::default()
    }));

    apply_rollout_item(&mut metadata, &item, "test-provider");

    assert_eq!(metadata.first_user_message.as_deref(), Some("[Image]"));
    assert_eq!(metadata.preview.as_deref(), Some("[Image]"));
    assert_eq!(metadata.title, "");
}

#[test]
fn event_msg_audio_only_user_message_sets_audio_placeholder_preview() {
    let mut metadata = metadata_for_test();
    let item = RolloutItem::EventMsg(EventMsg::UserMessage(UserMessageEvent {
        client_id: None,
        message: String::new(),
        images: None,
        local_images: vec![],
        audio: Some(vec!["https://example.com/audio.mp3".to_string()]),
        local_audio: vec![],
        text_elements: vec![],
        ..Default::default()
    }));

    apply_rollout_item(&mut metadata, &item, "test-provider");

    assert_eq!(metadata.first_user_message.as_deref(), Some("[Audio]"));
    assert_eq!(metadata.preview.as_deref(), Some("[Audio]"));
    assert_eq!(metadata.title, "");
}

#[test]
fn event_msg_blank_user_message_without_images_keeps_first_user_message_empty() {
    let mut metadata = metadata_for_test();
    let item = RolloutItem::EventMsg(EventMsg::UserMessage(UserMessageEvent {
        client_id: None,
        message: "   ".to_string(),
        images: Some(vec![]),
        local_images: vec![],
        text_elements: vec![],
        ..Default::default()
    }));

    apply_rollout_item(&mut metadata, &item, "test-provider");

    assert_eq!(metadata.first_user_message, None);
    assert_eq!(metadata.preview, None);
    assert_eq!(metadata.title, "");
}

#[test]
fn event_msg_thread_goal_sets_preview_only_and_later_user_sets_message_title() {
    let mut metadata = metadata_for_test();
    let goal_item = RolloutItem::EventMsg(EventMsg::ThreadGoalUpdated(ThreadGoalUpdatedEvent {
        thread_id: metadata.id,
        turn_id: None,
        goal: ThreadGoal {
            thread_id: metadata.id,
            objective: "optimize the benchmark".to_string(),
            status: ThreadGoalStatus::Active,
            token_budget: None,
            tokens_used: 0,
            time_used_seconds: 0,
            created_at: 1,
            updated_at: 1,
        },
    }));

    apply_rollout_item(&mut metadata, &goal_item, "test-provider");

    assert_eq!(metadata.preview.as_deref(), Some("optimize the benchmark"));
    assert_eq!(metadata.first_user_message, None);
    assert_eq!(metadata.title, "");

    let user_item = RolloutItem::EventMsg(EventMsg::UserMessage(UserMessageEvent {
        client_id: None,
        message: format!("{USER_MESSAGE_BEGIN} next normal prompt"),
        images: Some(vec![]),
        local_images: vec![],
        text_elements: vec![],
        ..Default::default()
    }));

    apply_rollout_item(&mut metadata, &user_item, "test-provider");

    assert_eq!(metadata.preview.as_deref(), Some("optimize the benchmark"));
    assert_eq!(
        metadata.first_user_message.as_deref(),
        Some("next normal prompt")
    );
    assert_eq!(metadata.title, "next normal prompt");
}

#[test]
fn turn_context_does_not_override_session_cwd() {
    let mut metadata = metadata_for_test();
    metadata.cwd = PathBuf::new();
    let thread_id = metadata.id;

    apply_rollout_item(
        &mut metadata,
        &RolloutItem::SessionMeta(SessionMetaLine {
            meta: SessionMeta {
                session_id: thread_id.into(),
                id: thread_id,
                forked_from_id: Some(
                    ThreadId::from_string(&Uuid::now_v7().to_string()).expect("thread id"),
                ),
                forked_from_ordinal_exclusive: None,
                parent_thread_id: None,
                timestamp: "2026-02-26T00:00:00.000Z".to_string(),
                cwd: PathBuf::from("/child/worktree"),
                originator: "codex_cli_rs".to_string(),
                cli_version: "0.0.0".to_string(),
                source: SessionSource::Cli,
                thread_source: None,
                agent_path: None,
                agent_nickname: None,
                agent_role: None,
                model_provider: Some("openai".to_string()),
                base_instructions: None,
                dynamic_tools: None,
                selected_capability_roots: Vec::new(),
                memory_mode: None,
                history_mode: Default::default(),
                history_base: None,
                subagent_history_start_ordinal: None,
                multi_agent_version: None,
                context_window: None,
            },
            git: None,
        }),
        "test-provider",
    );
    apply_rollout_item(
        &mut metadata,
        &RolloutItem::TurnContext(TurnContextItem {
            turn_id: Some("turn-1".to_string()),
            root_turn_id: None,
            cwd: serde_json::from_value(serde_json::json!(
                std::env::current_dir()
                    .expect("current directory")
                    .join("parent/workspace")
            ))
            .expect("absolute parent cwd"),
            workspace_roots: None,
            current_date: None,
            timezone: None,
            approval_policy: AskForApproval::Never,
            approvals_reviewer: None,
            sandbox_policy: SandboxPolicy::DangerFullAccess,
            permission_profile: None,
            active_permission_profile: None,
            network: None,
            file_system_sandbox_policy: None,
            model: "gpt-5".to_string(),
            comp_hash: None,
            personality: None,
            collaboration_mode: None,
            multi_agent_version: None,
            multi_agent_mode: None,
            realtime_active: None,
            cyber_access_program: None,
            effort: None,
            summary: codex_protocol::config_types::ReasoningSummary::Auto,
        }),
        "test-provider",
    );

    assert_eq!(metadata.cwd, PathBuf::from("/child/worktree"));
    let permission_profile: PermissionProfile = PermissionProfile::Disabled;
    assert_eq!(
        metadata.sandbox_policy,
        serde_json::to_string(&permission_profile).expect("serialize permission profile")
    );
    assert_eq!(metadata.approval_mode, "never");
}

#[test]
fn turn_context_sets_permission_profile_metadata() {
    let mut metadata = metadata_for_test();
    let permission_profile = PermissionProfile::workspace_write();

    apply_rollout_item(
        &mut metadata,
        &RolloutItem::TurnContext(TurnContextItem {
            turn_id: Some("turn-1".to_string()),
            root_turn_id: None,
            cwd: serde_json::from_value(serde_json::json!(
                std::env::current_dir()
                    .expect("current directory")
                    .join("workspace")
            ))
            .expect("absolute workspace cwd"),
            workspace_roots: None,
            current_date: None,
            timezone: None,
            approval_policy: AskForApproval::OnRequest,
            approvals_reviewer: None,
            sandbox_policy: SandboxPolicy::DangerFullAccess,
            permission_profile: Some(permission_profile.clone()),
            active_permission_profile: None,
            network: None,
            file_system_sandbox_policy: None,
            model: "gpt-5".to_string(),
            comp_hash: None,
            personality: None,
            collaboration_mode: None,
            multi_agent_version: None,
            multi_agent_mode: None,
            realtime_active: None,
            cyber_access_program: None,
            effort: None,
            summary: codex_protocol::config_types::ReasoningSummary::Auto,
        }),
        "test-provider",
    );

    assert_eq!(
        metadata.sandbox_policy,
        serde_json::to_string(&permission_profile).expect("serialize permission profile")
    );
}

#[test]
fn turn_context_sets_cwd_when_session_cwd_missing() {
    let mut metadata = metadata_for_test();
    metadata.cwd = PathBuf::new();
    let fallback_cwd = std::env::current_dir()
        .expect("current directory")
        .join("fallback/workspace");

    apply_rollout_item(
        &mut metadata,
        &RolloutItem::TurnContext(TurnContextItem {
            turn_id: Some("turn-1".to_string()),
            root_turn_id: None,
            cwd: serde_json::from_value(serde_json::json!(&fallback_cwd))
                .expect("absolute fallback cwd"),
            workspace_roots: None,
            current_date: None,
            timezone: None,
            approval_policy: AskForApproval::OnRequest,
            approvals_reviewer: None,
            sandbox_policy: SandboxPolicy::new_read_only_policy(),
            permission_profile: None,
            active_permission_profile: None,
            network: None,
            file_system_sandbox_policy: None,
            model: "gpt-5".to_string(),
            comp_hash: None,
            personality: None,
            collaboration_mode: None,
            multi_agent_version: None,
            multi_agent_mode: None,
            realtime_active: None,
            cyber_access_program: None,
            effort: Some(ReasoningEffort::High),
            summary: codex_protocol::config_types::ReasoningSummary::Auto,
        }),
        "test-provider",
    );

    assert_eq!(metadata.cwd, fallback_cwd);
}

#[test]
fn turn_context_sets_model_and_reasoning_effort() {
    let mut metadata = metadata_for_test();

    apply_rollout_item(
        &mut metadata,
        &RolloutItem::TurnContext(TurnContextItem {
            turn_id: Some("turn-1".to_string()),
            root_turn_id: None,
            cwd: serde_json::from_value(serde_json::json!(
                std::env::current_dir()
                    .expect("current directory")
                    .join("fallback/workspace")
            ))
            .expect("absolute fallback cwd"),
            workspace_roots: None,
            current_date: None,
            timezone: None,
            approval_policy: AskForApproval::OnRequest,
            approvals_reviewer: None,
            sandbox_policy: SandboxPolicy::new_read_only_policy(),
            permission_profile: None,
            active_permission_profile: None,
            network: None,
            file_system_sandbox_policy: None,
            model: "gpt-5".to_string(),
            comp_hash: None,
            personality: None,
            collaboration_mode: None,
            multi_agent_version: None,
            multi_agent_mode: None,
            realtime_active: None,
            cyber_access_program: None,
            effort: Some(ReasoningEffort::High),
            summary: codex_protocol::config_types::ReasoningSummary::Auto,
        }),
        "test-provider",
    );

    assert_eq!(metadata.model.as_deref(), Some("gpt-5"));
    assert_eq!(metadata.reasoning_effort, Some(ReasoningEffort::High));
}

#[test]
fn thread_settings_applied_updates_resume_metadata() {
    let mut metadata = metadata_for_test();
    let permission_profile = PermissionProfile::workspace_write();
    let cwd = std::env::current_dir()
        .expect("current directory")
        .join("updated/workspace");
    let item = RolloutItem::EventMsg(EventMsg::ThreadSettingsApplied(
        ThreadSettingsAppliedEvent {
            thread_id: None,
            thread_settings: ThreadSettingsSnapshot {
                model: "gpt-5.2-codex".to_string(),
                model_provider_id: "updated-provider".to_string(),
                service_tier: None,
                approval_policy: AskForApproval::Never,
                approvals_reviewer: ApprovalsReviewer::User,
                permission_profile: permission_profile.clone(),
                active_permission_profile: None,
                cwd: cwd.clone().try_into().expect("absolute settings cwd"),
                reasoning_effort: Some(ReasoningEffort::Ultra),
                reasoning_summary: Some(ReasoningSummary::Auto),
                personality: None,
                collaboration_mode: CollaborationMode {
                    mode: ModeKind::Default,
                    settings: Settings {
                        model: "gpt-5.2-codex".to_string(),
                        reasoning_effort: Some(ReasoningEffort::Ultra),
                        developer_instructions: None,
                    },
                },
            },
        },
    ));

    assert!(rollout_item_affects_thread_metadata(&item));
    apply_rollout_item(&mut metadata, &item, "test-provider");

    assert_eq!(metadata.model.as_deref(), Some("gpt-5.2-codex"));
    assert_eq!(metadata.model_provider, "updated-provider");
    assert_eq!(metadata.reasoning_effort, Some(ReasoningEffort::Ultra));
    assert_eq!(metadata.cwd, cwd);
    assert_eq!(metadata.approval_mode, "never");
    assert_eq!(
        metadata.sandbox_policy,
        serde_json::to_string(&permission_profile).expect("permission profile should serialize")
    );
}

#[test]
fn session_meta_does_not_set_model_or_reasoning_effort() {
    let mut metadata = metadata_for_test();
    metadata.history_mode = ThreadHistoryMode::Paginated;
    let thread_id = metadata.id;

    apply_rollout_item(
        &mut metadata,
        &RolloutItem::SessionMeta(SessionMetaLine {
            meta: SessionMeta {
                session_id: thread_id.into(),
                id: thread_id,
                forked_from_id: None,
                forked_from_ordinal_exclusive: None,
                parent_thread_id: None,
                timestamp: "2026-02-26T00:00:00.000Z".to_string(),
                cwd: PathBuf::from("/workspace"),
                originator: "codex_cli_rs".to_string(),
                cli_version: "0.0.0".to_string(),
                source: SessionSource::Cli,
                thread_source: None,
                agent_path: None,
                agent_nickname: None,
                agent_role: None,
                model_provider: Some("openai".to_string()),
                base_instructions: None,
                dynamic_tools: None,
                selected_capability_roots: Vec::new(),
                memory_mode: None,
                history_mode: ThreadHistoryMode::Legacy,
                history_base: None,
                subagent_history_start_ordinal: None,
                multi_agent_version: None,
                context_window: None,
            },
            git: None,
        }),
        "test-provider",
    );

    assert_eq!(metadata.model, None);
    assert_eq!(metadata.reasoning_effort, None);
    assert_eq!(metadata.history_mode, ThreadHistoryMode::Paginated);
}

fn metadata_for_test() -> ThreadMetadata {
    let id = ThreadId::from_string(&Uuid::from_u128(42).to_string()).expect("thread id");
    let created_at = DateTime::<Utc>::from_timestamp(1_735_689_600, 0).expect("timestamp");
    ThreadMetadata {
        originator: None,
        id,
        rollout_path: PathBuf::from("/tmp/a.jsonl"),
        created_at,
        updated_at: created_at,
        recency_at: created_at,
        source: "cli".to_string(),
        history_mode: Default::default(),
        thread_source: None,
        agent_path: None,
        agent_nickname: None,
        agent_role: None,
        model_provider: "openai".to_string(),
        model: None,
        reasoning_effort: None,
        cwd: PathBuf::from("/tmp"),
        cli_version: "0.0.0".to_string(),
        title: String::new(),
        name: None,
        preview: None,
        sandbox_policy: "read-only".to_string(),
        approval_mode: "on-request".to_string(),
        tokens_used: 1,
        first_user_message: None,
        archived_at: None,
        section: None,
        section_position: None,
        section_entered_at: None,
        project_id: None,
        daybreak_enabled: None,
        git_sha: None,
        git_branch: None,
        git_origin_url: None,
    }
}

#[test]
fn diff_fields_detects_changes() {
    let mut base = metadata_for_test();
    base.id = ThreadId::from_string(&Uuid::now_v7().to_string()).expect("thread id");
    base.title = "hello".to_string();
    let mut other = base.clone();
    other.tokens_used = 2;
    other.title = "world".to_string();
    let diffs = base.diff_fields(&other);
    assert_eq!(diffs, vec!["title", "tokens_used"]);
}
