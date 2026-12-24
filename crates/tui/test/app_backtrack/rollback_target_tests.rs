use super::*;
use crate::bottom_pane::MentionBinding;
use pretty_assertions::assert_eq;
use std::path::PathBuf;

fn turn(turn_id: &str, status: TurnStatus, user_messages: usize) -> Turn {
    Turn {
        id: turn_id.to_string(),
        items: (0..user_messages)
            .map(|index| ThreadItem::UserMessage {
                id: format!("user-{index}"),
                client_id: None,
                content: vec![UserInput::Text {
                    text: format!("{turn_id}-prompt-{index}"),
                    text_elements: Vec::new(),
                }],
            })
            .collect(),
        items_view: codex_app_server_protocol::TurnItemsView::Full,
        status,
        error: None,
        started_at: None,
        completed_at: None,
        duration_ms: None,
    }
}

fn prompt(text: &str) -> UserMessage {
    UserMessage {
        text: text.to_string(),
        local_images: Vec::new(),
        remote_image_urls: Vec::new(),
        text_elements: Vec::new(),
        mention_bindings: Vec::new(),
    }
}

fn target(
    turns: &[Turn],
    transcript: &[UserMessage],
    newer_user_messages: usize,
    selected: &str,
) -> Result<BacktrackRollbackTarget> {
    backtrack_rollback_target(
        turns,
        transcript,
        newer_user_messages,
        &mut prompt(selected),
    )
}

#[test]
fn resolves_first_and_later_prompts_around_userless_turns() {
    let turns = vec![
        turn("turn-1", TurnStatus::Completed, /*user_messages*/ 1),
        turn(
            "turn-compaction",
            TurnStatus::Completed,
            /*user_messages*/ 0,
        ),
        turn("turn-2", TurnStatus::Completed, /*user_messages*/ 1),
    ];
    let transcript = vec![prompt("turn-1-prompt-0"), prompt("turn-2-prompt-0")];

    assert_eq!(
        target(
            &turns,
            &transcript,
            /*newer_user_messages*/ 1,
            "turn-1-prompt-0"
        )
        .expect("first prompt should resolve"),
        BacktrackRollbackTarget {
            before_turn_id: "turn-1".to_string(),
            legacy_num_turns: 2,
            removed_turn_ids: vec![
                "turn-1".to_string(),
                "turn-compaction".to_string(),
                "turn-2".to_string(),
            ],
        }
    );
    assert_eq!(
        target(
            &turns,
            &transcript,
            /*newer_user_messages*/ 0,
            "turn-2-prompt-0"
        )
        .expect("later prompt should resolve"),
        BacktrackRollbackTarget {
            before_turn_id: "turn-2".to_string(),
            legacy_num_turns: 1,
            removed_turn_ids: vec!["turn-2".to_string()],
        }
    );
}

#[test]
fn resolves_hook_blocked_prompt_to_userless_turn_boundary() {
    let turns = vec![
        turn("turn-1", TurnStatus::Completed, /*user_messages*/ 1),
        turn(
            "turn-hook-blocked",
            TurnStatus::Completed,
            /*user_messages*/ 0,
        ),
    ];
    let transcript = vec![prompt("turn-1-prompt-0"), prompt("123456 example")];

    assert_eq!(
        target(
            &turns,
            &transcript,
            /*newer_user_messages*/ 0,
            "123456 example",
        )
        .expect("hook-blocked prompt should resolve"),
        BacktrackRollbackTarget {
            before_turn_id: "turn-hook-blocked".to_string(),
            legacy_num_turns: 0,
            removed_turn_ids: vec!["turn-hook-blocked".to_string()],
        }
    );
    assert_eq!(
        target(
            &turns,
            &transcript,
            /*newer_user_messages*/ 1,
            "turn-1-prompt-0",
        )
        .expect("prompt before a hook-blocked turn should resolve"),
        BacktrackRollbackTarget {
            before_turn_id: "turn-1".to_string(),
            legacy_num_turns: 1,
            removed_turn_ids: vec!["turn-1".to_string(), "turn-hook-blocked".to_string(),],
        }
    );
}

#[test]
fn aligns_duplicate_hook_blocked_prompt_without_stealing_persisted_match() {
    let turns = vec![
        turn(
            "turn-prefix",
            TurnStatus::Completed,
            /*user_messages*/ 1,
        ),
        turn("turn-1", TurnStatus::Completed, /*user_messages*/ 1),
        turn(
            "turn-hook-blocked",
            TurnStatus::Completed,
            /*user_messages*/ 0,
        ),
    ];
    let transcript = vec![prompt("turn-1-prompt-0"), prompt("turn-1-prompt-0")];

    assert_eq!(
        target(
            &turns,
            &transcript,
            /*newer_user_messages*/ 0,
            "turn-1-prompt-0",
        )
        .expect("duplicate blocked prompt should use the empty turn"),
        BacktrackRollbackTarget {
            before_turn_id: "turn-hook-blocked".to_string(),
            legacy_num_turns: 0,
            removed_turn_ids: vec!["turn-hook-blocked".to_string()],
        }
    );
}

