use std::collections::HashSet;
use std::fmt::Write;

use http::HeaderName;
use serde::Deserialize;
use serde_json::Value;
use url::Position;
use url::Url;

// Leave room for the origin and shell wrapper under cmd.exe's 8191-character limit.
const MAX_PAYLOAD_BYTES: usize = 3072;
const INVALID_URL: &str = "ws.url must be an ASCII ws:// or wss:// URL without userinfo, whitespace, control characters or a fragment";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebSocket<'a> {
    url: &'a str,
    #[serde(default, borrow)]
    protocols: Vec<&'a str>,
}

pub(super) fn command(ws: &Value) -> Result<String, String> {
    if !ws.is_object() {
        return Err("ws must be an object".into());
    }
    let WebSocket { url, protocols } = WebSocket::deserialize(ws)
        .map_err(|_| "ws requires a string url and optionally an array of string protocols")?;
    // Check the raw authority before URL normalization can remove empty userinfo,
    // extra slashes, or control characters.
    let authority = url
        .strip_prefix("ws://")
        .or_else(|| url.strip_prefix("wss://"))
        .and_then(|rest| rest.split(['/', '?']).next())
        .ok_or(INVALID_URL)?;
    if url.len() > MAX_PAYLOAD_BYTES
        || !url.bytes().all(|byte| byte.is_ascii_graphic())
        || url.contains(['\\', '#'])
        || authority.is_empty()
        || authority.contains('@')
        || authority.ends_with(':')
    {
        return Err(INVALID_URL.into());
    }
    let url = Url::parse(url).map_err(|_| INVALID_URL)?;
    let origin = &url[..Position::BeforePath];
    if origin.len() > 300
        || !origin
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b":/._-[]".contains(&byte))
    {
        return Err(INVALID_URL.into());
    }

    // Header names and WebSocket subprotocols have the same HTTP token grammar.
    // Preserve case and order for negotiation.
    let mut seen = HashSet::new();
    let mut remaining = MAX_PAYLOAD_BYTES;
    for protocol in &protocols {
        remaining = remaining
            .checked_sub(protocol.len() + 3)
            .ok_or("ws protocols are too long")?;
        if HeaderName::from_bytes(protocol.as_bytes()).is_err() || !seen.insert(protocol) {
            return Err("ws.protocols must contain unique RFC 6455 tokens".into());
        }
    }

    // Only the allowlisted origin is literal in the shell command. Quote it to
    // prevent IPv6 brackets from being interpreted as a glob by POSIX shells.
    let payload = serde_json::to_vec(&(&url[Position::BeforePath..], protocols))
        .map_err(|_| "could not encode WebSocket monitor arguments")?;
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err("ws URL and protocols are too long".into());
    }
    let mut command = format!("codex monitor-ws \"{origin}\" ");
    for byte in payload {
        write!(command, "{byte:02x}").map_err(|err| err.to_string())?;
    }
    Ok(command)
}
