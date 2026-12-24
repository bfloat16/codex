use super::*;
use codex_protocol::AgentPath;
use codex_protocol::protocol::InterAgentCommunication;
use codex_protocol::security_risk::SecurityRiskScore;
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;

#[test]
fn serializes_memory_rollout_with_agents_removed_but_environment_kept() {
    let mixed_contextual_message = ResponseItem::Message {
        id: None,
        role: "user".to_string(),
        content: vec![
            ContentItem::InputText {
                text: "# AGENTS.md instructions for /tmp\n\n<INSTRUCTIONS>\nbody\n</INSTRUCTIONS>"
                    .to_string(),
            },
            ContentItem::InputText {
                text: "# AGENTS.md instructions\n\n<INSTRUCTIONS>\nbody\n</INSTRUCTIONS>"
                    .to_string(),
            },
            ContentItem::InputText {
                text: "<environment_context>\n<cwd>/tmp</cwd>\n</environment_context>".to_string(),
            },
        ],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    };
    let skill_message = ResponseItem::Message {
        id: None,
        role: "user".to_string(),
        content: vec![ContentItem::InputText {
            text: "<skill>\n<name>demo</name>\n<path>skills/demo/SKILL.md</path>\nbody\n</skill>"
                .to_string(),
        }],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    };
    let subagent_message = ResponseItem::Message {
        id: None,
        role: "user".to_string(),
        content: vec![ContentItem::InputText {
            text: "<subagent_notification>{\"agent_id\":\"a\",\"status\":\"completed\"}</subagent_notification>"
                .to_string(),
        }],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    };

    let serialized = job::serialize_filtered_rollout_response_items(&[
        RolloutItem::ResponseItem(mixed_contextual_message.into()),
        RolloutItem::ResponseItem(skill_message.into()),
        RolloutItem::SecurityRiskScore(SecurityRiskScore {
            scores: BTreeMap::from([("action_risk".to_string(), 0.92)]),
            call_id: None,
            action: None,
            sampled_at: None,
        }),
        RolloutItem::ResponseItem(subagent_message.clone().into()),
    ])
    .expect("serialize");
    let parsed: Vec<ResponseItem> = serde_json::from_str(&serialized).expect("parse");

    assert_eq!(
        parsed,
        vec![
            ResponseItem::Message {
                id: None,
                role: "user".to_string(),
                content: vec![ContentItem::InputText {
                    text: "<environment_context>\n<cwd>/tmp</cwd>\n</environment_context>"
                        .to_string(),
                }],
                phase: None,
                internal_chat_message_metadata_passthrough: None,
            },
            subagent_message,
        ]
    );
}

#[test]
fn serializes_memory_rollout_redacts_secrets_before_prompt_upload() {
    let serialized = job::serialize_filtered_rollout_response_items(&[RolloutItem::ResponseItem(
        ResponseItem::FunctionCallOutput {
            id: None,
            call_id: Some("call_123".to_string()),
            name: None,
            namespace: None,
            output: codex_protocol::models::FunctionCallOutputPayload {
                body: codex_protocol::models::FunctionCallOutputBody::Text(
                    r#"{"token":"sk-abcdefghijklmnopqrstuvwxyz123456"}"#.to_string(),
                ),
                success: Some(true),
            },
            internal_chat_message_metadata_passthrough: None,
        }
        .into(),
    )])
    .expect("serialize");

    assert!(!serialized.contains("sk-abcdefghijklmnopqrstuvwxyz123456"));
    assert!(serialized.contains("[REDACTED_SECRET]"));
}

#[test]
fn serializes_inter_agent_communications_for_memory() {
    let plaintext = InterAgentCommunication::new(
        AgentPath::root().join("worker").expect("worker path"),
        AgentPath::root(),
        Vec::new(),
        "child done".to_string(),
        /*trigger_turn*/ false,
    );
    let encrypted = InterAgentCommunication::new_encrypted(
        AgentPath::root(),
        AgentPath::root().join("worker").expect("worker path"),
        Vec::new(),
        "encrypted payload".to_string(),
        /*trigger_turn*/ true,
    );
    let expected = vec![
        plaintext.to_model_input_item(),
        encrypted.to_model_input_item(),
    ];

    let serialized = job::serialize_filtered_rollout_response_items(&[
        RolloutItem::InterAgentCommunication(plaintext),
        RolloutItem::InterAgentCommunication(encrypted),
    ])
    .expect("serialize");
    let parsed: Vec<ResponseItem> = serde_json::from_str(&serialized).expect("parse");

    assert_eq!(parsed, expected);
}

#[test]
fn serializes_agent_message_response_items_for_memory() {
    let communication = InterAgentCommunication::new(
        AgentPath::root(),
        AgentPath::root().join("worker").expect("agent path"),
        Vec::new(),
        "delegated task".to_string(),
        /*trigger_turn*/ true,
    );
    let response_item = communication.to_model_input_item();

    let serialized = job::serialize_filtered_rollout_response_items(&[
        RolloutItem::InterAgentCommunicationMetadata { trigger_turn: true },
        RolloutItem::ResponseItem(response_item.clone().into()),
    ])
    .expect("serialize");
    let parsed: Vec<ResponseItem> = serde_json::from_str(&serialized).expect("parse");

    assert_eq!(parsed, vec![response_item]);
}

#[test]
fn count_outcomes_sums_token_usage_across_all_jobs() {
    let counts = aggregate_stats(vec![
        JobResult {
            outcome: JobOutcome::SucceededWithOutput,
            token_usage: Some(TokenUsage {
                input_tokens: 10,
                cached_input_tokens: 2,
                cache_write_input_tokens: 0,
                output_tokens: 3,
                reasoning_output_tokens: 1,
                total_tokens: 13,
                codex_rollout_budget_units: None,
            }),
        },
        JobResult {
            outcome: JobOutcome::SucceededNoOutput,
            token_usage: Some(TokenUsage {
                input_tokens: 7,
                cached_input_tokens: 1,
                cache_write_input_tokens: 0,
                output_tokens: 2,
                reasoning_output_tokens: 0,
                total_tokens: 9,
                codex_rollout_budget_units: None,
            }),
        },
        JobResult {
            outcome: JobOutcome::Failed,
            token_usage: None,
        },
    ]);

    assert_eq!(counts.claimed, 3);
    assert_eq!(counts.succeeded_with_output, 1);
    assert_eq!(counts.succeeded_no_output, 1);
    assert_eq!(counts.failed, 1);
    assert_eq!(
        counts.total_token_usage,
        Some(TokenUsage {
            input_tokens: 17,
            cached_input_tokens: 3,
            cache_write_input_tokens: 0,
            output_tokens: 5,
            reasoning_output_tokens: 1,
            total_tokens: 22,
            codex_rollout_budget_units: None,
        })
    );
}

#[test]
fn count_outcomes_keeps_usage_empty_when_no_job_reports_it() {
    let counts = aggregate_stats(vec![
        JobResult {
            outcome: JobOutcome::SucceededWithOutput,
            token_usage: None,
        },
        JobResult {
            outcome: JobOutcome::Failed,
            token_usage: None,
        },
    ]);

    assert_eq!(counts.claimed, 2);
    assert_eq!(counts.total_token_usage, None);
}
