use super::PendingAppServerRequests;
use super::ResolvedAppServerRequest;
use super::UnsupportedAppServerRequest;
use crate::app_command::AppCommand as Op;
use codex_app_server_protocol::AdditionalFileSystemPermissions;
use codex_app_server_protocol::AdditionalNetworkPermissions;
use codex_app_server_protocol::CommandExecutionApprovalDecision;
use codex_app_server_protocol::CommandExecutionRequestApprovalParams;
use codex_app_server_protocol::FileChangeApprovalDecision;
use codex_app_server_protocol::FileChangeRequestApprovalParams;
use codex_app_server_protocol::McpElicitationObjectType;
use codex_app_server_protocol::McpElicitationSchema;
use codex_app_server_protocol::McpServerElicitationAction;
use codex_app_server_protocol::McpServerElicitationRequest;
use codex_app_server_protocol::McpServerElicitationRequestParams;
use codex_app_server_protocol::PermissionGrantScope;
use codex_app_server_protocol::PermissionsRequestApprovalParams;
use codex_app_server_protocol::PermissionsRequestApprovalResponse;
use codex_app_server_protocol::RequestId as AppServerRequestId;
use codex_app_server_protocol::ServerRequest;
use codex_app_server_protocol::ToolRequestUserInputAnswer;
use codex_app_server_protocol::ToolRequestUserInputParams;
use codex_app_server_protocol::ToolRequestUserInputResponse;
use codex_protocol::models::FileSystemPermissions;
use codex_protocol::models::NetworkPermissions;
use codex_protocol::request_permissions::RequestPermissionProfile;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[test]
fn resolves_exec_approval_through_app_server_request_id() {
    let mut pending = PendingAppServerRequests::default();
    let request = ServerRequest::CommandExecutionRequestApproval {
        request_id: AppServerRequestId::Integer(41),
        params: CommandExecutionRequestApprovalParams {
            kind: Default::default(),
            thread_id: "thread-1".to_string(),
            turn_id: "turn-1".to_string(),
            item_id: "call-1".to_string(),
            started_at_ms: 0,
            approval_id: Some("approval-1".to_string()),
            environment_id: None,
            reason: None,
            network_approval_context: None,
            command: Some("ls".to_string()),
            cwd: None,
            command_actions: None,
            additional_permissions: None,
            proposed_execpolicy_amendment: None,
            proposed_network_policy_amendments: None,
            available_decisions: None,
        },
    };

    assert_eq!(pending.note_server_request(&request), None);

    let resolution = pending
        .take_resolution(
            "thread-1",
            &Op::ExecApproval {
                id: "approval-1".to_string(),
                turn_id: None,
                decision: CommandExecutionApprovalDecision::Accept,
            },
        )
        .expect("resolution should serialize")
        .expect("request should be pending");

    assert_eq!(resolution.request_id, AppServerRequestId::Integer(41));
    assert_eq!(resolution.result, json!({ "decision": "accept" }));
}

#[test]
fn colliding_approvals_resolve_only_on_their_own_thread() {
    let approvals = [
        (
            "item/commandExecution/requestApproval",
            Op::ExecApproval {
                id: "shared-id".to_string(),
                turn_id: None,
                decision: CommandExecutionApprovalDecision::Accept,
            },
        ),
        (
            "item/fileChange/requestApproval",
            Op::PatchApproval {
                id: "shared-id".to_string(),
                decision: FileChangeApprovalDecision::Accept,
            },
        ),
        (
            "item/permissions/requestApproval",
            Op::RequestPermissionsResponse {
                id: "shared-id".to_string(),
                response: codex_protocol::request_permissions::RequestPermissionsResponse {
                    permissions: RequestPermissionProfile::default(),
                    scope: codex_protocol::request_permissions::PermissionGrantScope::Turn,
                    strict_auto_review: false,
                },
            },
        ),
    ];

    for (method, op) in approvals {
        let mut pending = PendingAppServerRequests::default();
        let thread_ids = [
            codex_protocol::ThreadId::new().to_string(),
            codex_protocol::ThreadId::new().to_string(),
        ];
        for (index, thread_id) in thread_ids.iter().enumerate() {
            let wire_thread_id = if index == 0 {
                thread_id.to_ascii_uppercase()
            } else {
                thread_id.replace('-', "")
            };
            let request: ServerRequest = serde_json::from_value(json!({
                "method": method,
                "id": index + 1,
                "params": {
                    "threadId": wire_thread_id,
                    "turnId": "turn-1",
                    "itemId": "shared-id",
                    "startedAtMs": 0,
                    "cwd": if cfg!(windows) { r"C:\tmp" } else { "/tmp" },
                    "permissions": {},
                },
            }))
            .expect("approval request should deserialize");
            assert_eq!(pending.note_server_request(&request), None);
            assert!(pending.contains_server_request(&request));
        }
        assert_eq!(
            pending.resolve_notification(&thread_ids[1], &AppServerRequestId::Integer(1)),
            None
        );

        for (thread_id, request_id) in thread_ids.iter().zip(1..=2) {
            let resolution = pending
                .take_resolution(thread_id, &op)
                .expect("approval resolution should serialize")
                .expect("approval should remain pending on its own thread");
            assert_eq!(
                resolution.request_id,
                AppServerRequestId::Integer(request_id)
            );
        }
    }
}

