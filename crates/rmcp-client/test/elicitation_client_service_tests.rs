use pretty_assertions::assert_eq;
use rmcp::model::BooleanSchema;
use rmcp::model::ElicitRequestParams;
use rmcp::model::ElicitationSchema;
use rmcp::model::PrimitiveSchemaDefinition;
use serde_json::Value;
use serde_json::json;

use super::*;

#[test]
fn restore_context_meta_adds_elicitation_meta_and_removes_progress_token() {
    let request = restore_context_meta(
        Elicitation::Mcp(form_request(/*meta*/ None)),
        meta(json!({
            "progressToken": "progress-token",
            "persist": ["session", "always"],
        })),
    );

    assert_eq!(
        request,
        Elicitation::Mcp(form_request(Some(meta(json!({
            "persist": ["session", "always"],
        })))))
    );
}

#[test]
fn legacy_sep1034_elicitation_without_mode_preserves_schema_defaults() {
    let request = json!({
        "method": "elicitation/create",
        "params": {
            "message": "Confirm the default values",
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "default": "John Doe"},
                    "age": {"type": "integer", "default": 30},
                    "score": {"type": "number", "default": 95.5},
                    "status": {
                        "type": "string",
                        "enum": ["active", "inactive"],
                        "default": "active",
                    },
                    "verified": {"type": "boolean", "default": true},
                },
                "required": [],
            },
        },
    });

    let request = serde_json::from_value::<ServerRequest>(request)
        .expect("legacy form elicitations must deserialize without a mode");
    let ServerRequest::ElicitRequest(request) = request else {
        panic!("legacy elicitation/create must dispatch to the typed handler");
    };
    let ElicitRequestParams::FormElicitationParams {
        requested_schema, ..
    } = request.params
    else {
        panic!("an omitted legacy elicitation mode must default to form");
    };

    assert_eq!(
        serde_json::to_value(requested_schema)
            .expect("legacy schema defaults must remain serializable"),
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "default": "John Doe"},
                "age": {"type": "integer", "default": 30},
                "score": {"type": "number", "default": 95.5},
                "status": {
                    "type": "string",
                    "enum": ["active", "inactive"],
                    "default": "active",
                },
                "verified": {"type": "boolean", "default": true},
            },
            "required": [],
        })
    );
}

#[test]
fn parses_legacy_custom_elicitation_without_mode() {
    let request = CustomRequest::new(
        MCP_ELICITATION_CREATE_METHOD,
        Some(json!({
            "message": "Confirm?",
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "confirmed": {"type": "boolean"},
                    "age": {"type": "integer", "minimum": 1, "maximum": 99, "default": 30},
                },
                "required": ["confirmed"],
            },
        })),
    );
    let Elicitation::Mcp(rmcp::model::ElicitRequestParams::FormElicitationParams {
        requested_schema,
        ..
    }) = custom_mcp_elicitation(request)
        .expect("legacy custom elicitation parameters must deserialize")
    else {
        panic!("omitted legacy elicitation mode must default to form");
    };

    assert_eq!(
        serde_json::to_value(requested_schema).expect("schema must serialize"),
        json!({
            "type": "object",
            "properties": {
                "confirmed": {"type": "boolean"},
                "age": {"type": "integer", "minimum": 1, "maximum": 99, "default": 30},
            },
            "required": ["confirmed"],
        })
    );
}

#[test]
fn parses_openai_form_custom_requests() {
    let elicitation = openai_form_elicitation(CustomRequest::new(
        OPENAI_FORM_METHOD,
        Some(json!({
            "message": "Select a template",
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "template": {
                        "type": "openai/imagePicker",
                        "items": [{
                            "id": "monthly-review",
                            "title": "Monthly review",
                            "image": "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciLz4="
                        }]
                    }
                }
            }
        })),
    ))
    .expect("valid openai/form request");

    assert_eq!(
        elicitation,
        Elicitation::OpenAiForm {
            meta: None,
            message: "Select a template".to_string(),
            requested_schema: json!({
                "type": "object",
                "properties": {
                    "template": {
                        "type": "openai/imagePicker",
                        "items": [{
                            "id": "monthly-review",
                            "title": "Monthly review",
                            "image": "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciLz4="
                        }]
                    }
                }
            }),
        }
    );
}

#[test]
fn elicitation_response_result_serializes_response_meta() {
    let result = rmcp::model::ClientResult::CustomResult(
        elicitation_response_result(ElicitationResponse {
            action: ElicitationAction::Accept,
            content: Some(json!({ "confirmed": true })),
            meta: Some(json!({ "persist": "always" })),
        })
        .expect("elicitation response should serialize"),
    );

    assert_eq!(
        serde_json::to_value(result).expect("client result should serialize"),
        json!({
            "action": "accept",
            "content": { "confirmed": true },
            "_meta": { "persist": "always" },
        })
    );
}

#[test]
fn typed_elicitation_result_preserves_response_meta() {
    let result = typed_elicitation_result(ElicitationResponse {
        action: ElicitationAction::Accept,
        content: Some(json!({ "confirmed": true })),
        meta: Some(json!({ "persist": "always" })),
    })
    .expect("modern elicitation response should serialize");

    assert_eq!(
        serde_json::to_value(result).expect("typed elicitation result should serialize"),
        json!({
            "action": "accept",
            "content": { "confirmed": true },
            "_meta": { "persist": "always" },
        })
    );
}

#[test]
fn typed_elicitation_result_rejects_non_object_meta() {
    let error = typed_elicitation_result(ElicitationResponse {
        action: ElicitationAction::Accept,
        content: None,
        meta: Some(json!(["invalid"])),
    })
    .expect_err("modern elicitation metadata must be an object");

    assert_eq!(error.code, rmcp::model::ErrorCode::INVALID_PARAMS);
}

fn form_request(meta: Option<RequestMetaObject>) -> ElicitRequestParams {
    ElicitRequestParams::FormElicitationParams {
        meta,
        message: "Confirm?".to_string(),
        requested_schema: ElicitationSchema::builder()
            .required_property(
                "confirmed",
                PrimitiveSchemaDefinition::Boolean(BooleanSchema::new()),
            )
            .build()
            .expect("schema should build"),
    }
}

fn meta(value: Value) -> RequestMetaObject {
    let Value::Object(map) = value else {
        panic!("meta must be an object");
    };
    RequestMetaObject::from(map)
}
