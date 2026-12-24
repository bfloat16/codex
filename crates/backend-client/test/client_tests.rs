use super::*;
use codex_backend_openapi_models::models::AdditionalRateLimitDetails;
use codex_backend_openapi_models::models::RateLimitReachedKind;
use codex_backend_openapi_models::models::RateLimitReachedType as BackendRateLimitReachedType;
use pretty_assertions::assert_eq;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::header_regex;
use wiremock::matchers::method;
use wiremock::matchers::path;

#[test]
fn map_plan_type_supports_business_variants() {
    let business_prolite =
        serde_json::from_str::<crate::types::PlanType>("\"self_serve_business_prolite\"")
            .expect("business ProLite should deserialize");
    assert_eq!(
        Client::map_plan_type(business_prolite),
        AccountPlanType::SelfServeBusinessProLite
    );
    assert_eq!(
        Client::map_plan_type(crate::types::PlanType::SelfServeBusinessUsageBased),
        AccountPlanType::SelfServeBusinessUsageBased
    );
    assert_eq!(
        Client::map_plan_type(crate::types::PlanType::EnterpriseCbpUsageBased),
        AccountPlanType::EnterpriseCbpUsageBased
    );
    assert_eq!(
        Client::map_plan_type(crate::types::PlanType::EnterpriseCbpAutomation),
        AccountPlanType::EnterpriseCbpAutomation
    );
    let ent26 = serde_json::from_str::<crate::types::PlanType>("\"ent26\"")
        .expect("ent26 backend plan should deserialize");
    assert_eq!(Client::map_plan_type(ent26), AccountPlanType::Ent26);
}

#[test]
fn usage_payload_maps_primary_and_additional_rate_limits() {
    let payload = RateLimitStatusPayload {
        plan_type: crate::types::PlanType::Pro,
        rate_limit: Some(Some(Box::new(crate::types::RateLimitStatusDetails {
            primary_window: Some(Some(Box::new(crate::types::RateLimitWindowSnapshot {
                used_percent: 42,
                limit_window_seconds: 300,
                reset_after_seconds: 0,
                reset_at: 123,
            }))),
            secondary_window: Some(Some(Box::new(crate::types::RateLimitWindowSnapshot {
                used_percent: 84,
                limit_window_seconds: 3600,
                reset_after_seconds: 0,
                reset_at: 456,
            }))),
            ..Default::default()
        }))),
        additional_rate_limits: Some(Some(vec![AdditionalRateLimitDetails {
            limit_name: "codex_other".to_string(),
            metered_feature: "codex_other".to_string(),
            rate_limit: Some(Some(Box::new(crate::types::RateLimitStatusDetails {
                primary_window: Some(Some(Box::new(crate::types::RateLimitWindowSnapshot {
                    used_percent: 70,
                    limit_window_seconds: 900,
                    reset_after_seconds: 0,
                    reset_at: 789,
                }))),
                secondary_window: None,
                ..Default::default()
            }))),
        }])),
        credits: Some(Some(Box::new(crate::types::CreditStatusDetails {
            has_credits: true,
            unlimited: false,
            balance: Some(Some("9.99".to_string())),
            ..Default::default()
        }))),
        spend_control: Some(Some(Box::new(
            codex_backend_openapi_models::models::SpendControlStatusDetails {
                reached: false,
                individual_limit: Some(Some(Box::new(crate::types::SpendControlLimitDetails {
                    source: None,
                    limit: "25000".to_string(),
                    used: "8000".to_string(),
                    remaining: "17000".to_string(),
                    used_percent: 32,
                    remaining_percent: 68,
                    reset_after_seconds: 3600,
                    reset_at: 789,
                }))),
            },
        ))),
        rate_limit_reached_type: Some(Some(BackendRateLimitReachedType {
            kind: RateLimitReachedKind::WorkspaceMemberCreditsDepleted,
        })),
    };

    let snapshots = Client::rate_limit_snapshots_from_payload(payload);
    assert_eq!(snapshots.len(), 2);

    assert_eq!(snapshots[0].limit_id.as_deref(), Some("codex"));
    assert_eq!(snapshots[0].limit_name, None);
    assert_eq!(
        snapshots[0].primary.as_ref().map(|w| w.used_percent),
        Some(42.0)
    );
    assert_eq!(
        snapshots[0].secondary.as_ref().map(|w| w.used_percent),
        Some(84.0)
    );
    assert_eq!(
        snapshots[0].credits,
        Some(CreditsSnapshot {
            has_credits: true,
            unlimited: false,
            balance: Some("9.99".to_string()),
        })
    );
    assert_eq!(snapshots[0].plan_type, Some(AccountPlanType::Pro));
    assert_eq!(snapshots[0].spend_control_reached, Some(false));
    assert_eq!(
        snapshots[0].rate_limit_reached_type,
        Some(RateLimitReachedType::WorkspaceMemberCreditsDepleted)
    );
    assert_eq!(
        snapshots[0].individual_limit,
        Some(SpendControlLimitSnapshot {
            limit: "25000".to_string(),
            used: "8000".to_string(),
            remaining_percent: 68,
            resets_at: 789,
        })
    );

    assert_eq!(snapshots[1].limit_id.as_deref(), Some("codex_other"));
    assert_eq!(snapshots[1].limit_name.as_deref(), Some("codex_other"));
    assert_eq!(
        snapshots[1].primary.as_ref().map(|w| w.used_percent),
        Some(70.0)
    );
    assert_eq!(snapshots[1].credits, None);
    assert_eq!(snapshots[1].individual_limit, None);
    assert_eq!(snapshots[1].spend_control_reached, None);
    assert_eq!(snapshots[1].plan_type, Some(AccountPlanType::Pro));
    assert_eq!(snapshots[1].rate_limit_reached_type, None);
}

