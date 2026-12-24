use std::sync::Arc;

use codex_protocol::config_types::ApprovalsReviewer;
use codex_protocol::config_types::CollaborationMode;
use codex_protocol::config_types::ModeKind;
use codex_protocol::config_types::ReasoningSummary;
use codex_protocol::config_types::Settings;
use codex_protocol::items::UserMessageItem;
use codex_protocol::models::PermissionProfile;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::ItemCompletedEvent;
use codex_protocol::protocol::SessionMeta;
use codex_protocol::protocol::SessionMetaLine;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::ThreadGoal;
use codex_protocol::protocol::ThreadGoalStatus;
use codex_protocol::protocol::ThreadGoalUpdatedEvent;
use codex_protocol::protocol::ThreadSettingsAppliedEvent;
use codex_protocol::protocol::ThreadSettingsSnapshot;
use codex_protocol::protocol::TurnStartedEvent;
use codex_protocol::protocol::UserMessageEvent;
use codex_protocol::user_input::UserInput;
use codex_rollout::CompactedItem;
use pretty_assertions::assert_eq;

use super::*;
use crate::CreateThreadParams;
use crate::ThreadPersistenceMetadata;

#[tokio::test]
async fn create_metadata_records_originator_without_project() {
    let thread_id = ThreadId::new();
    let sync = ThreadMetadataSync::for_create(&CreateThreadParams {
        session_id: thread_id.into(),
        thread_id,
        extra_config: None,
        forked_from_id: None,
        parent_thread_id: None,
        source: SessionSource::Exec,
        thread_source: None,
        originator: "test_originator".to_string(),
        base_instructions: codex_protocol::models::BaseInstructions::default(),
        dynamic_tools: Vec::new(),
        selected_capability_roots: Vec::new(),
        multi_agent_version: None,
        history_mode: ThreadHistoryMode::Legacy,
        history_base: None,
        subagent_history_start_ordinal: None,
        initial_window_id: uuid::Uuid::now_v7().to_string(),
        metadata: ThreadPersistenceMetadata {
            cwd: None,
            model_provider: "test-provider".to_string(),
            memory_mode: ThreadMemoryMode::Enabled,
        },
    })
    .await;

    let update = sync.take_pending_update().expect("pending metadata update");
    assert_eq!(
        (update.patch.project_id, update.patch.originator.as_deref()),
        (None, Some("test_originator")),
    );
}

#[test]
fn resume_history_keeps_derived_metadata_pending_until_applied() {
    let thread_id = ThreadId::new();
    let mut sync = resume_sync(
        thread_id,
        vec![
            RolloutItem::SessionMeta(session_meta(thread_id)),
            RolloutItem::EventMsg(EventMsg::UserMessage(user_message("hello metadata"))),
        ],
    );

    let update = sync.take_pending_update().expect("pending metadata update");
    assert_eq!(
        update
            .patch
            .created_at
            .expect("created_at should come from session metadata")
            .to_rfc3339(),
        "2025-01-03T12:00:00+00:00"
    );
    assert_eq!(update.patch.preview.as_deref(), Some("hello metadata"));
    assert_eq!(update.patch.originator.as_deref(), Some("test_originator"));
    assert_eq!(update.patch.title.as_deref(), Some("hello metadata"));
    assert_eq!(
        update.patch.first_user_message.as_deref(),
        Some("hello metadata")
    );
    assert_eq!(update.patch.updated_at, None);
    assert!(
        sync.take_pending_update().is_some(),
        "taking the pending update should not drop retry state"
    );

    sync.mark_pending_update_applied(&update);
    assert!(sync.take_pending_update().is_none());
}

#[test]
fn goal_update_sets_preview_without_overriding_existing_preview() {
    let thread_id = ThreadId::new();
    let sync = resume_sync(
        thread_id,
        vec![
            RolloutItem::EventMsg(EventMsg::ThreadGoalUpdated(goal_update(
                thread_id,
                "ship the refactor",
            ))),
            RolloutItem::EventMsg(EventMsg::UserMessage(user_message("first user text"))),
        ],
    );

    let update = sync.take_pending_update().expect("pending metadata update");
    assert_eq!(update.patch.preview.as_deref(), Some("ship the refactor"));
    assert_eq!(update.patch.title.as_deref(), Some("first user text"));
    assert_eq!(
        update.patch.first_user_message.as_deref(),
        Some("first user text")
    );
}

