use super::*;
use http::HeaderValue;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn prepare_body_for_send_serializes_json_and_sets_content_type() {
    let request = Request::new(Method::POST, "https://example.com/v1/responses".to_string())
        .with_json(&json!({"model": "test-model"}));

    let prepared = request
        .prepare_body_for_send()
        .expect("body should prepare");

    assert_eq!(
        prepared.body,
        Some(Bytes::from_static(br#"{"model":"test-model"}"#))
    );
    assert_eq!(
        prepared
            .headers
            .get(http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );
    assert_eq!(
        request.body,
        Some(RequestBody::Json(json!({"model": "test-model"})))
    );
    assert_eq!(request.compression, RequestCompression::None);
}

#[test]
fn prepare_body_for_send_rejects_existing_content_encoding_when_compressing() {
    let mut request = Request::new(Method::POST, "https://example.com/v1/responses".to_string())
        .with_json(&json!({"model": "test-model"}))
        .with_compression(RequestCompression::Zstd);
    request.headers.insert(
        http::header::CONTENT_ENCODING,
        HeaderValue::from_static("gzip"),
    );

    let err = request
        .prepare_body_for_send()
        .expect_err("conflicting content-encoding should fail");

    assert_eq!(
        err,
        "request compression was requested but content-encoding is already set"
    );
}

#[test]
fn into_prepared_stores_compressed_body_for_reuse() {
    let body =
        EncodedJsonBody::encode(&json!({"model": "test-model"})).expect("JSON should encode");
    let mut request = Request::new(Method::POST, "https://example.com/v1/responses".to_string())
        .with_compression(RequestCompression::Zstd);
    request.body = Some(RequestBody::EncodedJson(body));
    let request = request.into_prepared().expect("body should prepare");
    let Some(RequestBody::EncodedJson(body)) = request.body.as_ref() else {
        panic!("expected an encoded JSON body");
    };
    let decompressed = zstd::stream::decode_all(std::io::Cursor::new(body.as_bytes()))
        .expect("body should decompress");

    assert_eq!(decompressed, br#"{"model":"test-model"}"#);
    assert_eq!(request.compression, RequestCompression::None);
    assert_eq!(
        request.headers.get(http::header::CONTENT_ENCODING),
        Some(&HeaderValue::from_static("zstd"))
    );
    assert_eq!(
        request.headers.get(http::header::CONTENT_TYPE),
        Some(&HeaderValue::from_static("application/json"))
    );
}
