use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::task::Context;
use std::task::Poll;

use codex_exec_server_protocol::JSONRPCRequest;
use codex_exec_server_protocol::RequestId;
use futures::channel::mpsc as futures_mpsc;
use futures::task::AtomicWaker;
use pretty_assertions::assert_eq;
use tokio::net::TcpListener;
use tokio::time::timeout;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::connect_async;

use super::*;

#[tokio::test]
async fn stdio_connection_accepts_message_at_size_limit() -> anyhow::Result<()> {
    let message = test_jsonrpc_message();
    let encoded = serde_json::to_string(&message)?;
    let max_message_len = encoded.len();

    for line_ending in [b"\n".as_slice(), b"\r\n".as_slice()] {
        let (reader, mut peer) =
            tokio::io::duplex(max_message_len.saturating_add(line_ending.len()));
        let mut connection = JsonRpcConnection::from_stdio_with_max_message_len(
            reader,
            tokio::io::sink(),
            "test stdio peer".to_string(),
            max_message_len,
        );

        peer.write_all(encoded.as_bytes()).await?;
        peer.write_all(line_ending).await?;
        let event = timeout(Duration::from_secs(1), connection.incoming_rx.recv())
            .await?
            .expect("stdio connection should report the message");
        match event {
            JsonRpcConnectionEvent::QueuedRequest { request, .. } => {
                assert_eq!(JSONRPCMessage::Request(request), message)
            }
            event => anyhow::bail!("expected JSON-RPC message, got {event:?}"),
        }

        drop(peer);
        drop(connection);
    }

    Ok(())
}

#[tokio::test]
async fn stdio_connection_rejects_overlong_unterminated_message() -> anyhow::Result<()> {
    let max_message_len: usize = 32;
    let (reader, mut peer) = tokio::io::duplex(max_message_len.saturating_add(1));
    let mut connection = JsonRpcConnection::from_stdio_with_max_message_len(
        reader,
        tokio::io::sink(),
        "hostile stdio peer".to_string(),
        max_message_len,
    );
    let overlong_message = vec![b'x'; max_message_len + 1];

    peer.write_all(&overlong_message).await?;
    let event = timeout(Duration::from_secs(1), connection.incoming_rx.recv())
        .await?
        .expect("stdio connection should report the framing violation");
    match event {
        JsonRpcConnectionEvent::Disconnected { reason } => assert_eq!(
            reason,
            Some(
                "JSON-RPC message from hostile stdio peer exceeds maximum length of 32 bytes"
                    .to_string()
            )
        ),
        event => anyhow::bail!("expected stdio disconnect, got {event:?}"),
    }

    drop(peer);
    drop(connection);
    Ok(())
}

#[tokio::test]
async fn websocket_connection_sends_configured_ping() -> anyhow::Result<()> {
    let (client_websocket, mut server_websocket) = websocket_pair().await?;
    let connection = JsonRpcConnection::from_websocket_stream(
        client_websocket,
        "test".into(),
        Some(WEBSOCKET_KEEPALIVE_INTERVAL),
    );

    let message = timeout(Duration::from_secs(1), server_websocket.next())
        .await?
        .expect("websocket should stay open")?;
    assert!(matches!(message, Message::Ping(_)));

    drop(connection);
    Ok(())
}

#[tokio::test]
async fn websocket_connection_ignores_server_pong() -> anyhow::Result<()> {
    let (client_websocket, mut server_websocket) = websocket_pair().await?;
    let mut connection = JsonRpcConnection::from_websocket(client_websocket, "test".into());

    server_websocket
        .send(Message::Pong(b"check".to_vec().into()))
        .await?;
    assert!(
        timeout(Duration::from_millis(50), connection.incoming_rx.recv())
            .await
            .is_err()
    );

    drop(connection);
    Ok(())
}

#[tokio::test]
async fn websocket_connection_reports_server_close() -> anyhow::Result<()> {
    let (client_websocket, mut server_websocket) = websocket_pair().await?;
    let mut connection = JsonRpcConnection::from_websocket(client_websocket, "test".into());

    server_websocket.close(None).await?;
    assert!(matches!(
        timeout(Duration::from_secs(1), connection.incoming_rx.recv()).await?,
        Some(JsonRpcConnectionEvent::Disconnected { reason: None })
    ));

    drop(connection);
    Ok(())
}

#[tokio::test]
async fn websocket_connection_accepts_binary_jsonrpc_message() -> anyhow::Result<()> {
    let (client_websocket, mut server_websocket) = websocket_pair().await?;
    let mut connection = JsonRpcConnection::from_websocket(client_websocket, "test".into());
    let message = JSONRPCMessage::Request(JSONRPCRequest {
        id: RequestId::Integer(1),
        method: "test".to_string(),
        params: None,
        trace: None,
    });

    server_websocket
        .send(Message::Binary(serde_json::to_vec(&message)?.into()))
        .await?;
    let Some(JsonRpcConnectionEvent::QueuedRequest { request, .. }) =
        timeout(Duration::from_secs(1), connection.incoming_rx.recv()).await?
    else {
        anyhow::bail!("expected a queued JSON-RPC request");
    };
    assert_eq!(JSONRPCMessage::Request(request), message);

    drop(connection);
    Ok(())
}