#[test]
fn later_user_messages_do_not_emit_existing_preview_fields() {
    let thread_id = ThreadId::new();
    let mut sync = resume_sync(
        thread_id,
        vec![RolloutItem::EventMsg(EventMsg::UserMessage(user_message(
            "first user text",
        )))],
    );
    let pending = sync.take_pending_update().expect("pending resume metadata");
    sync.mark_pending_update_applied(&pending);

    let update = sync
        .observe_appended_items(&[RolloutItem::EventMsg(EventMsg::UserMessage(user_message(
            "later user text",
        )))])
        .expect("updated_at touch");

    assert_eq!(update.patch.preview, None);
    assert_eq!(update.patch.title, None);
    assert_eq!(update.patch.first_user_message, None);
    assert!(update.patch.updated_at.is_some());
}

#[test]
fn completed_user_message_items_emit_metadata_fields() {
    let thread_id = ThreadId::new();
    let mut sync = resume_sync(thread_id, Vec::new());
    let update = sync
        .observe_appended_items(&[RolloutItem::EventMsg(EventMsg::ItemCompleted(
            ItemCompletedEvent {
                thread_id,
                turn_id: "turn-1".to_string(),
                item: TurnItem::UserMessage(UserMessageItem::new(&[UserInput::Text {
                    text: "first user text".to_string(),
                    text_elements: Vec::new(),
                }])),
                started_at_ms: Some(0),
                completed_at_ms: 0,
            },
        ))])
        .expect("completed user message metadata update");

    assert_eq!(update.patch.preview.as_deref(), Some("first user text"));
    assert_eq!(update.patch.title.as_deref(), Some("first user text"));
    assert_eq!(
        update.patch.first_user_message.as_deref(),
        Some("first user text")
    );
}

#[test]
fn metadata_irrelevant_items_coalesce_updated_at_touches() {
    let thread_id = ThreadId::new();
    let mut sync = resume_sync(thread_id, Vec::new());
    let item = RolloutItem::Compacted(CompactedItem {
        message: "compacted".to_string(),
        replacement_history: None,
        retained_context: None,
        guardian_history: None,
        mcp_resource_origins: None,
        window_number: None,
        first_window_id: None,
        previous_window_id: None,
        window_id: None,
        compaction_response_id: None,
        latest_token_usage_record: None,
    });

    let first = sync
        .observe_appended_items(std::slice::from_ref(&item))
        .expect("first touch should apply immediately");
    assert!(first.patch.updated_at.is_some());
    sync.mark_pending_update_applied(&first);

    assert!(
        sync.observe_appended_items(std::slice::from_ref(&item))
            .is_none(),
        "second touch inside the coalescing window should wait for a barrier"
    );
    assert!(
        sync.take_pending_update().is_some(),
        "coalesced touches still flush at the next barrier"
    );
}

#[test]
fn turn_start_advances_recency_at_without_changing_updated_at_behavior() {
    let thread_id = ThreadId::new();
    let mut sync = resume_sync(thread_id, Vec::new());

    let update = sync
        .observe_appended_items(&[RolloutItem::EventMsg(EventMsg::TurnStarted(
            TurnStartedEvent {
                turn_id: "turn-1".to_string(),
                trace_id: None,
                started_at: None,
                model_context_window: None,
                collaboration_mode_kind: Default::default(),
            },
        ))])
        .expect("turn start metadata update");

    assert!(update.patch.updated_at.is_some());
    assert!(update.patch.advance_recency_at.is_some());
}