#[test]
fn usage_payload_maps_zero_rate_limit_when_primary_absent() {
    let payload = RateLimitStatusPayload {
        plan_type: crate::types::PlanType::Plus,
        rate_limit: None,
        additional_rate_limits: Some(Some(vec![AdditionalRateLimitDetails {
            limit_name: "codex_other".to_string(),
            metered_feature: "codex_other".to_string(),
            rate_limit: None,
        }])),
        credits: None,
        spend_control: None,
        rate_limit_reached_type: None,
    };

    let snapshots = Client::rate_limit_snapshots_from_payload(payload);
    assert_eq!(snapshots.len(), 2);
    assert_eq!(snapshots[0].limit_id.as_deref(), Some("codex"));
    assert_eq!(snapshots[0].limit_name, None);
    assert_eq!(snapshots[0].primary, None);
    assert_eq!(snapshots[1].limit_id.as_deref(), Some("codex_other"));
    assert_eq!(snapshots[1].limit_name.as_deref(), Some("codex_other"));
}

#[test]
fn usage_payload_maps_spend_control_reached_without_individual_limit() {
    let payload = RateLimitStatusPayload {
        plan_type: crate::types::PlanType::EnterpriseCbpUsageBased,
        rate_limit: None,
        additional_rate_limits: None,
        credits: None,
        spend_control: Some(Some(Box::new(
            codex_backend_openapi_models::models::SpendControlStatusDetails {
                reached: true,
                individual_limit: None,
            },
        ))),
        rate_limit_reached_type: None,
    };

    let snapshots = Client::rate_limit_snapshots_from_payload(payload);

    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].spend_control_reached, Some(true));
    assert_eq!(snapshots[0].individual_limit, None);
}

