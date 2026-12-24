use super::*;
use crate::ItemSortKey;
use crate::ListItemsParams;
use crate::ListTurnsParams;
use crate::SortDirection;
use crate::StoredTurnItemsView;
use crate::ThreadPersistenceMetadata;
use crate::ThreadSortKey;
use codex_protocol::models::BaseInstructions;
use codex_protocol::protocol::SessionSource;

#[tokio::test]
async fn default_turn_pagination_methods_return_unsupported() {
    let store = InMemoryThreadStore::default();
    let thread_id = ThreadId::default();

    let turns_err = store
        .list_turns(ListTurnsParams {
            thread_id,
            include_archived: true,
            cursor: None,
            page_size: 10,
            sort_direction: SortDirection::Asc,
            items_view: StoredTurnItemsView::Summary,
        })
        .await
        .expect_err("default list_turns should be unsupported");
    assert!(matches!(
        turns_err,
        ThreadStoreError::Unsupported {
            operation: "list_turns"
        }
    ));

    let items_err = store
        .list_items(ListItemsParams {
            thread_id,
            turn_id: None,
            include_archived: true,
            cursor: None,
            page_size: 10,
            sort_direction: SortDirection::Asc,
            sort_key: ItemSortKey::CreatedAtOrdinal,
            after_updated_at_ordinal: None,
        })
        .await
        .expect_err("default list_items should be unsupported");
    assert!(matches!(
        items_err,
        ThreadStoreError::Unsupported {
            operation: "list_items"
        }
    ));
}

