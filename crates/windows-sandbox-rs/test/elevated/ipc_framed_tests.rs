use super::*;
use pretty_assertions::assert_eq;

#[test]
fn framed_round_trip() {
    let msg = FramedMessage {
        version: IPC_PROTOCOL_VERSION,
        message: Message::Output {
            payload: OutputPayload {
                data_b64: encode_bytes(b"hello"),
                stream: OutputStream::Stdout,
            },
        },
    };
    let mut buf = Vec::new();
    write_frame(&mut buf, &msg).expect("write");
    let decoded = read_frame(buf.as_slice()).expect("read").expect("some");
    assert_eq!(decoded.version, IPC_PROTOCOL_VERSION);
    match decoded.message {
        Message::Output { payload } => {
            assert_eq!(payload.stream, OutputStream::Stdout);
            let data = decode_bytes(&payload.data_b64).expect("decode");
            assert_eq!(data, b"hello");
        }
        other => panic!("unexpected message: {other:?}"),
    }
}

#[test]
fn spawn_request_serializes_permission_profile() {
    let workspace_roots = vec![
        AbsolutePathBuf::from_absolute_path(PathBuf::from(r"C:\workspace"))
            .expect("absolute workspace root"),
    ];
    let msg = FramedMessage {
        version: IPC_PROTOCOL_VERSION,
        message: Message::SpawnRequest {
            payload: Box::new(SpawnRequest {
                command: vec!["cmd.exe".to_string(), "/c".to_string(), "ver".to_string()],
                cwd: PathBuf::from(r"C:\workspace"),
                env: HashMap::new(),
                permission_profile: PermissionProfile::read_only(),
                workspace_roots: workspace_roots.clone(),
                codex_home: PathBuf::from(r"C:\codex"),
                real_codex_home: PathBuf::from(r"C:\Users\codex"),
                cap_sids: vec!["S-1-15-3-1024-1".to_string()],
                network_proxy_restricting_sid: Some("S-1-5-21-100-200-300-400".to_string()),
                timeout_ms: Some(1000),
                tty: false,
                stdin_open: false,
                use_private_desktop: true,
                private_desktop_name: Some("CodexSandboxDesktop-1234".to_string()),
            }),
        },
    };

    let encoded = serde_json::to_value(&msg).expect("serialize");
    assert_eq!("spawn_request", encoded["type"]);
    assert_eq!("managed", encoded["payload"]["permission_profile"]["type"]);
    assert_eq!(None, encoded["payload"].get("policy_json_or_preset"));
    assert_eq!(None, encoded["payload"].get("sandbox_policy_cwd"));
    assert_eq!(None, encoded["payload"].get("permission_profile_cwd"));

    let decoded: FramedMessage = serde_json::from_value(encoded).expect("deserialize");
    let Message::SpawnRequest { payload } = decoded.message else {
        panic!("unexpected message");
    };
    assert_eq!(PermissionProfile::read_only(), payload.permission_profile);
    assert_eq!(workspace_roots, payload.workspace_roots);
    assert_eq!(
        Some("CodexSandboxDesktop-1234"),
        payload.private_desktop_name.as_deref()
    );
    assert_eq!(
        Some("S-1-5-21-100-200-300-400"),
        payload.network_proxy_restricting_sid.as_deref()
    );
}

#[test]
fn error_payload_serializes_stage_and_windows_error_code() {
    let msg = FramedMessage {
        version: IPC_PROTOCOL_VERSION,
        message: Message::Error {
            payload: ErrorPayload {
                message: "CreateProcessAsUserW failed".to_string(),
                stage: ErrorStage::SpawnChild,
                windows_error_code: Some(1312),
            },
        },
    };

    let encoded = serde_json::to_value(&msg).expect("serialize");
    assert_eq!(
        serde_json::json!({
            "version": IPC_PROTOCOL_VERSION,
            "type": "error",
            "payload": {
                "message": "CreateProcessAsUserW failed",
                "stage": "spawn_child",
                "windows_error_code": 1312,
            }
        }),
        encoded
    );
}
