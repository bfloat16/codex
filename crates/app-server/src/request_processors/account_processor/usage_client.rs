use std::fmt;

use anyhow::Result;
use codex_http_client::ClientRouteClass;
use codex_http_client::HttpClientFactory;
use codex_http_client::RouteAwareClientPool;
use codex_login::CodexAuth;
use codex_login::default_client::get_codex_user_agent;
use codex_model_provider::auth_provider_from_auth;
use http::Method;
use http::StatusCode;
use http::header::CONTENT_TYPE;
use http::header::HeaderMap;
use http::header::HeaderValue;
use http::header::USER_AGENT;
use serde::Serialize;
use serde::de::DeserializeOwned;

#[derive(Debug)]
pub(super) enum UsageRequestError {
    UnexpectedStatus {
        method: String,
        url: String,
        status: StatusCode,
        content_type: String,
        body: String,
    },
    Other(anyhow::Error),
}

impl UsageRequestError {
    pub(super) fn status(&self) -> Option<StatusCode> {
        match self {
            Self::UnexpectedStatus { status, .. } => Some(*status),
            Self::Other(_) => None,
        }
    }
}

impl fmt::Display for UsageRequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedStatus {
                method,
                url,
                status,
                content_type,
                body,
            } => write!(
                f,
                "{method} {url} failed: {status}; content-type={content_type}; body={body}"
            ),
            Self::Other(err) => write!(f, "{err}"),
        }
    }
}

impl From<anyhow::Error> for UsageRequestError {
    fn from(err: anyhow::Error) -> Self {
        Self::Other(err)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PathStyle {
    CodexApi,
    ChatGptApi,
}

pub(super) struct UsageBackendClient {
    base_url: String,
    path_style: PathStyle,
    http: RouteAwareClientPool,
    base_headers: HeaderMap,
}

impl UsageBackendClient {
    pub(super) fn from_auth(
        base_url: &str,
        auth: &CodexAuth,
        http_client_factory: HttpClientFactory,
    ) -> Self {
        let (base_url, path_style) = normalize_base_url(base_url);
        let http = RouteAwareClientPool::with_chatgpt_cloudflare_cookies_without_request_logging(
            http_client_factory,
            ClientRouteClass::Api,
        );
        let user_agent = HeaderValue::from_str(&get_codex_user_agent())
            .unwrap_or_else(|_| HeaderValue::from_static("codex-cli"));
        let mut base_headers = HeaderMap::new();
        base_headers.insert(USER_AGENT, user_agent);
        auth_provider_from_auth(auth).add_auth_headers(&mut base_headers);
        Self {
            base_url,
            path_style,
            http,
            base_headers,
        }
    }

    pub(super) fn endpoint_url(&self, codex_suffix: &str, wham_suffix: &str) -> String {
        match self.path_style {
            PathStyle::CodexApi => format!("{}{codex_suffix}", self.base_url),
            PathStyle::ChatGptApi => format!("{}{wham_suffix}", self.base_url),
        }
    }

    fn base_headers(&self) -> HeaderMap {
        self.base_headers.clone()
    }

    pub(super) async fn get_json<T: DeserializeOwned>(
        &self,
        url: &str,
        extra_headers: &[(&'static str, HeaderValue)],
    ) -> Result<T, UsageRequestError> {
        let mut headers = self.base_headers();
        for (name, value) in extra_headers {
            headers.insert(*name, value.clone());
        }
        let req = self.http.request(Method::GET, url).headers(headers);
        let (body, content_type) = exec_request(req, "GET", url).await?;
        decode_json(url, &content_type, &body)
    }

    pub(super) async fn post_json<B: Serialize, T: DeserializeOwned>(
        &self,
        url: &str,
        payload: &B,
    ) -> Result<T, UsageRequestError> {
        let req = self
            .http
            .request(Method::POST, url)
            .headers(self.base_headers())
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .json(payload);
        let (body, content_type) = exec_request(req, "POST", url).await?;
        decode_json(url, &content_type, &body)
    }
}

#[cfg(test)]
pub(super) fn build_endpoint_url(base_url: &str, codex_suffix: &str, wham_suffix: &str) -> String {
    let (normalized, path_style) = normalize_base_url(base_url);
    match path_style {
        PathStyle::CodexApi => format!("{normalized}{codex_suffix}"),
        PathStyle::ChatGptApi => format!("{normalized}{wham_suffix}"),
    }
}

fn normalize_base_url(base_url: &str) -> (String, PathStyle) {
    let mut normalized = base_url.trim_end_matches('/').to_string();
    if (normalized.starts_with("https://chatgpt.com")
        || normalized.starts_with("https://chat.openai.com"))
        && !normalized.contains("/backend-api")
    {
        normalized.push_str("/backend-api");
    }
    let path_style = if normalized.contains("/backend-api") {
        PathStyle::ChatGptApi
    } else {
        PathStyle::CodexApi
    };
    (normalized, path_style)
}

async fn exec_request(
    req: codex_http_client::RouteAwareRequestBuilder,
    method: &str,
    url: &str,
) -> Result<(String, String), UsageRequestError> {
    let res = req.send().await.map_err(anyhow::Error::from)?;
    let status = res.status();
    let content_type = res
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let body = res.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(UsageRequestError::UnexpectedStatus {
            method: method.to_string(),
            url: url.to_string(),
            status,
            content_type,
            body,
        });
    }
    Ok((body, content_type))
}

fn decode_json<T: DeserializeOwned>(
    url: &str,
    content_type: &str,
    body: &str,
) -> Result<T, UsageRequestError> {
    serde_json::from_str::<T>(body).map_err(|err| {
        UsageRequestError::Other(anyhow::anyhow!(
            "Decode error for {url}: {err}; content-type={content_type}; body={body}"
        ))
    })
}