#[test]
fn resolves_failed_compact_after_earlier_steers() {
    let mut earlier_compact = turn(
        "turn-earlier-compact",
        TurnStatus::Completed,
        /*user_messages*/ 1,
    );
    let ThreadItem::UserMessage { content, .. } = &mut earlier_compact.items[0] else {
        panic!("expected user message")
    };
    *content = vec![UserInput::Text {
        text: "/compact".to_string(),
        text_elements: Vec::new(),
    }];
    let mut failed_compact = turn(
        "turn-failed-compact",
        TurnStatus::Failed,
        /*user_messages*/ 1,
    );
    let ThreadItem::UserMessage { content, .. } = &mut failed_compact.items[0] else {
        panic!("expected user message")
    };
    *content = vec![UserInput::Text {
        text: "/compact".to_string(),
        text_elements: Vec::new(),
    }];
    let turns = vec![
        turn(
            "turn-with-steers",
            TurnStatus::Interrupted,
            /*user_messages*/ 3,
        ),
        earlier_compact,
        turn(
            "turn-after-compact",
            TurnStatus::Completed,
            /*user_messages*/ 1,
        ),
        failed_compact,
    ];
    let transcript = vec![prompt("/compact")];

    assert_eq!(
        target(
            &turns,
            &transcript,
            /*newer_user_messages*/ 0,
            "/compact"
        )
        .expect("latest failed compact should resolve independently of the history prefix"),
        BacktrackRollbackTarget {
            before_turn_id: "turn-failed-compact".to_string(),
            legacy_num_turns: 1,
            removed_turn_ids: vec!["turn-failed-compact".to_string()],
        }
    );
}

#[test]
fn resolves_mid_turn_steers_at_turn_boundary() {
    let turns = vec![turn(
        "turn-1",
        TurnStatus::Completed,
        /*user_messages*/ 2,
    )];
    let transcript = vec![prompt("turn-1-prompt-0"), prompt("turn-1-prompt-1")];

    assert_eq!(
        target(
            &turns,
            &transcript,
            /*newer_user_messages*/ 0,
            "turn-1-prompt-1",
        )
        .expect("a steer should roll back at its containing turn boundary"),
        BacktrackRollbackTarget {
            before_turn_id: "turn-1".to_string(),
            legacy_num_turns: 2,
            removed_turn_ids: vec!["turn-1".to_string()],
        }
    );
}

#[test]
fn resolves_model_output_interruption_from_persisted_prompt() {
    let mut interrupted = turn("turn-1", TurnStatus::Interrupted, /*user_messages*/ 1);
    interrupted.items.push(ThreadItem::AgentMessage {
        id: "agent-1".to_string(),
        text: "partial answer".to_string(),
        phase: None,
        memory_citation: None,
        delivery: None,
        questions: None,
    });
    let transcript = vec![prompt("turn-1-prompt-0")];

    assert_eq!(
        target(
            &[interrupted],
            &transcript,
            /*newer_user_messages*/ 0,
            "turn-1-prompt-0",
        )
        .expect("an interrupted model-output turn should remain rewindable"),
        BacktrackRollbackTarget {
            before_turn_id: "turn-1".to_string(),
            legacy_num_turns: 1,
            removed_turn_ids: vec!["turn-1".to_string()],
        }
    );
}

#[test]
fn resolves_snapshot_before_late_interrupted_turn() {
    let turns = vec![
        turn("turn-1", TurnStatus::Completed, /*user_messages*/ 1),
        turn("turn-2", TurnStatus::Interrupted, /*user_messages*/ 1),
    ];
    let transcript = vec![prompt("turn-1-prompt-0")];

    assert_eq!(
        target(
            &turns,
            &transcript,
            /*newer_user_messages*/ 0,
            "turn-1-prompt-0",
        )
        .expect("a persisted interrupt tail should not invalidate the transcript snapshot"),
        BacktrackRollbackTarget {
            before_turn_id: "turn-1".to_string(),
            legacy_num_turns: 2,
            removed_turn_ids: vec!["turn-1".to_string(), "turn-2".to_string()],
        }
    );
}

#[test]
fn rejects_in_progress_missing_and_stale_prompts() {
    let turns = vec![turn(
        "turn-1",
        TurnStatus::InProgress,
        /*user_messages*/ 1,
    )];
    let transcript = vec![prompt("turn-1-prompt-0")];

    assert_eq!(
        target(
            &turns,
            &transcript,
            /*newer_user_messages*/ 0,
            "turn-1-prompt-0",
        )
        .expect_err("in-progress prompt cannot be rolled back")
        .to_string(),
        "the selected prompt belongs to a turn that is still in progress"
    );
    assert_eq!(
        target(
            &turns,
            &transcript,
            /*newer_user_messages*/ 1,
            "missing prompt",
        )
        .expect_err("missing prompt cannot be rolled back")
        .to_string(),
        "the selected prompt was not found in the persisted thread"
    );

    let completed_turns = vec![turn(
        "turn-1",
        TurnStatus::Completed,
        /*user_messages*/ 1,
    )];
    assert_eq!(
        target(
            &completed_turns,
            &transcript,
            /*newer_user_messages*/ 0,
            "different prompt",
        )
        .expect_err("a stale transcript prompt cannot be rolled back")
        .to_string(),
        "the selected transcript prompt no longer matches the persisted thread"
    );
}

