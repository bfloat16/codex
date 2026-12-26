use std::collections::HashMap;

use anyhow::Result;
use codex_app_server_protocol::GetAccountRateLimitsParams;
use codex_app_server_protocol::GetAccountRateLimitsResponse;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::RateLimitResetCreditsSummary;
use codex_app_server_protocol::RateLimitSnapshot as ApiRateLimitSnapshot;
use codex_core::config::Config;
use codex_login::AuthManager;
use codex_protocol::account::PlanType as AccountPlanType;
use codex_protocol::protocol::CreditsSnapshot;
use codex_protocol::protocol::RateLimitReachedType;
use codex_protocol::protocol::RateLimitSnapshot;
use codex_protocol::protocol::RateLimitWindow;
use codex_protocol::protocol::SpendControlLimitSnapshot;
use http::header::HeaderValue;
use serde::Deserialize;
use serde_json::Value;

use super::rate_limit_resets;
use super::usage_client::UsageBackendClient;
use crate::error_code::INTERNAL_ERROR_CODE;
use crate::error_code::INVALID_REQUEST_ERROR_CODE;

fn invalid_request(message: impl Into<String>) -> JSONRPCErrorError {
    JSONRPCErrorError {
        code: INVALID_REQUEST_ERROR_CODE,
        message: message.into(),
        data: None,
    }
}

fn internal_error(message: impl Into<String>) -> JSONRPCErrorError {
    JSONRPCErrorError {
        code: INTERNAL_ERROR_CODE,
        message: message.into(),
        data: None,
    }
}

pub(super) async fn fetch_account_rate_limits(
    config: &Config,
    auth_manager: &AuthManager,
    params: GetAccountRateLimitsParams,
) -> Result<GetAccountRateLimitsResponse, JSONRPCErrorError> {
    let Some(auth) = auth_manager.auth().await else {
        return Err(invalid_request(
            "codex account authentication required to read rate limits",
        ));
    };

    if !auth.uses_codex_backend() {
        return Err(invalid_request(
            "chatgpt authentication required to read rate limits",
        ));
    }

    let client = UsageBackendClient::from_auth(
        &config.chatgpt_base_url,
        &auth,
        config.http_client_factory(),
    );
    let usage_url = client.endpoint_url("/api/codex/usage", "/wham/usage");
    let extra_headers = if params.supports_luna_reserve {
        vec![("x-openai-codex-luna-reserve", HeaderValue::from_static("1"))]
    } else {
        Vec::new()
    };

    let (payload_result, detailed_rate_limit_reset_credits) = tokio::join!(
        client.get_json::<WireUsagePayload>(&usage_url, &extra_headers),
        async {
            if params.exclude_reset_credit_details {
                None
            } else {
                rate_limit_resets::fetch_detailed_rate_limit_reset_credits(&client).await
            }
        }
    );

    let payload = payload_result
        .map_err(|err| internal_error(format!("failed to fetch codex rate limits: {err}")))?;

    let matches_active_account = !auth.is_fedramp_account()
        && payload.account_id.is_some()
        && payload.account_id == auth.get_account_id()
        && payload.user_id.is_some()
        && payload.user_id == auth.get_chatgpt_user_id();

    build_rate_limits_response(
        payload,
        detailed_rate_limit_reset_credits,
        matches_active_account,
    )
    .map_err(|err| internal_error(format!("failed to fetch codex rate limits: {err}")))
}

fn build_rate_limits_response(
    payload: WireUsagePayload,
    detailed_rate_limit_reset_credits: Option<RateLimitResetCreditsSummary>,
    matches_active_account: bool,
) -> Result<GetAccountRateLimitsResponse> {
    let ordinary_usage_allowed = payload
        .rate_limit
        .as_ref()
        .map(|limit| limit.allowed)
        .filter(|_| matches_active_account);
    let plan_type = Some(map_plan_type(payload.plan_type));
    let rate_limit_reached_type = payload
        .rate_limit_reached_type
        .and_then(|details| map_rate_limit_reached_type(details.kind));

    let mut snapshots = vec![make_rate_limit_snapshot(
        Some("codex".to_string()),
        /*limit_name*/ None,
        /*normal_model_slug*/ None,
        payload.rate_limit,
        payload.credits,
        payload.spend_control,
        plan_type,
        rate_limit_reached_type,
    )];

    if let Some(additional) = payload.additional_rate_limits {
        snapshots.extend(additional.into_iter().map(|details| {
            make_rate_limit_snapshot(
                Some(details.metered_feature),
                Some(details.limit_name),
                details.normal_model_slug,
                details.rate_limit,
                /*credits*/ None,
                /*spend_control*/ None,
                plan_type,
                /*rate_limit_reached_type*/ None,
            )
        }));
    }

    if snapshots.is_empty() {
        anyhow::bail!("no snapshots returned");
    }

    let rate_limits_by_limit_id: HashMap<String, ApiRateLimitSnapshot> = snapshots
        .iter()
        .cloned()
        .map(|snapshot| {
            let limit_id = snapshot
                .limit_id
                .clone()
                .unwrap_or_else(|| "codex".to_string());
            (limit_id, ApiRateLimitSnapshot::from(snapshot))
        })
        .collect();

    let primary_snapshot = snapshots
        .iter()
        .find(|snapshot| snapshot.limit_id.as_deref() == Some("codex"))
        .cloned()
        .unwrap_or_else(|| snapshots[0].clone());

    let rate_limit_reset_credits = detailed_rate_limit_reset_credits.or_else(|| {
        payload
            .rate_limit_reset_credits
            .map(|summary| RateLimitResetCreditsSummary {
                available_count: summary.available_count,
                credits: None,
            })
    });

    Ok(GetAccountRateLimitsResponse {
        ordinary_usage_allowed,
        rate_limits: ApiRateLimitSnapshot::from(primary_snapshot),
        rate_limits_by_limit_id: Some(rate_limits_by_limit_id),
        rate_limit_reset_credits,
        account_id: payload.account_id,
        rate_limit_upsell: payload.rate_limit_upsell.filter(|_| matches_active_account),
    })
}

