use http::HeaderValue;
use pretty_assertions::assert_eq;

use super::*;

#[test]
fn agent_plugin_oauth_stops_only_for_sensitive_headers() {
    assert_eq!(
        policy(
            StreamableHttpRedirectMode::AgentPluginV1,
            /*has_configured_headers*/ true,
            /*has_authorization*/ false,
        ),
        HttpRedirectPolicy::Stop
    );
    assert_eq!(
        policy(
            StreamableHttpRedirectMode::AgentPluginV1,
            /*has_configured_headers*/ false,
            /*has_authorization*/ true,
        ),
        HttpRedirectPolicy::Stop
    );
    assert_eq!(
        policy(
            StreamableHttpRedirectMode::AgentPluginV1,
            /*has_configured_headers*/ false,
            /*has_authorization*/ false,
        ),
        HttpRedirectPolicy::Follow
    );
    assert_eq!(
        policy(
            StreamableHttpRedirectMode::Legacy,
            /*has_configured_headers*/ true,
            /*has_authorization*/ true,
        ),
        HttpRedirectPolicy::Follow
    );
}

fn policy(
    mode: StreamableHttpRedirectMode,
    has_configured_headers: bool,
    has_authorization: bool,
) -> HttpRedirectPolicy {
    let mut headers = HeaderMap::new();
    if has_authorization {
        headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer secret"));
    }
    oauth_redirect_policy(
        mode,
        &headers,
        has_configured_headers,
        HttpRedirectPolicy::Follow,
    )
}