#[test]
fn rejects_permissions_with_paths_that_cannot_be_localized() {
    let mut pending = PendingAppServerRequests::default();
    let request_id = AppServerRequestId::Integer(7);
    let permissions = codex_app_server_protocol::RequestPermissionProfile {
        network: None,
        file_system: Some(AdditionalFileSystemPermissions {
            read: Some(vec![
                serde_json::from_value(json!("relative/path"))
                    .expect("relative API path should deserialize"),
            ]),
            write: None,
            glob_scan_max_depth: None,
            entries: None,
        }),
    };
    let localization_error =
        RequestPermissionProfile::try_from(permissions.clone()).expect_err("relative path");
    let cwd = AbsolutePathBuf::try_from(PathBuf::from(if cfg!(windows) {
        r"C:\tmp"
    } else {
        "/tmp"
    }))
    .expect("path must be absolute");

    assert_eq!(
        pending.note_server_request(&ServerRequest::PermissionsRequestApproval {
            request_id: request_id.clone(),
            params: PermissionsRequestApprovalParams {
                thread_id: "thread-1".to_string(),
                turn_id: "turn-1".to_string(),
                item_id: "perm-1".to_string(),
                environment_id: None,
                started_at_ms: 0,
                cwd: cwd.into(),
                reason: None,
                permissions,
            },
        }),
        Some(UnsupportedAppServerRequest {
            request_id,
            message: format!("failed to localize requested filesystem paths: {localization_error}"),
        })
    );
}

#[test]
fn resolves_permissions_and_user_input_through_app_server_request_id() {
    let mut pending = PendingAppServerRequests::default();
    let read_path = if cfg!(windows) {
        r"C:\tmp\read-only"
    } else {
        "/tmp/read-only"
    };
    let write_path = if cfg!(windows) {
        r"C:\tmp\write"
    } else {
        "/tmp/write"
    };
    let absolute_path =
        |path: &str| AbsolutePathBuf::try_from(PathBuf::from(path)).expect("path must be absolute");

    assert_eq!(
        pending.note_server_request(&ServerRequest::PermissionsRequestApproval {
            request_id: AppServerRequestId::Integer(7),
            params: PermissionsRequestApprovalParams {
                thread_id: "thread-1".to_string(),
                turn_id: "turn-1".to_string(),
                item_id: "perm-1".to_string(),
                environment_id: None,
                started_at_ms: 0,
                cwd: absolute_path(if cfg!(windows) { r"C:\tmp" } else { "/tmp" }).into(),
                reason: None,
                permissions: serde_json::from_value(json!({
                    "network": { "enabled": null }
                }))
                .expect("valid permissions"),
            },
        }),
        None
    );
    assert_eq!(
        pending.note_server_request(&ServerRequest::ToolRequestUserInput {
            request_id: AppServerRequestId::Integer(8),
            params: ToolRequestUserInputParams {
                thread_id: "thread-1".to_string(),
                turn_id: "turn-2".to_string(),
                item_id: "tool-1".to_string(),
                questions: Vec::new(),
                is_blocking: true,
                is_plan_mode: false,
                auto_resolution_ms: None,
            },
        }),
        None
    );

    let permissions = pending
        .take_resolution(
            "thread-1",
            &Op::RequestPermissionsResponse {
                id: "perm-1".to_string(),
                response: codex_protocol::request_permissions::RequestPermissionsResponse {
                    permissions: RequestPermissionProfile {
                        network: Some(NetworkPermissions {
                            enabled: Some(true),
                        }),
                        file_system: Some(FileSystemPermissions::from_read_write_roots(
                            Some(vec![absolute_path(read_path)]),
                            Some(vec![absolute_path(write_path)]),
                        )),
                    },
                    scope: codex_protocol::request_permissions::PermissionGrantScope::Session,
                    strict_auto_review: false,
                },
            },
        )
        .expect("permissions response should serialize")
        .expect("permissions request should be pending");
    assert_eq!(permissions.request_id, AppServerRequestId::Integer(7));
    assert_eq!(
        serde_json::from_value::<PermissionsRequestApprovalResponse>(permissions.result)
            .expect("permissions response should decode"),
        PermissionsRequestApprovalResponse {
            permissions: codex_app_server_protocol::GrantedPermissionProfile {
                network: Some(AdditionalNetworkPermissions {
                    enabled: Some(true),
                }),
                file_system: Some(AdditionalFileSystemPermissions {
                    read: Some(vec![absolute_path(read_path).into()]),
                    write: Some(vec![absolute_path(write_path).into()]),
                    glob_scan_max_depth: None,
                    entries: Some(vec![
                        codex_app_server_protocol::FileSystemSandboxEntry {
                            path: codex_app_server_protocol::FileSystemPath::Path {
                                path: absolute_path(read_path).into(),
                            },
                            access: codex_app_server_protocol::FileSystemAccessMode::Read,
                        },
                        codex_app_server_protocol::FileSystemSandboxEntry {
                            path: codex_app_server_protocol::FileSystemPath::Path {
                                path: absolute_path(write_path).into(),
                            },
                            access: codex_app_server_protocol::FileSystemAccessMode::Write,
                        },
                    ]),
                }),
            },
            scope: PermissionGrantScope::Session,
            strict_auto_review: None,
        }
    );

    let user_input = pending
        .take_resolution(
            "thread-1",
            &Op::UserInputAnswer {
                id: "turn-2".to_string(),
                response: ToolRequestUserInputResponse {
                    answers: std::iter::once((
                        "question".to_string(),
                        ToolRequestUserInputAnswer {
                            answers: vec!["yes".to_string()],
                            notes: None,
                        },
                    ))
                    .collect(),
                    ..Default::default()
                },
            },
        )
        .expect("user input response should serialize")
        .expect("user input request should be pending");
    assert_eq!(user_input.request_id, AppServerRequestId::Integer(8));
    assert_eq!(
        serde_json::from_value::<ToolRequestUserInputResponse>(user_input.result)
            .expect("user input response should decode"),
        ToolRequestUserInputResponse {
            answers: std::iter::once((
                "question".to_string(),
                ToolRequestUserInputAnswer {
                    answers: vec!["yes".to_string()],
                    notes: None,
                },
            ))
            .collect(),
            ..Default::default()
        }
    );
}