#[allow(clippy::too_many_arguments)]
fn make_rate_limit_snapshot(
    limit_id: Option<String>,
    limit_name: Option<String>,
    normal_model_slug: Option<String>,
    rate_limit: Option<WireRateLimitStatusDetails>,
    credits: Option<WireCreditStatusDetails>,
    spend_control: Option<WireSpendControlStatusDetails>,
    plan_type: Option<AccountPlanType>,
    rate_limit_reached_type: Option<RateLimitReachedType>,
) -> RateLimitSnapshot {
    let (primary, secondary) = match rate_limit {
        Some(details) => (
            details.primary_window.map(map_rate_limit_window),
            details.secondary_window.map(map_rate_limit_window),
        ),
        None => (None, None),
    };
    let spend_control_reached = spend_control.as_ref().map(|details| details.reached);
    let individual_limit = spend_control
        .and_then(|details| details.individual_limit)
        .map(map_individual_limit);

    RateLimitSnapshot {
        limit_id,
        limit_name,
        normal_model_slug,
        primary,
        secondary,
        credits: credits.map(map_credits),
        individual_limit,
        spend_control_reached,
        plan_type,
        rate_limit_reached_type,
    }
}

fn map_rate_limit_window(snapshot: WireRateLimitWindowSnapshot) -> RateLimitWindow {
    let window_minutes = if snapshot.limit_window_seconds <= 0 {
        None
    } else {
        Some((i64::from(snapshot.limit_window_seconds) + 59) / 60)
    };
    RateLimitWindow {
        used_percent: f64::from(snapshot.used_percent),
        window_minutes,
        resets_at: Some(i64::from(snapshot.reset_at)),
    }
}

fn map_credits(details: WireCreditStatusDetails) -> CreditsSnapshot {
    CreditsSnapshot {
        has_credits: details.has_credits,
        unlimited: details.unlimited,
        balance: details.balance,
    }
}

fn map_individual_limit(details: WireSpendControlLimitDetails) -> SpendControlLimitSnapshot {
    SpendControlLimitSnapshot {
        limit: details.limit,
        used: details.used,
        remaining_percent: details.remaining_percent,
        resets_at: i64::from(details.reset_at),
    }
}

fn map_rate_limit_reached_type(kind: WireRateLimitReachedKind) -> Option<RateLimitReachedType> {
    match kind {
        WireRateLimitReachedKind::RateLimitReached => Some(RateLimitReachedType::RateLimitReached),
        WireRateLimitReachedKind::WorkspaceOwnerCreditsDepleted => {
            Some(RateLimitReachedType::WorkspaceOwnerCreditsDepleted)
        }
        WireRateLimitReachedKind::WorkspaceMemberCreditsDepleted => {
            Some(RateLimitReachedType::WorkspaceMemberCreditsDepleted)
        }
        WireRateLimitReachedKind::WorkspaceOwnerUsageLimitReached => {
            Some(RateLimitReachedType::WorkspaceOwnerUsageLimitReached)
        }
        WireRateLimitReachedKind::WorkspaceMemberUsageLimitReached => {
            Some(RateLimitReachedType::WorkspaceMemberUsageLimitReached)
        }
        WireRateLimitReachedKind::Unknown => None,
    }
}

fn map_plan_type(plan_type: WirePlanType) -> AccountPlanType {
    match plan_type {
        WirePlanType::Free => AccountPlanType::Free,
        WirePlanType::Go => AccountPlanType::Go,
        WirePlanType::Plus => AccountPlanType::Plus,
        WirePlanType::Pro => AccountPlanType::Pro,
        WirePlanType::ProLite => AccountPlanType::ProLite,
        WirePlanType::Team => AccountPlanType::Team,
        WirePlanType::SelfServeBusinessProLite => AccountPlanType::SelfServeBusinessProLite,
        WirePlanType::SelfServeBusinessUsageBased => AccountPlanType::SelfServeBusinessUsageBased,
        WirePlanType::Business => AccountPlanType::Business,
        WirePlanType::Ent26 => AccountPlanType::Ent26,
        WirePlanType::EnterpriseCbpAutomation => AccountPlanType::EnterpriseCbpAutomation,
        WirePlanType::EnterpriseCbpUsageBased => AccountPlanType::EnterpriseCbpUsageBased,
        WirePlanType::Enterprise => AccountPlanType::Enterprise,
        WirePlanType::Edu | WirePlanType::Education => AccountPlanType::Edu,
        WirePlanType::EduPlus => AccountPlanType::EduPlus,
        WirePlanType::EduPro => AccountPlanType::EduPro,
        WirePlanType::Guest
        | WirePlanType::FreeWorkspace
        | WirePlanType::Quorum
        | WirePlanType::K12
        | WirePlanType::Unknown => AccountPlanType::Unknown,
    }
}