#[test]
fn preferred_snapshot_selection_matches_get_rate_limits_behavior() {
    let snapshots = [
        RateLimitSnapshot {
            limit_id: Some("codex_other".to_string()),
            limit_name: Some("codex_other".to_string()),
            normal_model_slug: None,
            primary: Some(RateLimitWindow {
                used_percent: 90.0,
                window_minutes: Some(60),
                resets_at: Some(1),
            }),
            secondary: None,
            credits: None,
            individual_limit: None,
            spend_control_reached: None,
            plan_type: Some(AccountPlanType::Pro),
            rate_limit_reached_type: None,
        },
        RateLimitSnapshot {
            limit_id: Some("codex".to_string()),
            limit_name: Some("codex".to_string()),
            normal_model_slug: None,
            primary: Some(RateLimitWindow {
                used_percent: 10.0,
                window_minutes: Some(60),
                resets_at: Some(2),
            }),
            secondary: None,
            credits: None,
            individual_limit: None,
            spend_control_reached: None,
            plan_type: Some(AccountPlanType::Pro),
            rate_limit_reached_type: None,
        },
    ];

    let preferred = snapshots
        .iter()
        .find(|snapshot| snapshot.limit_id.as_deref() == Some("codex"))
        .cloned()
        .unwrap_or_else(|| snapshots[0].clone());
    assert_eq!(preferred.limit_id.as_deref(), Some("codex"));
}

#[test]
fn usage_payload_maps_every_rate_limit_reached_type() {
    let cases = [
        (
            RateLimitReachedKind::RateLimitReached,
            Some(RateLimitReachedType::RateLimitReached),
        ),
        (
            RateLimitReachedKind::WorkspaceOwnerCreditsDepleted,
            Some(RateLimitReachedType::WorkspaceOwnerCreditsDepleted),
        ),
        (
            RateLimitReachedKind::WorkspaceMemberCreditsDepleted,
            Some(RateLimitReachedType::WorkspaceMemberCreditsDepleted),
        ),
        (
            RateLimitReachedKind::WorkspaceOwnerUsageLimitReached,
            Some(RateLimitReachedType::WorkspaceOwnerUsageLimitReached),
        ),
        (
            RateLimitReachedKind::WorkspaceMemberUsageLimitReached,
            Some(RateLimitReachedType::WorkspaceMemberUsageLimitReached),
        ),
        (RateLimitReachedKind::Unknown, None),
    ];

    for (kind, expected) in cases {
        let payload = RateLimitStatusPayload {
            plan_type: crate::types::PlanType::Plus,
            rate_limit: None,
            credits: None,
            spend_control: None,
            additional_rate_limits: None,
            rate_limit_reached_type: Some(Some(BackendRateLimitReachedType { kind })),
        };

        let snapshots = Client::rate_limit_snapshots_from_payload(payload);
        assert_eq!(snapshots[0].rate_limit_reached_type, expected);
    }
}

#[test]
fn usage_payload_preserves_absent_rate_limit_reached_type() {
    let payload = RateLimitStatusPayload {
        plan_type: crate::types::PlanType::Plus,
        rate_limit: None,
        credits: None,
        spend_control: None,
        additional_rate_limits: None,
        rate_limit_reached_type: None,
    };

    let snapshots = Client::rate_limit_snapshots_from_payload(payload);
    assert_eq!(snapshots[0].rate_limit_reached_type, None);
}

#[test]
fn add_credits_nudge_email_uses_expected_paths_and_bodies() {
    let codex_client = test_client("https://example.test", PathStyle::CodexApi);
    assert_eq!(
        codex_client.send_add_credits_nudge_email_url(),
        "https://example.test/api/codex/accounts/send_add_credits_nudge_email"
    );

    let chatgpt_client = test_client("https://chatgpt.com/backend-api", PathStyle::ChatGptApi);
    assert_eq!(
        chatgpt_client.send_add_credits_nudge_email_url(),
        "https://chatgpt.com/backend-api/wham/accounts/send_add_credits_nudge_email"
    );

    assert_eq!(
        serde_json::to_value(SendAddCreditsNudgeEmailRequest {
            credit_type: AddCreditsNudgeCreditType::Credits,
        })
        .unwrap(),
        serde_json::json!({ "credit_type": "credits" })
    );
    assert_eq!(
        serde_json::to_value(SendAddCreditsNudgeEmailRequest {
            credit_type: AddCreditsNudgeCreditType::UsageLimit,
        })
        .unwrap(),
        serde_json::json!({ "credit_type": "usage_limit" })
    );
}