#[test]
fn correlates_mcp_elicitation_server_request_with_resolution() {
    let mut pending = PendingAppServerRequests::default();

    assert_eq!(
        pending.note_server_request(&ServerRequest::McpServerElicitationRequest {
            request_id: AppServerRequestId::Integer(12),
            params: McpServerElicitationRequestParams {
                thread_id: "thread-1".to_string(),
                turn_id: Some("turn-1".to_string()),
                server_name: "example".to_string(),
                request: McpServerElicitationRequest::Form {
                    meta: None,
                    message: "Need input".to_string(),
                    requested_schema: McpElicitationSchema {
                        schema_uri: None,
                        type_: McpElicitationObjectType::Object,
                        properties: BTreeMap::new(),
                        required: None,
                    },
                },
            },
        }),
        None
    );

    let resolution = pending
        .take_resolution(
            "thread-1",
            &Op::ResolveElicitation {
                server_name: "example".to_string(),
                request_id: AppServerRequestId::Integer(12),
                decision: McpServerElicitationAction::Accept,
                content: Some(json!({ "answer": "yes" })),
                meta: Some(json!({ "source": "tui" })),
            },
        )
        .expect("elicitation response should serialize")
        .expect("elicitation request should be pending");

    assert_eq!(resolution.request_id, AppServerRequestId::Integer(12));
    assert_eq!(
        resolution.result,
        json!({
            "action": "accept",
            "content": { "answer": "yes" },
            "_meta": { "source": "tui" }
        })
    );
}

#[test]
fn resolves_patch_approval_through_app_server_request_id() {
    let mut pending = PendingAppServerRequests::default();
    assert_eq!(
        pending.note_server_request(&ServerRequest::FileChangeRequestApproval {
            request_id: AppServerRequestId::Integer(13),
            params: FileChangeRequestApprovalParams {
                thread_id: "thread-1".to_string(),
                turn_id: "turn-1".to_string(),
                item_id: "patch-1".to_string(),
                started_at_ms: 0,
                reason: None,
                grant_root: None,
            },
        }),
        None
    );

    let resolution = pending
        .take_resolution(
            "thread-1",
            &Op::PatchApproval {
                id: "patch-1".to_string(),
                decision: FileChangeApprovalDecision::Cancel,
            },
        )
        .expect("resolution should serialize")
        .expect("request should be pending");

    assert_eq!(resolution.request_id, AppServerRequestId::Integer(13));
    assert_eq!(resolution.result, json!({ "decision": "cancel" }));
}

