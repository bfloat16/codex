use super::*;
use codex_http_client::ClientRouteClass;
use codex_http_client::HttpClientFactory;
use codex_http_client::OutboundProxyPolicy;
use http::header::HeaderValue;
use pretty_assertions::assert_eq;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::Request;
use wiremock::ResponseTemplate;
use wiremock::matchers::body_json;
use wiremock::matchers::header;
use wiremock::matchers::header_regex;
use wiremock::matchers::method;
use wiremock::matchers::path;

#[derive(Clone, Copy)]
struct ChatGptTestAuth;

fn default_http_client_pool() -> RouteAwareClientPool {
    RouteAwareClientPool::new_without_request_logging(
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
        ClientRouteClass::Api,
    )
    .with_legacy_custom_ca_fallback()
}

impl AuthProvider for ChatGptTestAuth {
    fn add_auth_headers(&self, headers: &mut http::HeaderMap) {
        headers.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer token"),
        );
        headers.insert("ChatGPT-Account-ID", HeaderValue::from_static("account_id"));
    }
}

fn chatgpt_auth() -> ChatGptTestAuth {
    ChatGptTestAuth
}

fn base_url_for(server: &MockServer) -> String {
    format!("{}/backend-api", server.uri())
}

#[tokio::test]
async fn upload_openai_file_returns_canonical_uri() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/backend-api/files"))
        .and(header("chatgpt-account-id", "account_id"))
        .and(body_json(serde_json::json!({
            "file_name": "hello.txt",
            "file_size": 5,
            "use_case": "codex",
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"file_id": "file_123", "upload_url": format!("{}/upload/file_123", server.uri())})),
        )
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/upload/file_123"))
        .and(header("content-length", "5"))
        .and(header_regex("x-ms-client-request-id", "^[0-9a-f-]{36}$"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let finalize_attempts = Arc::new(AtomicUsize::new(0));
    let finalize_attempts_responder = Arc::clone(&finalize_attempts);
    let download_url = format!("{}/download/file_123", server.uri());
    Mock::given(method("POST"))
        .and(path("/backend-api/files/file_123/uploaded"))
        .respond_with(move |_request: &Request| {
            if finalize_attempts_responder.fetch_add(1, Ordering::SeqCst) == 0 {
                return ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "status": "retry"
                }));
            }

            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "status": "success",
                "download_url": download_url,
                "file_name": "hello.txt",
                "mime_type": "text/plain",
                "file_size_bytes": 5
            }))
        })
        .mount(&server)
        .await;

    let base_url = base_url_for(&server);
    let contents = futures::stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(b"hello"))]);
    let uploaded = upload_openai_file(
        &base_url,
        &chatgpt_auth(),
        &default_http_client_pool(),
        "hello.txt".to_string(),
        /*file_size_bytes*/ 5,
        contents,
        /*hosted_upload*/ None,
    )
    .await
    .expect("upload succeeds");

    assert_eq!(uploaded.file_id, "file_123");
    assert_eq!(uploaded.uri, "sediment://file_123");
    assert_eq!(
        uploaded.download_url,
        format!("{}/download/file_123", server.uri())
    );
    assert_eq!(uploaded.file_name, "hello.txt");
    assert_eq!(uploaded.mime_type, Some("text/plain".to_string()));
    assert_eq!(finalize_attempts.load(Ordering::SeqCst), 2);
}
#[tokio::test]
async fn upload_hosted_app_context_and_finalizes_reservation() {
    let server = MockServer::start().await;
    let create_request = serde_json::json!({
        "file_name": "report.pdf",
        "file_size": 8,
        "use_case": "codex",
        "codex_connector_id": "library",
        "codex_action_name": "create_library_file",
        "codex_model": "gpt-work",
    });
    Mock::given(method("POST"))
        .and(path("/backend-api/files"))
        .and(header("chatgpt-account-id", "account_id"))
        .and(body_json(create_request.clone()))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "file_id": "file_pdf",
            "upload_url": format!("{}/upload/file_pdf", server.uri()),
            "pdf_c2pa_reservation": true,
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/upload/file_pdf"))
        .and(header("content-length", "8"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/backend-api/files/file_pdf/uploaded"))
        .and(body_json(serde_json::json!({
            "pdf_c2pa_create_request": create_request,
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "status": "success",
            "download_url": format!("{}/download/file_pdf", server.uri()),
            "file_name": "report.pdf",
            "mime_type": "application/pdf",
            "file_size_bytes": 24,
        })))
        .expect(1)
        .mount(&server)
        .await;

    let hosted_upload = HostedFileUploadContext {
        connector_id: "library".to_string(),
        action_name: "create_library_file".to_string(),
        model: "gpt-work".to_string(),
    };
    let uploaded = upload_openai_file(
        &base_url_for(&server),
        &chatgpt_auth(),
        &default_http_client_pool(),
        "report.pdf".to_string(),
        /*file_size_bytes*/ 8,
        futures::stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(b"%PDF-1.4"))]),
        Some(&hosted_upload),
    )
    .await
    .expect("hosted PDF upload succeeds");

    assert_eq!(uploaded.file_id, "file_pdf");
    assert_eq!(uploaded.file_size_bytes, 24);
    server.verify().await;
}