#[tokio::test]
async fn list_threads_filters_by_spawn_relationship() {
    let store = InMemoryThreadStore::default();
    let parent_thread_id = ThreadId::default();
    let child_thread_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000001").expect("valid thread id");
    let unrelated_thread_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000002").expect("valid thread id");
    let grandchild_thread_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000003").expect("valid thread id");

    for (thread_id, parent_thread_id) in [
        (child_thread_id, Some(parent_thread_id)),
        (unrelated_thread_id, None),
        (grandchild_thread_id, Some(child_thread_id)),
    ] {
        store
            .create_thread(CreateThreadParams {
                session_id: thread_id.into(),
                thread_id,
                extra_config: None,
                forked_from_id: None,
                parent_thread_id,
                source: SessionSource::Exec,
                thread_source: None,
                originator: "test_originator".to_string(),
                base_instructions: BaseInstructions::default(),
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
            .await
            .expect("create thread");
    }

    store
        .move_thread_to_section(MoveThreadToSectionParams {
            thread_id: grandchild_thread_id,
            section: Some(codex_state::PINNED_THREAD_SECTION_ID.to_string()),
            before_thread_id: None,
        })
        .await
        .expect("pin grandchild thread");

    let page = ThreadStore::list_threads(
        &store,
        ListThreadsParams {
            page_size: 10,
            cursor: None,
            sort_key: ThreadSortKey::CreatedAt,
            sort_direction: SortDirection::Desc,
            allowed_sources: Vec::new(),
            model_providers: None,
            cwd_filters: None,
            section: None,
            project_id: None,
            archived: false,
            search_term: None,
            relation_filter: Some(ThreadRelationFilter::DirectChildrenOf(parent_thread_id)),
            use_state_db_only: false,
        },
    )
    .await
    .expect("list child threads");

    assert_eq!(
        page.items
            .into_iter()
            .map(|item| item.thread_id)
            .collect::<Vec<_>>(),
        vec![child_thread_id]
    );

    let page = ThreadStore::list_threads(
        &store,
        ListThreadsParams {
            page_size: 10,
            cursor: None,
            sort_key: ThreadSortKey::CreatedAt,
            sort_direction: SortDirection::Desc,
            allowed_sources: Vec::new(),
            model_providers: None,
            cwd_filters: None,
            section: None,
            project_id: None,
            archived: false,
            search_term: None,
            relation_filter: Some(ThreadRelationFilter::DescendantsOf(parent_thread_id)),
            use_state_db_only: false,
        },
    )
    .await
    .expect("list descendant threads");

    assert_eq!(
        page.items
            .into_iter()
            .map(|item| item.thread_id)
            .collect::<HashSet<_>>(),
        HashSet::from([child_thread_id, grandchild_thread_id])
    );

    let page = ThreadStore::list_threads(
        &store,
        ListThreadsParams {
            page_size: 10,
            cursor: None,
            sort_key: ThreadSortKey::CreatedAt,
            sort_direction: SortDirection::Desc,
            allowed_sources: Vec::new(),
            model_providers: None,
            cwd_filters: None,
            section: Some(Some(codex_state::PINNED_THREAD_SECTION_ID.to_string())),
            project_id: None,
            archived: false,
            search_term: None,
            relation_filter: Some(ThreadRelationFilter::DescendantsOf(parent_thread_id)),
            use_state_db_only: false,
        },
    )
    .await
    .expect("list pinned descendant threads");

    assert_eq!(
        page.items
            .into_iter()
            .map(|item| item.thread_id)
            .collect::<Vec<_>>(),
        vec![grandchild_thread_id]
    );

    let page = ThreadStore::list_threads(
        &store,
        ListThreadsParams {
            page_size: 10,
            cursor: None,
            sort_key: ThreadSortKey::CreatedAt,
            sort_direction: SortDirection::Desc,
            allowed_sources: Vec::new(),
            model_providers: None,
            cwd_filters: None,
            section: Some(None),
            project_id: None,
            archived: false,
            search_term: None,
            relation_filter: Some(ThreadRelationFilter::DescendantsOf(parent_thread_id)),
            use_state_db_only: false,
        },
    )
    .await
    .expect("list unsectioned descendant threads");

    assert_eq!(
        page.items
            .into_iter()
            .map(|item| item.thread_id)
            .collect::<Vec<_>>(),
        vec![child_thread_id]
    );
}

#[tokio::test]
async fn paginated_threads_allow_metadata_reads_and_resume_but_reject_legacy_history_paths() {
    let store = InMemoryThreadStore::default();
    let thread_id = ThreadId::default();
    let rollout_path = PathBuf::from("/tmp/paginated-thread.jsonl");

    store
        .create_thread(create_thread_params(thread_id, ThreadHistoryMode::Legacy))
        .await
        .expect("create legacy thread");
    store
        .resume_thread(ResumeThreadParams {
            thread_id,
            rollout_path: Some(rollout_path.clone()),
            history: None,
            include_archived: false,
            metadata: thread_metadata(),
        })
        .await
        .expect("register rollout path");
    {
        let mut state = store.state.lock().await;
        state
            .created_threads
            .get_mut(&thread_id)
            .expect("created thread")
            .history_mode = ThreadHistoryMode::Paginated;
        let Some(RolloutItem::SessionMeta(meta_line)) = state
            .histories
            .get_mut(&thread_id)
            .and_then(|history| history.first_mut())
        else {
            panic!("canonical session meta");
        };
        meta_line.meta.history_mode = ThreadHistoryMode::Paginated;
    }

    let thread = store
        .read_thread(ReadThreadParams {
            thread_id,
            include_archived: false,
            include_history: false,
        })
        .await
        .expect("metadata read");
    assert_eq!(thread.history_mode, ThreadHistoryMode::Paginated);
    assert!(thread.history.is_none());

    let thread = store
        .read_thread_by_rollout_path(ReadThreadByRolloutPathParams {
            rollout_path,
            include_archived: false,
            include_history: false,
        })
        .await
        .expect("metadata path read");
    assert_eq!(thread.history_mode, ThreadHistoryMode::Paginated);
    assert!(thread.history.is_none());

    assert_paginated_threads_unsupported(
        store
            .read_thread(ReadThreadParams {
                thread_id,
                include_archived: false,
                include_history: true,
            })
            .await
            .expect_err("full history read should fail"),
    );
    assert_paginated_threads_unsupported(
        store
            .read_thread_by_rollout_path(ReadThreadByRolloutPathParams {
                rollout_path: PathBuf::from("/tmp/paginated-thread.jsonl"),
                include_archived: false,
                include_history: true,
            })
            .await
            .expect_err("full history path read should fail"),
    );
    assert_paginated_threads_unsupported(
        store
            .load_history(LoadThreadHistoryParams {
                thread_id,
                include_archived: false,
            })
            .await
            .expect_err("history load should fail"),
    );
    store
        .resume_thread(ResumeThreadParams {
            thread_id,
            rollout_path: None,
            history: None,
            include_archived: false,
            metadata: thread_metadata(),
        })
        .await
        .expect("resume should succeed");
    assert_paginated_threads_unsupported(
        store
            .create_thread(create_thread_params(
                ThreadId::default(),
                ThreadHistoryMode::Paginated,
            ))
            .await
            .expect_err("paginated create should fail"),
    );
}

#[tokio::test]
async fn metadata_update_returns_the_materialized_thread() {
    let store = InMemoryThreadStore::default();
    let thread_id = ThreadId::default();
    store
        .create_thread(create_thread_params(thread_id, ThreadHistoryMode::Legacy))
        .await
        .expect("create thread");

    let updated = ThreadStore::update_thread_metadata(
        &store,
        UpdateThreadMetadataParams {
            thread_id,
            patch: ThreadMetadataPatch {
                name: Some(Some("renamed".to_string())),
                ..Default::default()
            },
            include_archived: false,
        },
    )
    .await
    .expect("update metadata");
    let updated = updated.expect("in-memory store returns updated thread");
    assert_eq!(updated.thread_id, thread_id);
    assert_eq!(updated.name.as_deref(), Some("renamed"));
}

fn create_thread_params(
    thread_id: ThreadId,
    history_mode: ThreadHistoryMode,
) -> CreateThreadParams {
    CreateThreadParams {
        session_id: thread_id.into(),
        thread_id,
        extra_config: None,
        forked_from_id: None,
        parent_thread_id: None,
        source: SessionSource::Exec,
        thread_source: None,
        originator: "test_originator".to_string(),
        base_instructions: BaseInstructions::default(),
        dynamic_tools: Vec::new(),
        selected_capability_roots: Vec::new(),
        multi_agent_version: None,
        history_mode,
        history_base: None,
        subagent_history_start_ordinal: None,
        initial_window_id: uuid::Uuid::now_v7().to_string(),
        metadata: thread_metadata(),
    }
}

fn thread_metadata() -> ThreadPersistenceMetadata {
    ThreadPersistenceMetadata {
        cwd: None,
        model_provider: "test-provider".to_string(),
        memory_mode: ThreadMemoryMode::Enabled,
    }
}

fn assert_paginated_threads_unsupported(err: ThreadStoreError) {
    assert!(matches!(
        err,
        ThreadStoreError::Unsupported {
            operation: "paginated_threads"
        }
    ));
}