#[test]
fn token_usage_profile_uses_expected_paths() {
    let codex_client = test_client("https://example.test", PathStyle::CodexApi);
    assert_eq!(
        codex_client.token_usage_profile_url(),
        "https://example.test/api/codex/profiles/me"
    );

    let chatgpt_client = test_client("https://chatgpt.com/backend-api", PathStyle::ChatGptApi);
    assert_eq!(
        chatgpt_client.token_usage_profile_url(),
        "https://chatgpt.com/backend-api/wham/profiles/me"
    );
}

#[test]
fn workspace_messages_uses_expected_paths() {
    let codex_client = test_client("https://example.test", PathStyle::CodexApi);
    assert_eq!(
        codex_client.workspace_messages_url(),
        "https://example.test/api/codex/workspace-messages"
    );

    let chatgpt_client = test_client("https://chatgpt.com/backend-api", PathStyle::ChatGptApi);
    assert_eq!(
        chatgpt_client.workspace_messages_url(),
        "https://chatgpt.com/backend-api/wham/workspace-messages"
    );
}

#[tokio::test]
async fn user_settings_request_uses_expected_paths_and_revalidates_cached_responses() {
    let server = MockServer::start().await;
    for (request_path, commit_attribution_enabled) in [
        ("/api/codex/settings/user", true),
        ("/backend-api/wham/settings/user", false),
    ] {
        Mock::given(method("GET"))
            .and(path(request_path))
            .and(header_regex("cache-control", "^no-cache, no-store$"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "commit_attribution_enabled": commit_attribution_enabled,
            })))
            .expect(1)
            .mount(&server)
            .await;
    }

    let codex_response = Client::new(
        server.uri(),
        HttpClientFactory::new(codex_http_client::OutboundProxyPolicy::ReqwestDefault),
    )
    .get_user_settings()
    .await
    .unwrap();
    let chatgpt_response = Client::new(
        format!("{}/backend-api", server.uri()),
        HttpClientFactory::new(codex_http_client::OutboundProxyPolicy::ReqwestDefault),
    )
    .get_user_settings()
    .await
    .unwrap();

    assert_eq!(
        [codex_response, chatgpt_response],
        [
            CodexUserSettingsResponse {
                commit_attribution_enabled: true,
            },
            CodexUserSettingsResponse {
                commit_attribution_enabled: false,
            },
        ]
    );
}

#[test]
fn user_settings_missing_attribution_policy_defaults_to_disabled() {
    assert_eq!(
        serde_json::from_value::<CodexUserSettingsResponse>(serde_json::json!({})).unwrap(),
        CodexUserSettingsResponse {
            commit_attribution_enabled: false,
        }
    );
}

#[test]
fn authenticated_user_settings_client_uses_active_workspace_headers() {
    let auth = CodexAuth::from_chatgpt_tokens_for_testing(
        "e30.e30.c2ln",
        "workspace-123",
        Some("enterprise"),
    )
    .unwrap();
    let client = Client::from_auth(
        "https://chatgpt.com/backend-api",
        &auth,
        HttpClientFactory::new(codex_http_client::OutboundProxyPolicy::ReqwestDefault),
    );
    let headers = client.headers();

    assert_eq!(
        [
            headers
                .get("authorization")
                .and_then(|value| value.to_str().ok()),
            headers
                .get("chatgpt-account-id")
                .and_then(|value| value.to_str().ok()),
        ],
        [Some("Bearer e30.e30.c2ln"), Some("workspace-123")]
    );
}

fn test_client(base_url: &str, path_style: PathStyle) -> Client {
    Client {
        base_url: base_url.to_string(),
        http: RouteAwareClientPool::new(
            HttpClientFactory::new(codex_http_client::OutboundProxyPolicy::ReqwestDefault),
            ClientRouteClass::Api,
        ),
        auth_provider: codex_model_provider::unauthenticated_auth_provider(),
        user_agent: None,
        chatgpt_account_id: None,
        chatgpt_account_is_fedramp: false,
        path_style,
    }
}
