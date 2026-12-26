use std::time::Duration;

use codex_app_server_protocol::AccountTokenUsageDailyBucket;
use codex_app_server_protocol::AccountTokenUsageSummary;
use codex_app_server_protocol::GetAccountTokenUsageParams;
use codex_app_server_protocol::GetAccountTokenUsageResponse;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::ThreadUsage;
use codex_app_server_protocol::ThreadUsageBreakdownGroup;
use codex_core::config::Config;
use codex_login::AuthManager;
use codex_protocol::ThreadId;
use serde::Deserialize;
use serde::Serialize;

use super::usage_client::UsageBackendClient;
use super::usage_client::UsageRequestError;
use crate::error_code::INTERNAL_ERROR_CODE;
use crate::error_code::INVALID_REQUEST_ERROR_CODE;

const ACCOUNT_TOKEN_USAGE_FETCH_TIMEOUT: Duration = Duration::from_secs(/*secs*/ 10);
const THREAD_USAGE_FETCH_TIMEOUT: Duration = Duration::from_secs(/*secs*/ 60);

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

#[derive(Debug, Deserialize)]
struct WireTokenUsageProfile {
    stats: WireTokenUsageProfileStats,
}

#[derive(Debug, Deserialize)]
struct WireTokenUsageProfileStats {
    lifetime_tokens: Option<i64>,
    peak_daily_tokens: Option<i64>,
    longest_running_turn_sec: Option<i64>,
    current_streak_days: Option<i64>,
    longest_streak_days: Option<i64>,
    daily_usage_buckets: Option<Vec<WireTokenUsageProfileDailyBucket>>,
}

#[derive(Debug, Deserialize)]
struct WireTokenUsageProfileDailyBucket {
    start_date: String,
    tokens: i64,
}

#[derive(Serialize)]
struct WireThreadUsageQueryRequest<'a> {
    thread_ids: [&'a str; 1],
}

#[derive(Deserialize)]
struct WireThreadUsageQueryResponse {
    threads: Vec<WireThreadUsage>,
}

#[derive(Deserialize)]
struct WireThreadUsage {
    thread_id: String,
    estimated_usage_credits_micros: i64,
    estimated_usage_usd_micros: Option<i64>,
    #[serde(default)]
    groups: Vec<WireThreadUsageBreakdownGroup>,
}

#[derive(Deserialize)]
struct WireThreadUsageBreakdownGroup {
    model: Option<String>,
    reasoning_effort: Option<String>,
    speed: Option<String>,
    estimated_usage_credits_micros: i64,
    net_new_input_tokens: Option<i64>,
    cached_input_tokens: Option<i64>,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    total_tokens: Option<i64>,
}

pub(super) async fn fetch_account_token_usage(
    config: &Config,
    auth_manager: &AuthManager,
    params: Option<GetAccountTokenUsageParams>,
) -> Result<GetAccountTokenUsageResponse, JSONRPCErrorError> {
    let thread_id = params
        .and_then(|params| params.thread_id)
        .map(|thread_id| {
            ThreadId::from_string(&thread_id)
                .map_err(|err| invalid_request(format!("invalid thread id: {err}")))
        })
        .transpose()?;

    let Some(auth) = auth_manager.auth().await else {
        return Err(invalid_request(
            "codex account authentication required to read token usage",
        ));
    };

    if !auth.uses_codex_backend() {
        return Err(invalid_request(
            "chatgpt authentication required to read token usage",
        ));
    }

    let client = UsageBackendClient::from_auth(
        &config.chatgpt_base_url,
        &auth,
        config.http_client_factory(),
    );

    if let Some(thread_id) = thread_id {
        let thread_id = thread_id.to_string();
        let url = client.endpoint_url(
            "/api/codex/usage/thread_usage/query",
            "/wham/usage/thread_usage/query",
        );
        let usage = tokio::time::timeout(
            THREAD_USAGE_FETCH_TIMEOUT,
            fetch_thread_usage(&client, &url, &thread_id),
        )
        .await
        .map_err(|_| internal_error("thread usage fetch timed out"))?;

        let thread_usage = match usage {
            Ok(usage) => Some(map_thread_usage(usage)),
            Err(err) if matches!(err.status().map(|status| status.as_u16()), Some(403 | 404)) => {
                None
            }
            Err(err) => {
                return Err(internal_error(format!(
                    "failed to fetch thread usage: {err}"
                )));
            }
        };

        return Ok(GetAccountTokenUsageResponse {
            summary: AccountTokenUsageSummary {
                lifetime_tokens: None,
                peak_daily_tokens: None,
                longest_running_turn_sec: None,
                current_streak_days: None,
                longest_streak_days: None,
            },
            daily_usage_buckets: None,
            thread_usage,
        });
    }

    let url = client.endpoint_url("/api/codex/profiles/me", "/wham/profiles/me");
    let profile = tokio::time::timeout(
        ACCOUNT_TOKEN_USAGE_FETCH_TIMEOUT,
        client.get_json::<WireTokenUsageProfile>(&url, &[]),
    )
    .await
    .map_err(|_| internal_error("token usage profile fetch timed out"))?
    .map_err(|err| internal_error(format!("failed to fetch token usage profile: {err}")))?;

    Ok(map_token_usage_profile(profile))
}

async fn fetch_thread_usage(
    client: &UsageBackendClient,
    url: &str,
    thread_id: &str,
) -> Result<WireThreadUsage, UsageRequestError> {
    let response: WireThreadUsageQueryResponse = client
        .post_json(
            url,
            &WireThreadUsageQueryRequest {
                thread_ids: [thread_id],
            },
        )
        .await?;
    response
        .threads
        .into_iter()
        .find(|usage| usage.thread_id == thread_id)
        .ok_or_else(|| {
            UsageRequestError::Other(anyhow::anyhow!(
                "thread usage response did not contain requested thread {thread_id}"
            ))
        })
}

fn map_thread_usage(usage: WireThreadUsage) -> ThreadUsage {
    ThreadUsage {
        thread_id: usage.thread_id,
        estimated_usage_credits_micros: usage.estimated_usage_credits_micros,
        estimated_usage_usd_micros: usage.estimated_usage_usd_micros,
        groups: usage
            .groups
            .into_iter()
            .map(|group| ThreadUsageBreakdownGroup {
                model: group.model,
                reasoning_effort: group.reasoning_effort,
                speed: group.speed,
                estimated_usage_credits_micros: group.estimated_usage_credits_micros,
                net_new_input_tokens: group.net_new_input_tokens,
                cached_input_tokens: group.cached_input_tokens,
                input_tokens: group.input_tokens,
                output_tokens: group.output_tokens,
                total_tokens: group.total_tokens,
            })
            .collect(),
    }
}

fn map_token_usage_profile(profile: WireTokenUsageProfile) -> GetAccountTokenUsageResponse {
    let stats = profile.stats;
    GetAccountTokenUsageResponse {
        summary: AccountTokenUsageSummary {
            lifetime_tokens: stats.lifetime_tokens,
            peak_daily_tokens: stats.peak_daily_tokens,
            longest_running_turn_sec: stats.longest_running_turn_sec,
            current_streak_days: stats.current_streak_days,
            longest_streak_days: stats.longest_streak_days,
        },
        daily_usage_buckets: stats.daily_usage_buckets.map(|buckets| {
            buckets
                .into_iter()
                .map(|bucket| AccountTokenUsageDailyBucket {
                    start_date: bucket.start_date,
                    tokens: bucket.tokens,
                })
                .collect()
        }),
        thread_usage: None,
    }
}