#[tokio::test]
async fn upload_hosted_app_preserves_empty_finalization_for_older_servers() {
    let server = MockServer::start().await;
    let hosted_upload = HostedFileUploadContext {
        connector_id: "library".to_string(),
        action_name: "create_library_file".to_string(),
        model: "gpt-work".to_string(),
    };
    Mock::given(method("POST"))
        .and(path("/backend-api/files"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "file_id": "file_pdf",
            "upload_url": format!("{}/upload/file_pdf", server.uri()),
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/upload/file_pdf"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/backend-api/files/file_pdf/uploaded"))
        .and(body_json(serde_json::json!({})))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "status": "success",
            "download_url": format!("{}/download/file_pdf", server.uri()),
            "file_name": "report.pdf",
            "mime_type": "application/pdf",
        })))
        .expect(1)
        .mount(&server)
        .await;

    let uploaded = upload_openai_file(
        &base_url_for(&server),
        &chatgpt_auth(),
        &default_http_client_pool(),
        "report.pdf".to_string(),
        /*file_size_bytes*/ 8,
        futures::stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(b"%PDF-1.4"))]),
        Some(&hosted_upload),
    )
    .await
    .expect("older servers retain the normal upload behavior");

    assert_eq!(uploaded.file_size_bytes, 8);
    server.verify().await;
}

#[tokio::test]
async fn upload_openai_file_reuses_client_pool_across_uploads() {
    let server = MockServer::start().await;
    let files = [
        ("first.txt", "file_1", &b"first"[..]),
        ("second.txt", "file_2", &b"second"[..]),
    ];

    for (file_name, file_id, contents) in files {
        Mock::given(method("POST"))
            .and(path("/backend-api/files"))
            .and(header("chatgpt-account-id", "account_id"))
            .and(body_json(serde_json::json!({
                "file_name": file_name,
                "file_size": contents.len(),
                "use_case": "codex",
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "file_id": file_id,
                "upload_url": format!("{}/upload/{file_id}", server.uri()),
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(format!("/upload/{file_id}")))
            .and(header("content-length", contents.len().to_string()))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/backend-api/files/{file_id}/uploaded")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "status": "success",
                "download_url": format!("{}/download/{file_id}", server.uri()),
                "file_name": file_name,
                "mime_type": "text/plain",
                "file_size_bytes": contents.len(),
            })))
            .expect(1)
            .mount(&server)
            .await;
    }

    let client_pool = default_http_client_pool();
    let mut uploaded_files = Vec::new();
    for (file_name, _, contents) in files {
        let contents_stream =
            futures::stream::iter([Ok::<_, std::io::Error>(Bytes::copy_from_slice(contents))]);
        let uploaded = upload_openai_file(
            &base_url_for(&server),
            &chatgpt_auth(),
            &client_pool,
            file_name.to_string(),
            u64::try_from(contents.len()).expect("file size should fit in a u64"),
            contents_stream,
            /*hosted_upload*/ None,
        )
        .await
        .expect("upload succeeds with the shared client pool");
        uploaded_files.push(uploaded);
    }

    assert_eq!(
        uploaded_files,
        vec![
            UploadedOpenAiFile {
                file_id: "file_1".to_string(),
                uri: "sediment://file_1".to_string(),
                download_url: format!("{}/download/file_1", server.uri()),
                file_name: "first.txt".to_string(),
                file_size_bytes: 5,
                mime_type: Some("text/plain".to_string()),
            },
            UploadedOpenAiFile {
                file_id: "file_2".to_string(),
                uri: "sediment://file_2".to_string(),
                download_url: format!("{}/download/file_2", server.uri()),
                file_name: "second.txt".to_string(),
                file_size_bytes: 6,
                mime_type: Some("text/plain".to_string()),
            },
        ]
    );
    server.verify().await;
}

#[tokio::test]
async fn upload_openai_file_reports_blob_response_diagnostics_without_sas() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/backend-api/files"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "file_id": "file_123",
            "upload_url": format!("{}/upload/file_123?sig=secret", server.uri()),
        })))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/upload/file_123"))
        .respond_with(
            ResponseTemplate::new(500)
                .insert_header("x-ms-request-id", "azure-request")
                .insert_header("x-ms-error-code", "ServerBusy")
                .set_body_string("try again"),
        )
        .mount(&server)
        .await;

    let error = upload_openai_file(
        &base_url_for(&server),
        &chatgpt_auth(),
        &default_http_client_pool(),
        "hello.txt".to_string(),
        /*file_size_bytes*/ 5,
        futures::stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(b"hello"))]),
        /*hosted_upload*/ None,
    )
    .await
    .expect_err("blob response failure should be returned");

    let message = error.to_string();
    assert!(message.contains("failed with status 500"));
    assert!(message.contains("azure_client_request_id="));
    assert!(message.contains("azure_request_id=azure-request"));
    assert!(message.contains("azure_error_code=ServerBusy"));
    assert!(!message.contains("try again"));
    assert!(!message.contains("sig=secret"));
}

#[tokio::test]
async fn upload_openai_file_reports_blob_transport_diagnostics_without_sas() {
    let upload_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind upload address");
    let upload_address = upload_listener.local_addr().expect("upload address");
    drop(upload_listener);
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/backend-api/files"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "file_id": "file_123",
            "upload_url": format!("http://{upload_address}/upload?sig=secret"),
        })))
        .mount(&server)
        .await;

    let error = upload_openai_file(
        &base_url_for(&server),
        &chatgpt_auth(),
        &default_http_client_pool(),
        "hello.txt".to_string(),
        /*file_size_bytes*/ 5,
        futures::stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(b"hello"))]),
        /*hosted_upload*/ None,
    )
    .await
    .expect_err("blob transport failure should be returned");

    let message = error.to_string();
    assert!(message.contains("failed after"));
    assert!(message.contains("(connect,"), "{message}");
    assert!(message.contains("azure_client_request_id="));
    assert!(!message.contains("sig=secret"));
}