#[test]
fn resolve_notification_returns_resolved_exec_request() {
    let mut pending = PendingAppServerRequests::default();
    let thread_id = codex_protocol::ThreadId::new().to_string();
    assert_eq!(
        pending.note_server_request(&ServerRequest::CommandExecutionRequestApproval {
            request_id: AppServerRequestId::Integer(41),
            params: CommandExecutionRequestApprovalParams {
                kind: Default::default(),
                thread_id: thread_id.to_ascii_uppercase(),
                turn_id: "turn-1".to_string(),
                item_id: "call-1".to_string(),
                started_at_ms: 0,
                approval_id: Some("approval-1".to_string()),
                environment_id: None,
                reason: None,
                network_approval_context: None,
                command: Some("ls".to_string()),
                cwd: None,
                command_actions: None,
                additional_permissions: None,
                proposed_execpolicy_amendment: None,
                proposed_network_policy_amendments: None,
                available_decisions: None,
            },
        }),
        None
    );

    assert_eq!(
        pending.resolve_notification(
            &thread_id.replace('-', ""),
            &AppServerRequestId::Integer(41)
        ),
        Some(ResolvedAppServerRequest::ExecApproval {
            thread_id: thread_id.clone(),
            id: "approval-1".to_string(),
        })
    );
    assert_eq!(
        pending.resolve_notification(&thread_id, &AppServerRequestId::Integer(41)),
        None
    );
}

#[test]
fn resolve_notification_returns_resolved_mcp_request() {
    let mut pending = PendingAppServerRequests::default();
    assert_eq!(
        pending.note_server_request(&ServerRequest::McpServerElicitationRequest {
            request_id: AppServerRequestId::Integer(12),
            params: McpServerElicitationRequestParams {
                thread_id: "thread-1".to_string(),
                turn_id: Some("turn-1".to_string()),
                server_name: "example".to_string(),
                request: McpServerElicitationRequest::Form {
                    meta: None,
                    message: "Need input".to_string(),
                    requested_schema: McpElicitationSchema {
                        schema_uri: None,
                        type_: McpElicitationObjectType::Object,
                        properties: BTreeMap::new(),
                        required: None,
                    },
                },
            },
        }),
        None
    );

    assert_eq!(
        pending.resolve_notification("thread-1", &AppServerRequestId::Integer(12)),
        Some(ResolvedAppServerRequest::McpElicitation {
            server_name: "example".to_string(),
            request_id: AppServerRequestId::Integer(12),
        })
    );
}

#[test]
fn resolve_notification_returns_resolved_user_input_item_id() {
    let mut pending = PendingAppServerRequests::default();
    pending.note_server_request(&ServerRequest::ToolRequestUserInput {
        request_id: AppServerRequestId::Integer(8),
        params: ToolRequestUserInputParams {
            thread_id: "thread-1".to_string(),
            turn_id: "turn-1".to_string(),
            item_id: "tool-1".to_string(),
            questions: Vec::new(),
            is_blocking: true,
            is_plan_mode: false,
            auto_resolution_ms: None,
        },
    });

    assert_eq!(
        pending.resolve_notification("thread-1", &AppServerRequestId::Integer(8)),
        Some(ResolvedAppServerRequest::UserInput {
            call_id: "tool-1".to_string(),
        })
    );
}

#[test]
fn same_turn_user_input_answers_resolve_app_server_requests_fifo() {
    let mut pending = PendingAppServerRequests::default();
    for (request_id, item_id) in [(8, "tool-1"), (9, "tool-2")] {
        pending.note_server_request(&ServerRequest::ToolRequestUserInput {
            request_id: AppServerRequestId::Integer(request_id),
            params: ToolRequestUserInputParams {
                thread_id: "thread-1".to_string(),
                turn_id: "turn-1".to_string(),
                item_id: item_id.to_string(),
                questions: Vec::new(),
                is_blocking: true,
                is_plan_mode: false,
                auto_resolution_ms: None,
            },
        });
    }

    let response = ToolRequestUserInputResponse::default();
    let first_response = pending
        .take_resolution(
            "thread-1",
            &Op::UserInputAnswer {
                id: "turn-1".to_string(),
                response: response.clone(),
            },
        )
        .expect("user input response should serialize")
        .expect("first user input request should be pending");
    let second_response = pending
        .take_resolution(
            "thread-1",
            &Op::UserInputAnswer {
                id: "turn-1".to_string(),
                response,
            },
        )
        .expect("user input response should serialize")
        .expect("second user input request should be pending");

    assert_eq!(first_response.request_id, AppServerRequestId::Integer(8));
    assert_eq!(second_response.request_id, AppServerRequestId::Integer(9));
}
