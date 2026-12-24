use super::*;
use codex_backend_client::TokenUsageProfileDailyBucket;
use codex_backend_client::TokenUsageProfileStats;
use http::StatusCode;
use pretty_assertions::assert_eq;

#[test]
fn account_token_usage_response_maps_profile_stats_and_daily_buckets() {
    let response = AccountRequestProcessor::account_token_usage_response(TokenUsageProfile {
        stats: TokenUsageProfileStats {
            lifetime_tokens: Some(123),
            peak_daily_tokens: Some(45),
            longest_running_turn_sec: Some(67),
            current_streak_days: Some(8),
            longest_streak_days: Some(9),
            daily_usage_buckets: Some(vec![TokenUsageProfileDailyBucket {
                start_date: "2026-05-29".to_string(),
                tokens: 10,
            }]),
        },
    });

    assert_eq!(
        response,
        GetAccountTokenUsageResponse {
            summary: AccountTokenUsageSummary {
                lifetime_tokens: Some(123),
                peak_daily_tokens: Some(45),
                longest_running_turn_sec: Some(67),
                current_streak_days: Some(8),
                longest_streak_days: Some(9),
            },
            daily_usage_buckets: Some(vec![AccountTokenUsageDailyBucket {
                start_date: "2026-05-29".to_string(),
                tokens: 10,
            }]),
            thread_usage: None,
        }
    );
}

#[test]
fn workspace_messages_response_maps_backend_messages() {
    let response = AccountRequestProcessor::workspace_messages_response(
        BackendWorkspaceMessagesResponse {
            messages: vec![BackendWorkspaceMessage {
                message_id: "headline-id".to_string(),
                message_type: BackendWorkspaceMessageType::Headline,
                message_body: "Headline body".to_string(),
                created_at: Some("2026-06-14T00:00:00Z".to_string()),
                archived_at: Some("2026-06-15T00:00:00Z".to_string()),
            }],
        },
        /*feature_enabled*/ true,
    )
    .expect("workspace message timestamps should parse");

    assert_eq!(
        response,
        GetWorkspaceMessagesResponse {
            feature_enabled: true,
            messages: vec![WorkspaceMessage {
                message_id: "headline-id".to_string(),
                message_type: WorkspaceMessageType::Headline,
                message_body: "Headline body".to_string(),
                created_at: Some(1_781_395_200),
                archived_at: Some(1_781_481_600),
            }],
        }
    );
}

#[test]
fn workspace_messages_feature_disabled_only_for_not_found() {
    let cases = [
        (StatusCode::NOT_FOUND, true),
        (StatusCode::UNAUTHORIZED, false),
        (StatusCode::FORBIDDEN, false),
    ];

    for (status, expected) in cases {
        let err = BackendRequestError::UnexpectedStatus {
            method: "GET".to_string(),
            url: "https://example.test/api/codex/workspace-messages".to_string(),
            status,
            content_type: "application/json".to_string(),
            body: "{}".to_string(),
        };
        assert_eq!(workspace_messages_feature_disabled(&err), expected);
    }
}
