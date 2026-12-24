use codex_utils_path_uri::PathUri;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

#[test]
fn helper_protocol_uses_path_uris() -> serde_json::Result<()> {
    let local_path =
        PathUri::from_host_native_path(std::env::current_dir().expect("cwd").join("file"))
            .expect("path URI");
    let paths = [
        local_path,
        PathUri::parse("file://server/share/file").expect("path URI"),
    ];

    for path in paths {
        let expected_path = path.to_string();

        let request = serde_json::to_value(FsHelperRequest::WriteFile(FsWriteFileParams {
            path: path.clone(),
            data_base64: String::new(),
            follow_symlinks: None,
            sandbox: None,
        }))?;
        assert_eq!(
            request,
            json!({
                "operation": FS_WRITE_FILE_METHOD,
                "params": {
                    "path": expected_path.as_str(),
                    "dataBase64": "",
                    "sandbox": null,
                },
            }),
        );
        let request_path = request["params"]["path"]
            .as_str()
            .expect("request path should be a string");
        assert_eq!(request_path, expected_path);
        assert!(request_path.starts_with("file:"));

        let response = serde_json::to_value(FsHelperResponse::Ok(FsHelperPayload::Canonicalize(
            FsCanonicalizeResponse { path },
        )))?;
        assert_eq!(
            response,
            json!({
                "status": "ok",
                "payload": {
                    "operation": FS_CANONICALIZE_METHOD,
                    "response": {
                        "path": expected_path.as_str(),
                    },
                },
            }),
        );
        let response_path = response["payload"]["response"]["path"]
            .as_str()
            .expect("canonicalize response path should be a string");
        assert_eq!(response_path, expected_path);
        assert!(response_path.starts_with("file:"));
    }

    Ok(())
}