#[derive(Debug, Deserialize)]
struct WireUsagePayload {
    #[serde(default)]
    plan_type: WirePlanType,
    #[serde(default)]
    rate_limit: Option<WireRateLimitStatusDetails>,
    #[serde(default)]
    credits: Option<WireCreditStatusDetails>,
    #[serde(default)]
    spend_control: Option<WireSpendControlStatusDetails>,
    #[serde(default)]
    additional_rate_limits: Option<Vec<WireAdditionalRateLimitDetails>>,
    #[serde(default)]
    rate_limit_reached_type: Option<WireRateLimitReachedType>,
    #[serde(default)]
    rate_limit_reset_credits: Option<WireRateLimitResetCreditsSummary>,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    rate_limit_upsell: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct WireRateLimitStatusDetails {
    #[serde(default)]
    allowed: bool,
    #[serde(default)]
    primary_window: Option<WireRateLimitWindowSnapshot>,
    #[serde(default)]
    secondary_window: Option<WireRateLimitWindowSnapshot>,
}

#[derive(Debug, Deserialize)]
struct WireRateLimitWindowSnapshot {
    used_percent: i32,
    limit_window_seconds: i32,
    reset_at: i32,
}

#[derive(Debug, Deserialize)]
struct WireCreditStatusDetails {
    has_credits: bool,
    unlimited: bool,
    #[serde(default)]
    balance: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireSpendControlStatusDetails {
    reached: bool,
    #[serde(default)]
    individual_limit: Option<WireSpendControlLimitDetails>,
}

#[derive(Debug, Deserialize)]
struct WireSpendControlLimitDetails {
    limit: String,
    used: String,
    remaining_percent: i32,
    reset_at: i32,
}

#[derive(Debug, Deserialize)]
struct WireAdditionalRateLimitDetails {
    limit_name: String,
    metered_feature: String,
    #[serde(default)]
    rate_limit: Option<WireRateLimitStatusDetails>,
    #[serde(default)]
    normal_model_slug: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireRateLimitReachedType {
    #[serde(rename = "type")]
    kind: WireRateLimitReachedKind,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
enum WireRateLimitReachedKind {
    #[serde(rename = "rate_limit_reached")]
    RateLimitReached,
    #[serde(rename = "workspace_owner_credits_depleted")]
    WorkspaceOwnerCreditsDepleted,
    #[serde(rename = "workspace_member_credits_depleted")]
    WorkspaceMemberCreditsDepleted,
    #[serde(rename = "workspace_owner_usage_limit_reached")]
    WorkspaceOwnerUsageLimitReached,
    #[serde(rename = "workspace_member_usage_limit_reached")]
    WorkspaceMemberUsageLimitReached,
    #[serde(other)]
    #[default]
    Unknown,
}

#[derive(Debug, Deserialize)]
struct WireRateLimitResetCreditsSummary {
    available_count: i64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
enum WirePlanType {
    #[serde(rename = "guest")]
    Guest,
    #[serde(rename = "free")]
    Free,
    #[serde(rename = "go")]
    Go,
    #[serde(rename = "plus")]
    Plus,
    #[serde(rename = "pro")]
    Pro,
    #[serde(rename = "prolite")]
    ProLite,
    #[serde(rename = "free_workspace")]
    FreeWorkspace,
    #[serde(rename = "team")]
    Team,
    #[serde(rename = "self_serve_business_prolite")]
    SelfServeBusinessProLite,
    #[serde(rename = "self_serve_business_usage_based")]
    SelfServeBusinessUsageBased,
    #[serde(rename = "business")]
    Business,
    #[serde(rename = "ent26")]
    Ent26,
    #[serde(rename = "enterprise_cbp_automation")]
    EnterpriseCbpAutomation,
    #[serde(rename = "enterprise_cbp_usage_based")]
    EnterpriseCbpUsageBased,
    #[serde(rename = "education")]
    Education,
    #[serde(rename = "quorum")]
    Quorum,
    #[serde(rename = "k12")]
    K12,
    #[serde(rename = "enterprise")]
    Enterprise,
    #[serde(rename = "edu")]
    Edu,
    #[serde(rename = "edu_plus")]
    EduPlus,
    #[serde(rename = "edu_pro")]
    EduPro,
    #[serde(other)]
    #[default]
    Unknown,
}

#[cfg(test)]
#[path = "../../../test/request_processors/rate_limits_tests.rs"]
mod tests;
