use super::*;
use codex_client::Request;
use codex_client::Response;
use codex_client::StreamResponse;
use codex_client::TransportError;

#[derive(Clone, Default)]
struct DummyTransport;

impl HttpTransport for DummyTransport {
    async fn execute(&self, _req: Request) -> Result<Response, TransportError> {
        Err(TransportError::Build("execute should not run".to_string()))
    }

    async fn stream(&self, _req: Request) -> Result<StreamResponse, TransportError> {
        Err(TransportError::Build("stream should not run".to_string()))
    }
}

#[test]
fn path_is_responses_compact() {
    assert_eq!(CompactClient::<DummyTransport>::path(), "responses/compact");
}
