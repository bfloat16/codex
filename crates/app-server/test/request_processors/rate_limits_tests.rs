use codex_protocol::account::PlanType;
use pretty_assertions::assert_eq;

use super::super::usage_client::build_endpoint_url;
use super::WireUsagePayload;
use super::build_rate_limits_response;

#[test]
fn rate_limit_status_url_matches_chatgpt_and_codex_styles() {
    assert_eq!(
        build_endpoint_url("https://chatgpt.com", "/api/codex/usage", "/wham/usage"),
        "https://chatgpt.com/backend-api/wham/usage"
    );
    assert_eq!(
        build_endpoint_url(
            "https://chatgpt.com/backend-api/",
            "/api/codex/usage",
            "/wham/usage"
        ),
        "https://chatgpt.com/backend-api/wham/usage"
    );
    assert_eq!(
        build_endpoint_url(
            "https://api.example.com/",
            "/api/codex/usage",
            "/wham/usage"
        ),
        "https://api.example.com/api/codex/usage"
    );
}

#[test]
fn build_rate_limits_response_decodes_primary_weekly_and_additional_limits() {
    let json = r#"{
        "plan_type": "pro",
        "account_id": "acct-123",
        "user_id": "user-456",
        "rate_limit": {
            "allowed": true,
            "limit_reached": false,
            "primary_window": {
                "used_percent": 15,
                "limit_window_seconds": 18000,
                "reset_after_seconds": 12000,
                "reset_at": 1760000000
            },
            "secondary_window": {
                "used_percent": 42,
                "limit_window_seconds": 604800,
                "reset_after_seconds": 400000,
                "reset_at": 1760500000
            }
        },
        "credits": {
            "has_credits": true,
            "unlimited": false,
            "balance": "12.50"
        },
        "additional_rate_limits": [
            {
                "limit_name": "GPT-5.3-Codex-Spark",
                "metered_feature": "codex_bengalfox",
                "normal_model_slug": "gpt-5.3-codex",
                "rate_limit": {
                    "allowed": true,
                    "primary_window": {
                        "used_percent": 5,
                        "limit_window_seconds": 18000,
                        "reset_at": 1760001000
                    },
                    "secondary_window": {
                        "used_percent": 10,
                        "limit_window_seconds": 604800,
                        "reset_at": 1760501000
                    }
                }
            }
        ],
        "rate_limit_reset_credits": {
            "available_count": 2
        }
    }"#;

    let payload: WireUsagePayload = serde_json::from_str(json).expect("decode usage payload");
    let response = build_rate_limits_response(
        payload, /*detailed_rate_limit_reset_credits*/ None,
        /*matches_active_account*/ true,
    )
    .expect("build response");

    assert_eq!(response.ordinary_usage_allowed, Some(true));
    assert_eq!(response.account_id.as_deref(), Some("acct-123"));
    assert_eq!(response.rate_limits.limit_id.as_deref(), Some("codex"));
    assert_eq!(response.rate_limits.plan_type, Some(PlanType::Pro));
    let primary = response.rate_limits.primary.expect("primary window");
    assert_eq!(primary.used_percent, 15);
    assert_eq!(primary.window_duration_mins, Some(300));
    assert_eq!(primary.resets_at, Some(1_760_000_000));
    let secondary = response.rate_limits.secondary.expect("weekly window");
    assert_eq!(secondary.used_percent, 42);
    assert_eq!(secondary.window_duration_mins, Some(10_080));
    assert_eq!(secondary.resets_at, Some(1_760_500_000));

    let credits = response.rate_limits.credits.expect("credits");
    assert!(credits.has_credits);
    assert!(!credits.unlimited);
    assert_eq!(credits.balance.as_deref(), Some("12.50"));

    let by_id = response
        .rate_limits_by_limit_id
        .expect("rate_limits_by_limit_id");
    assert!(by_id.contains_key("codex"));
    let extra = by_id.get("codex_bengalfox").expect("additional limit");
    assert_eq!(extra.limit_name.as_deref(), Some("GPT-5.3-Codex-Spark"));
    assert_eq!(extra.secondary.as_ref().map(|w| w.used_percent), Some(10));
    assert_eq!(
        response
            .rate_limit_reset_credits
            .map(|summary| summary.available_count),
        Some(2)
    );
}