#[tokio::test]
async fn websocket_connection_keeps_outbound_message_while_send_is_backpressured()
-> anyhow::Result<()> {
    let (websocket, control, mut outbound_rx) =
        ControlledWebSocket::new(/*write_ready*/ false);
    let mut connection = JsonRpcConnection::from_websocket_stream(
        websocket,
        "test".into(),
        /*ping_interval*/ None,
    );
    let message = test_jsonrpc_message();

    connection.outgoing_tx.send(message.clone()).await?;
    control.wait_for_blocked_write().await?;
    control.send_inbound(Message::Pong(b"check".to_vec().into()))?;
    assert!(
        timeout(Duration::from_millis(50), connection.incoming_rx.recv())
            .await
            .is_err()
    );

    control.set_write_ready();
    assert!(matches!(
        timeout(Duration::from_secs(1), outbound_rx.next()).await?,
        Some(Message::Text(text)) if serde_json::from_str::<JSONRPCMessage>(&text)? == message
    ));
    drop(connection);
    Ok(())
}

async fn websocket_pair() -> anyhow::Result<(
    WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    WebSocketStream<tokio::net::TcpStream>,
)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let websocket_url = format!("ws://{}", listener.local_addr()?);
    let server_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await?;
        accept_async(stream).await.map_err(anyhow::Error::from)
    });
    let (client_websocket, _) = connect_async(websocket_url).await?;
    let server_websocket = server_task.await??;
    Ok((client_websocket, server_websocket))
}

fn test_jsonrpc_message() -> JSONRPCMessage {
    JSONRPCMessage::Request(JSONRPCRequest {
        id: RequestId::Integer(1),
        method: "test".to_string(),
        params: None,
        trace: None,
    })
}

struct ControlledWebSocket {
    inbound_rx: futures_mpsc::UnboundedReceiver<Result<Message, std::convert::Infallible>>,
    outbound_tx: futures_mpsc::UnboundedSender<Message>,
    write_ready: Arc<AtomicBool>,
    write_blocked: Arc<AtomicBool>,
    write_blocked_waker: Arc<AtomicWaker>,
    write_waker: Arc<AtomicWaker>,
}

struct ControlledWebSocketHandle {
    inbound_tx: futures_mpsc::UnboundedSender<Result<Message, std::convert::Infallible>>,
    write_ready: Arc<AtomicBool>,
    write_blocked: Arc<AtomicBool>,
    write_blocked_waker: Arc<AtomicWaker>,
    write_waker: Arc<AtomicWaker>,
}

impl ControlledWebSocket {
    fn new(
        write_ready: bool,
    ) -> (
        Self,
        ControlledWebSocketHandle,
        futures_mpsc::UnboundedReceiver<Message>,
    ) {
        let (inbound_tx, inbound_rx) = futures_mpsc::unbounded();
        let (outbound_tx, outbound_rx) = futures_mpsc::unbounded();
        let write_ready = Arc::new(AtomicBool::new(write_ready));
        let write_blocked = Arc::new(AtomicBool::new(false));
        let write_blocked_waker = Arc::new(AtomicWaker::new());
        let write_waker = Arc::new(AtomicWaker::new());
        (
            Self {
                inbound_rx,
                outbound_tx,
                write_ready: Arc::clone(&write_ready),
                write_blocked: Arc::clone(&write_blocked),
                write_blocked_waker: Arc::clone(&write_blocked_waker),
                write_waker: Arc::clone(&write_waker),
            },
            ControlledWebSocketHandle {
                inbound_tx,
                write_ready,
                write_blocked,
                write_blocked_waker,
                write_waker,
            },
            outbound_rx,
        )
    }
}

impl ControlledWebSocketHandle {
    fn send_inbound(&self, message: Message) -> anyhow::Result<()> {
        self.inbound_tx
            .unbounded_send(Ok(message))
            .map_err(anyhow::Error::from)
    }

    fn set_write_ready(&self) {
        self.write_ready.store(true, Ordering::Release);
        self.write_waker.wake();
    }

    async fn wait_for_blocked_write(&self) -> anyhow::Result<()> {
        timeout(
            Duration::from_secs(1),
            futures::future::poll_fn(|cx| {
                if self.write_blocked.load(Ordering::Acquire) {
                    Poll::Ready(())
                } else {
                    self.write_blocked_waker.register(cx.waker());
                    Poll::Pending
                }
            }),
        )
        .await?;
        Ok(())
    }
}

impl Sink<Message> for ControlledWebSocket {
    type Error = std::convert::Infallible;

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        if self.write_ready.load(Ordering::Acquire) {
            Poll::Ready(Ok(()))
        } else {
            self.write_blocked.store(true, Ordering::Release);
            self.write_blocked_waker.wake();
            self.write_waker.register(cx.waker());
            Poll::Pending
        }
    }

    fn start_send(self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
        self.outbound_tx
            .unbounded_send(item)
            .expect("test outbound receiver should stay open");
        Ok(())
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }
}

impl Stream for ControlledWebSocket {
    type Item = Result<Message, std::convert::Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.inbound_rx).poll_next(cx)
    }
}
