use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn ask_user_question_schema_allows_relaxed_counts_and_optional_fields() {
    let ToolSpec::Function(tool) = create_ask_user_question_tool() else {
        panic!("expected function tool");
    };
    assert_eq!(tool.name, ASK_USER_QUESTION_TOOL_NAME);
    assert!(!tool.strict);
    assert!(tool.description.contains("multiSelect: true"));
    assert!(tool.description.contains("(Recommended)"));
    assert!(tool.description.contains("preview"));
    assert!(tool.description.contains("<proposed_plan>"));

    let schema = serde_json::to_value(&tool.parameters).expect("serialize parameters");
    assert_eq!(schema["additionalProperties"], json!(false));
    assert_eq!(schema["required"], json!(["questions"]));
    let questions = &schema["properties"]["questions"];
    assert_eq!(questions["minItems"], json!(1));
    assert_eq!(questions["maxItems"], json!(MAX_QUESTIONS));
    assert_eq!(questions["items"]["required"], json!(["question"]));
    let options = &questions["items"]["properties"]["options"];
    assert!(options.get("minItems").is_none());
    assert_eq!(options["maxItems"], json!(MAX_OPTIONS));
    assert_eq!(options["items"]["required"], json!(["label"]));
    assert!(options["items"]["properties"]["preview"].is_object());
}

#[test]
fn validate_and_convert_accepts_optional_fields_freeform_and_relaxed_counts() {
    let many_options: Vec<_> = (1..=6)
        .map(|i| json!({ "label": format!("Option {i}") }))
        .collect();
    let args: AskUserQuestionToolArgs = serde_json::from_value(json!({
        "questions": [
            {
                "question": "Any custom constraints?"
            },
            {
                "question": "Which preset?",
                "options": many_options
            },
            {
                "question": "Which features do you want?",
                "header": "Features",
                "multiSelect": true,
                "options": [
                    {
                        "label": "Auth",
                        "description": "Session authentication.",
                        "preview": "ignored for multi-select"
                    },
                    {
                        "label": "Dark mode",
                        "description": "Theme toggle."
                    }
                ]
            },
            {
                "question": "Which layout do you prefer?",
                "header": "Layout",
                "options": [
                    {
                        "label": "Sidebar",
                        "description": "Left navigation pane.",
                        "preview": "```\n[nav] | [main]\n```"
                    },
                    {
                        "label": "Topbar",
                        "description": "Header tabs.",
                        "preview": "```\n[tabs]\n[main]\n```"
                    }
                ]
            },
            {
                "question": "Single suggested choice?",
                "options": [{ "label": "Use default" }]
            }
        ]
    }))
    .expect("valid relaxed args");

    let converted = validate_and_convert_ask_user_question_args(args).expect("should validate");
    assert_eq!(converted.len(), 5);

    // Freeform-only question with defaulted header.
    assert_eq!(converted[0].header, "Q1");
    assert_eq!(converted[0].options, None);
    assert!(converted[0].is_other);
    assert!(!converted[0].multi_select);

    // 6 options without descriptions.
    assert_eq!(converted[1].header, "Q2");
    assert_eq!(converted[1].options.as_ref().expect("options").len(), 6);
    assert_eq!(
        converted[1].options.as_ref().expect("options")[0].description,
        ""
    );

    // Multi-select ignores preview.
    assert!(converted[2].multi_select);
    assert!(converted[2].is_other);
    assert_eq!(
        converted[2].options.as_ref().expect("options")[0].preview,
        None
    );

    // Preview single-select disables Other in favor of preview + Notes.
    assert!(!converted[3].multi_select);
    assert!(!converted[3].is_other);

    // Single option is allowed.
    assert_eq!(converted[4].options.as_ref().expect("options").len(), 1);
}

#[test]
fn validate_rejects_out_of_range_and_duplicate_inputs() {
    let empty: AskUserQuestionToolArgs =
        serde_json::from_value(json!({ "questions": [] })).expect("parse");
    assert!(validate_and_convert_ask_user_question_args(empty).is_err());

    let too_many_questions: AskUserQuestionToolArgs = serde_json::from_value(json!({
        "questions": (0..=MAX_QUESTIONS)
            .map(|i| json!({ "question": format!("Question {i}?") }))
            .collect::<Vec<_>>()
    }))
    .expect("parse");
    assert!(validate_and_convert_ask_user_question_args(too_many_questions).is_err());

    let too_many_options: AskUserQuestionToolArgs = serde_json::from_value(json!({
        "questions": [{
            "question": "Too many?",
            "options": (0..=MAX_OPTIONS)
                .map(|i| json!({ "label": format!("Choice {i}") }))
                .collect::<Vec<_>>()
        }]
    }))
    .expect("parse");
    assert!(validate_and_convert_ask_user_question_args(too_many_options).is_err());

    let duplicate_questions: AskUserQuestionToolArgs = serde_json::from_value(json!({
        "questions": [
            { "question": "Same?" },
            { "question": "Same?" }
        ]
    }))
    .expect("parse");
    assert_eq!(
        validate_and_convert_ask_user_question_args(duplicate_questions),
        Err(
            "Question texts must be unique, option labels must be unique within each question"
                .to_string()
        )
    );

    let duplicate_labels: AskUserQuestionToolArgs = serde_json::from_value(json!({
        "questions": [{
            "question": "Pick?",
            "options": [
                { "label": "Same" },
                { "label": "Same" }
            ]
        }]
    }))
    .expect("parse");
    assert_eq!(
        validate_and_convert_ask_user_question_args(duplicate_labels),
        Err(
            "Question texts must be unique, option labels must be unique within each question"
                .to_string()
        )
    );
}
