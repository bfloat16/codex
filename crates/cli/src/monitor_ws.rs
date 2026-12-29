use std::collections::HashSet;
use std::io::Write;

use anyhow::Context;
use anyhow::ensure;
use codex_http_client::build_rustls_client_config_with_custom_ca;
use futures::SinkExt;
use futures::StreamExt;
use http::HeaderName;
use http::header::SEC_WEBSOCKET_PROTOCOL;
use tokio_tungstenite::Connector;
use tokio_tungstenite::connect_async_tls_with_config;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use url::Position;
use url::Url;

const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

#[derive(Debug, clap::Args)]
pub(super) struct MonitorWs {
    origin: String,
    payload: String,
}

impl MonitorWs {
    pub(super) async fn run(self) -> anyhow::Result<()> {
        // The core handler sends hex-encoded JSON [path_and_query, protocols].
        // Only the visible origin argument may determine where we connect.
        ensure!(
            self.origin.len() <= 300
                && self
                    .origin
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b":/._-[]".contains(&byte)),
            "invalid WebSocket origin"
        );
        ensure!(
            self.payload.len() <= 2 * 3072
                && self.payload.len().is_multiple_of(2)
                && self.payload.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "invalid WebSocket payload"
        );
        let bytes = (0..self.payload.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&self.payload[i..i + 2], /*radix*/ 16))
            .collect::<Result<Vec<_>, _>>()?;
        let (path, protocols): (String, Vec<String>) =
            serde_json::from_slice(&bytes).context("invalid WebSocket payload")?;
        ensure!(
            path.starts_with('/')
                && path.bytes().all(|byte| byte.is_ascii_graphic())
                && !path.contains(['\\', '#']),
            "invalid WebSocket path"
        );
        let address = format!("{}{path}", self.origin);
        let url = Url::parse(&address).context("invalid WebSocket URL")?;
        ensure!(
            matches!(url.scheme(), "ws" | "wss")
                && url.as_str() == address
                && url[..Position::BeforePath] == self.origin,
            "invalid WebSocket URL or origin"
        );
        let mut request = url.as_str().into_client_request()?;
        if !protocols.is_empty() {
            let mut seen = HashSet::new();
            for protocol in &protocols {
                ensure!(
                    HeaderName::from_bytes(protocol.as_bytes()).is_ok() && seen.insert(protocol),
                    "invalid or duplicate WebSocket subprotocol"
                );
            }
            request
                .headers_mut()
                .insert(SEC_WEBSOCKET_PROTOCOL, protocols.join(", ").parse()?);
        }

        let connector = if url.scheme() == "wss" {
            Some(Connector::Rustls(
                build_rustls_client_config_with_custom_ca()?,
            ))
        } else {
            None
        };
        let config = WebSocketConfig::default()
            .max_frame_size(Some(MAX_MESSAGE_BYTES))
            .max_message_size(Some(MAX_MESSAGE_BYTES));
        let (mut socket, _) = connect_async_tls_with_config(
            request,
            Some(config),
            /*disable_nagle*/ false,
            connector,
        )
        .await
        .context("WebSocket connection failed")?;

        let mut stdout = std::io::stdout();
        while let Some(message) = socket.next().await {
            match message.context("WebSocket receive failed")? {
                Message::Text(text) => {
                    let mut line = String::with_capacity(text.len());
                    for ch in text.chars() {
                        if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
                            line.extend(ch.escape_debug());
                        } else {
                            line.push(ch);
                        }
                    }
                    writeln!(stdout, "{line}")?;
                }
                Message::Binary(bytes) => {
                    writeln!(stdout, "[binary frame, {} bytes]", bytes.len())?
                }
                // Tungstenite queues these replies automatically.
                Message::Ping(_) => {
                    socket.flush().await?;
                    continue;
                }
                Message::Close(_) => {
                    socket.flush().await?;
                    break;
                }
                Message::Pong(_) | Message::Frame(_) => continue,
            }
            stdout.flush()?;
        }
        Ok(())
    }
}
