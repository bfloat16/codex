use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn ask_user_question_schema_matches_claude_code_contract() {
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
    assert_eq!(questions["maxItems"], json!(4));
    assert_eq!(
        questions["items"]["required"],
        json!(["question", "header", "options", "multiSelect"])
    );
    let options = &questions["items"]["properties"]["options"];
    assert_eq!(options["minItems"], json!(2));
    assert_eq!(options["maxItems"], json!(4));
    assert_eq!(
        options["items"]["required"],
        json!(["label", "description"])
    );
    assert!(options["items"]["properties"]["preview"].is_object());
}

#[test]
fn validate_and_convert_accepts_standard_multi_and_preview_questions() {
    let args: AskUserQuestionToolArgs = serde_json::from_value(json!({
        "questions": [
            {
                "question": "Which database should we use?",
                "header": "Database",
                "multiSelect": false,
                "options": [
                    {
                        "label": "PostgreSQL (Recommended)",
                        "description": "Strong ACID guarantees."
                    },
                    {
                        "label": "SQLite",
                        "description": "Single-file local storage."
                    }
                ]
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
                "multiSelect": false,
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
            }
        ]
    }))
    .expect("valid args");

    let converted = validate_and_convert_ask_user_question_args(args).expect("should validate");
    assert_eq!(converted.len(), 3);
    assert_eq!(converted[0].id, "Which database should we use?");
    assert_eq!(converted[0].header, "Database");
    assert!(converted[0].is_other);
    assert!(!converted[0].multi_select);

    assert!(converted[1].multi_select);
    assert!(converted[1].is_other);
    assert_eq!(
        converted[1].options.as_ref().expect("options")[0].preview,
        None,
        "preview must be ignored on multiSelect questions"
    );

    assert!(!converted[2].multi_select);
    assert!(
        !converted[2].is_other,
        "preview single-select questions use preview + Notes without Other"
    );
    assert_eq!(
        converted[2].options.as_ref().expect("options")[0]
            .preview
            .as_deref(),
        Some("```\n[nav] | [main]\n```")
    );
}

#[test]
fn validate_rejects_out_of_range_and_duplicate_inputs() {
    let empty: AskUserQuestionToolArgs =
        serde_json::from_value(json!({ "questions": [] })).expect("parse");
    assert!(validate_and_convert_ask_user_question_args(empty).is_err());

    let too_few_options: AskUserQuestionToolArgs = serde_json::from_value(json!({
        "questions": [{
            "question": "Pick one?",
            "header": "Pick",
            "multiSelect": false,
            "options": [{ "label": "Only", "description": "One choice" }]
        }]
    }))
    .expect("parse");
    assert!(validate_and_convert_ask_user_question_args(too_few_options).is_err());

    let duplicate_questions: AskUserQuestionToolArgs = serde_json::from_value(json!({
        "questions": [
            {
                "question": "Same?",
                "header": "One",
                "multiSelect": false,
                "options": [
                    { "label": "A", "description": "A" },
                    { "label": "B", "description": "B" }
                ]
            },
            {
                "question": "Same?",
                "header": "Two",
                "multiSelect": false,
                "options": [
                    { "label": "A", "description": "A" },
                    { "label": "B", "description": "B" }
                ]
            }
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
            "header": "Pick",
            "multiSelect": false,
            "options": [
                { "label": "Same", "description": "First" },
                { "label": "Same", "description": "Second" }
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