#[test]
fn thread_settings_applied_updates_live_metadata() {
    let thread_id = ThreadId::new();
    let mut sync = resume_sync(thread_id, Vec::new());
    let permission_profile = PermissionProfile::workspace_write();
    let cwd = std::env::current_dir()
        .expect("current directory")
        .join("updated/workspace");

    let mut item = RolloutItem::EventMsg(EventMsg::ThreadSettingsApplied(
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

    let update = sync
        .observe_appended_items(&[item.clone()])
        .expect("thread settings metadata update");

    assert_eq!(update.patch.model.as_deref(), Some("gpt-5.2-codex"));
    assert_eq!(
        update.patch.model_provider.as_deref(),
        Some("updated-provider")
    );
    assert_eq!(
        update.patch.reasoning_effort,
        Some(Some(ReasoningEffort::Ultra))
    );
    assert_eq!(update.patch.cwd, Some(cwd));
    assert_eq!(update.patch.approval_mode, Some(AskForApproval::Never));
    assert_eq!(update.patch.permission_profile, Some(permission_profile));

    let RolloutItem::EventMsg(EventMsg::ThreadSettingsApplied(event)) = &mut item else {
        panic!("thread settings applied item");
    };
    event.thread_settings.reasoning_effort = None;
    event
        .thread_settings
        .collaboration_mode
        .settings
        .reasoning_effort = None;

    let update = sync
        .observe_appended_items(&[item])
        .expect("thread settings clear metadata update");
    assert_eq!(update.patch.reasoning_effort, Some(None));
}

#[test]
fn resume_history_waits_for_append_before_flushing_metadata() {
    let thread_id = ThreadId::new();
    let mut sync = resume_sync(
        thread_id,
        vec![
            RolloutItem::SessionMeta(session_meta(thread_id)),
            RolloutItem::EventMsg(EventMsg::UserMessage(user_message("hello metadata"))),
        ],
    );

    assert!(
        sync.take_pending_update_for_existing_history().is_none(),
        "resume-only metadata should not flush without a new append"
    );
    assert!(
        sync.observe_appended_items(&[RolloutItem::EventMsg(EventMsg::UserMessage(user_message(
            "new append"
        ),))])
            .is_some(),
        "the first append should flush resume metadata together with append metadata"
    );
}

#[test]
fn paginated_resume_history_does_not_reapply_initial_metadata() {
    let thread_id = ThreadId::new();
    let mut meta = session_meta(thread_id);
    meta.meta.history_mode = ThreadHistoryMode::Paginated;
    meta.meta.memory_mode = Some("disabled".to_string());
    meta.git = Some(GitInfo {
        commit_hash: None,
        branch: Some("stale-branch".to_string()),
        repository_url: None,
    });
    let sync = resume_sync(
        thread_id,
        vec![
            RolloutItem::SessionMeta(meta),
            RolloutItem::EventMsg(EventMsg::UserMessage(user_message("hello metadata"))),
        ],
    );

    let update = sync.take_pending_update().expect("pending metadata update");
    assert_eq!(update.patch.git_info, None);
    assert_eq!(update.patch.memory_mode, None);
    assert_eq!(update.patch.preview.as_deref(), Some("hello metadata"));
}

#[test]
fn resume_preserves_existing_display_metadata_and_initializes_missing_title() {
    let thread_id = ThreadId::new();
    let mut metadata = codex_state::ThreadMetadataBuilder::new(
        thread_id,
        Default::default(),
        Utc::now(),
        SessionSource::Exec,
    )
    .build("test-provider");
    metadata.preview = Some("goal-first preview".to_string());
    metadata.first_user_message = Some("[Image]".to_string());
    let params = resume_params(
        thread_id,
        vec![RolloutItem::EventMsg(EventMsg::UserMessage(user_message(
            "first textual user message",
        )))],
    );

    let sync = ThreadMetadataSync::for_resume(&params, Some(&metadata));
    let update = sync.take_pending_update().expect("pending metadata update");

    assert_eq!(update.patch.preview, None);
    assert_eq!(update.patch.first_user_message, None);
    assert_eq!(
        update.patch.title.as_deref(),
        Some("first textual user message")
    );
}

fn resume_sync(thread_id: ThreadId, history: Vec<RolloutItem>) -> ThreadMetadataSync {
    ThreadMetadataSync::for_resume(&resume_params(thread_id, history), /*metadata*/ None)
}

fn resume_params(thread_id: ThreadId, history: Vec<RolloutItem>) -> ResumeThreadParams {
    ResumeThreadParams {
        thread_id,
        rollout_path: None,
        history: Some(Arc::new(history)),
        include_archived: false,
        metadata: ThreadPersistenceMetadata {
            cwd: None,
            model_provider: "test-provider".to_string(),
            memory_mode: ThreadMemoryMode::Enabled,
        },
    }
}

fn user_message(message: &str) -> UserMessageEvent {
    UserMessageEvent {
        client_id: None,
        message: message.to_string(),
        images: None,
        local_images: Vec::new(),
        text_elements: Vec::new(),
        ..Default::default()
    }
}

fn session_meta(thread_id: ThreadId) -> SessionMetaLine {
    SessionMetaLine {
        meta: SessionMeta {
            session_id: thread_id.into(),
            id: thread_id,
            timestamp: "2025-01-03T12:00:00Z".to_string(),
            source: SessionSource::Exec,
            originator: "test_originator".to_string(),
            ..Default::default()
        },
        git: None,
    }
}

fn goal_update(thread_id: ThreadId, objective: &str) -> ThreadGoalUpdatedEvent {
    ThreadGoalUpdatedEvent {
        thread_id,
        turn_id: None,
        goal: ThreadGoal {
            thread_id,
            objective: objective.to_string(),
            status: ThreadGoalStatus::Active,
            token_budget: None,
            tokens_used: 0,
            time_used_seconds: 0,
            created_at: 0,
            updated_at: 0,
        },
    }
}