#[test]
fn skips_hidden_review_prompts() {
    let mut review_turn = turn(
        "turn-review",
        TurnStatus::Completed,
        /*user_messages*/ 1,
    );
    review_turn.items.insert(
        /*index*/ 0,
        ThreadItem::EnteredReviewMode {
            id: "review-start".to_string(),
            review: "changes against main".to_string(),
        },
    );
    review_turn.items.push(ThreadItem::ExitedReviewMode {
        id: "review-end".to_string(),
        review: "review complete".to_string(),
    });
    let turns = vec![
        turn("turn-1", TurnStatus::Completed, /*user_messages*/ 1),
        review_turn,
        turn("turn-2", TurnStatus::Completed, /*user_messages*/ 1),
    ];
    let transcript = vec![prompt("turn-1-prompt-0"), prompt("turn-2-prompt-0")];

    assert_eq!(
        target(
            &turns,
            &transcript,
            /*newer_user_messages*/ 0,
            "turn-2-prompt-0",
        )
        .expect("the visible prompt after review should resolve"),
        BacktrackRollbackTarget {
            before_turn_id: "turn-2".to_string(),
            legacy_num_turns: 1,
            removed_turn_ids: vec!["turn-2".to_string()],
        }
    );
}

#[test]
fn skips_hidden_nested_review_prompts() {
    let review_hint = "current changes";
    let review_prompt = "Review the current code changes (staged, unstaged, and untracked files).";
    let review_turn = Turn {
        items: vec![
            ThreadItem::EnteredReviewMode {
                id: "review-start".to_string(),
                review: review_hint.to_string(),
            },
            ThreadItem::ExitedReviewMode {
                id: "review-end".to_string(),
                review: "review complete".to_string(),
            },
        ],
        ..turn(
            "turn-review",
            TurnStatus::Completed,
            /*user_messages*/ 0,
        )
    };
    let review_child_turn = Turn {
        items: (0..2)
            .map(|index| ThreadItem::UserMessage {
                id: format!("review-prompt-{index}"),
                client_id: None,
                content: vec![UserInput::Text {
                    text: review_prompt.to_string(),
                    text_elements: Vec::new(),
                }],
            })
            .collect(),
        ..turn(
            "turn-review-child",
            TurnStatus::Interrupted,
            /*user_messages*/ 0,
        )
    };
    let interrupted_steered_turn = Turn {
        items: review_child_turn.items.clone(),
        completed_at: Some(1),
        ..turn(
            "turn-interrupted-steer",
            TurnStatus::Interrupted,
            /*user_messages*/ 0,
        )
    };
    assert!(!is_hidden_nested_review_turn(
        &review_turn,
        &interrupted_steered_turn,
    ));
    let turns = vec![
        review_turn,
        review_child_turn,
        turn("turn-2", TurnStatus::Completed, /*user_messages*/ 1),
    ];
    let transcript = vec![prompt("turn-2-prompt-0")];

    assert_eq!(
        target(
            &turns,
            &transcript,
            /*newer_user_messages*/ 0,
            "turn-2-prompt-0",
        )
        .expect("the visible prompt after a nested review should resolve"),
        BacktrackRollbackTarget {
            before_turn_id: "turn-2".to_string(),
            legacy_num_turns: 1,
            removed_turn_ids: vec!["turn-2".to_string()],
        }
    );
}

#[test]
fn restores_canonical_mention_bindings() {
    let mut selected_turn = turn("turn-2", TurnStatus::Completed, /*user_messages*/ 1);
    selected_turn.items = vec![ThreadItem::UserMessage {
        id: "selected-prompt".to_string(),
        client_id: None,
        content: vec![
            UserInput::Text {
                text: "use $skill".to_string(),
                text_elements: Vec::new(),
            },
            UserInput::Skill {
                name: "skill".to_string(),
                path: PathBuf::from("/tmp/skills/skill/SKILL.md"),
            },
        ],
    }];
    let turns = vec![
        turn("turn-1", TurnStatus::Completed, /*user_messages*/ 1),
        selected_turn,
    ];
    let transcript = vec![prompt("use $skill")];
    let mut selected_prompt = prompt("use $skill");

    assert_eq!(
        backtrack_rollback_target(
            &turns,
            &transcript,
            /*newer_user_messages*/ 0,
            &mut selected_prompt,
        )
        .expect("the selected prompt should resolve"),
        BacktrackRollbackTarget {
            before_turn_id: "turn-2".to_string(),
            legacy_num_turns: 1,
            removed_turn_ids: vec!["turn-2".to_string()],
        }
    );
    assert_eq!(
        selected_prompt.mention_bindings,
        vec![MentionBinding {
            sigil: '$',
            mention: "skill".to_string(),
            path: "/tmp/skills/skill/SKILL.md".to_string(),
        }]
    );
}
