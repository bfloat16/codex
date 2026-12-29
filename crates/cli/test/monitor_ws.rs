use std::process::Stdio;
use std::time::Duration;

use anyhow::Context;
use anyhow::Result;
use codex_utils_cargo_bin::cargo_bin;
use futures::SinkExt;
use futures::StreamExt;
use http::header::SEC_WEBSOCKET_PROTOCOL;
use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio::net::TcpListener;
use tokio::process::Child;
use tokio::process::Command;
use tokio::time::timeout;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::Request;
use tokio_tungstenite::tungstenite::handshake::server::Response;

// Exercise the private producer and the actual CLI together without exporting a
// test-only API from codex-core.
#[path = "../../core/src/tools/handlers/unified_exec/monitor_ws.rs"]
mod monitor_ws;

#[test]
fn validates_input_before_requesting_execution() {
    for ws in [
        json!(["ws://localhost", []]),
        json!({"url": "https://localhost"}),
        json!({"url": "ws:///localhost"}),
        json!({"url": "ws://user:pass@localhost"}),
        json!({"url": "ws://@localhost"}),
        json!({"url": "ws://localhost/a b"}),
        json!({"url": "ws://localhost/\r\n"}),
        json!({"url": "ws://localhost/\u{7f}"}),
        json!({"url": "ws://localhost/é"}),
        json!({"url": "ws://localhost/#fragment"}),
        json!({"url": "ws://host$var/"}),
        json!({"url": "ws://localhost", "protocols": null}),
        json!({"url": "ws://localhost", "protocols": ["foo", "foo"]}),
        json!({"url": "ws://localhost", "protocols": ["foo,bar"]}),
        json!({"url": "ws://localhost", "protocols": ["foo\r\nExtra: value"]}),
        json!({"url": "ws://localhost", "protocols": ["x".repeat(4096)]}),
        json!({"url": "ws://localhost", "headers": {}}),
    ] {
        assert!(monitor_ws::command(&ws).is_err(), "{ws}");
    }
}

#[test]
fn only_the_origin_is_literal_in_the_shell_command() {
    let cmd = monitor_ws::command(&json!({
        "url": "wss://[::1]:444/events?x=$(echo)&y=%PATH%`echo`!z!",
        "protocols": ["!#$%&'*+.^_`|~-"]
    }))
    .unwrap();
    let payload = cmd
        .strip_prefix("codex monitor-ws \"wss://[::1]:444\" ")
        .unwrap();
    assert!(!payload.is_empty() && payload.bytes().all(|b| b.is_ascii_hexdigit()));
}

fn spawn_monitor(home: &TempDir, cmd: &str) -> Result<Child> {
    let binary = cargo_bin("codex")?;
    let bin_dir = binary.parent().context("missing codex directory")?;
    #[cfg(windows)]
    let mut shell = Command::new("cmd.exe");
    #[cfg(windows)]
    shell.args(["/D", "/S", "/C"]).raw_arg(cmd);
    #[cfg(not(windows))]
    let mut shell = Command::new("/bin/sh");
    #[cfg(not(windows))]
    shell.args(["-c", cmd]);
    Ok(shell
        .current_dir(home.path())
        .env("CODEX_HOME", home.path())
        .env("PATH", bin_dir)
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?)
}

#[tokio::test]
async fn rejects_a_payload_that_would_change_the_visible_destination() -> Result<()> {
    let home = TempDir::new()?;
    // ["@other.example/", []] would turn the approved origin into userinfo.
    let cmd = "codex monitor-ws \"ws://localhost\" 5b22406f746865722e6578616d706c652f222c5b5d5d";
    let child = spawn_monitor(&home, cmd)?;
    let output = timeout(Duration::from_secs(20), child.wait_with_output()).await??;
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid WebSocket path"));
    Ok(())
}

#[tokio::test]
async fn streams_events_and_answers_control_frames() -> Result<()> {
    let home = TempDir::new()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let cmd = monitor_ws::command(&json!({
        "url": format!("ws://{addr}/stream?x=$HOME&y=%PATH%"),
        "protocols": ["events", "events.v2"]
    }))
    .map_err(anyhow::Error::msg)?;
    let mut child = spawn_monitor(&home, &cmd)?;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    timeout(Duration::from_secs(20), async {
        let (stream, _) = listener.accept().await?;
        let mut socket = accept_hdr_async(stream, |req: &Request, mut response: Response| {
            assert_eq!(req.uri().to_string(), "/stream?x=$HOME&y=%PATH%");
            assert_eq!(req.headers()[SEC_WEBSOCKET_PROTOCOL], "events, events.v2");
            response
                .headers_mut()
                .insert(SEC_WEBSOCKET_PROTOCOL, "events.v2".parse().unwrap());
            Ok(response)
        })
        .await?;
        socket.send(Message::text("first\r\nsecond")).await?;
        assert_eq!(
            lines.next_line().await?.as_deref(),
            Some("first\\r\\nsecond")
        );
        socket.send(Message::binary(vec![0, 255])).await?;
        assert_eq!(
            lines.next_line().await?.as_deref(),
            Some("[binary frame, 2 bytes]")
        );
        socket.send(Message::Ping(vec![1].into())).await?;
        assert_eq!(
            socket.next().await.transpose()?,
            Some(Message::Pong(vec![1].into()))
        );
        socket.close(/*msg*/ None).await?;
        assert_eq!(socket.next().await.transpose()?, Some(Message::Close(None)));
        let output = child.wait_with_output().await?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(lines.next_line().await?, None);
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn rejects_oversized_text_before_waiting_for_the_payload() -> Result<()> {
    let home = TempDir::new()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let cmd =
        monitor_ws::command(&json!({"url": format!("ws://{addr}")})).map_err(anyhow::Error::msg)?;
    let child = spawn_monitor(&home, &cmd)?;
    let output = timeout(Duration::from_secs(20), async {
        let (stream, _) = listener.accept().await?;
        let mut socket = accept_async(stream).await?;
        let mut header = vec![0x81, 127];
        header.extend_from_slice(&1_048_577_u64.to_be_bytes());
        socket.get_mut().write_all(&header).await?;
        Ok::<_, anyhow::Error>(child.wait_with_output().await?)
    })
    .await??;
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("WebSocket receive failed"));
    Ok(())
}
