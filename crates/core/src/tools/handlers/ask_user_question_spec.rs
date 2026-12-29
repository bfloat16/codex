use std::collections::BTreeMap;
use std::collections::HashSet;

use codex_protocol::request_user_input::RequestUserInputQuestion;
use codex_protocol::request_user_input::RequestUserInputQuestionOption;
use codex_tools::JsonSchema;
use codex_tools::ResponsesApiTool;
use codex_tools::ToolSpec;
use serde::Deserialize;

pub const ASK_USER_QUESTION_TOOL_NAME: &str = "ask_user_question";
pub const MIN_QUESTIONS: usize = 1;
pub const MAX_QUESTIONS: usize = 12;
pub const MAX_OPTIONS: usize = 12;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct AskUserQuestionOptionInput {
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub preview: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct AskUserQuestionInput {
    pub question: String,
    #[serde(default)]
    pub header: String,
    #[serde(default)]
    pub options: Vec<AskUserQuestionOptionInput>,
    #[serde(default, rename = "multiSelect")]
    pub multi_select: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct AskUserQuestionToolArgs {
    pub questions: Vec<AskUserQuestionInput>,
}

pub fn create_ask_user_question_tool() -> ToolSpec {
    let option_props = BTreeMap::from([
        (
            "label".to_string(),
            JsonSchema::string(Some(
                "The display text for this option that the user will select. Keep it concise and clear."
                    .to_string(),
            )),
        ),
        (
            "description".to_string(),
            JsonSchema::string(Some(
                "Optional short explanation of what this option means or its trade-offs."
                    .to_string(),
            )),
        ),
        (
            "preview".to_string(),
            JsonSchema::string(Some(
                "Optional preview content shown when this option is focused. Use this for concrete visual comparisons such as ASCII mockups, code snippets, diagrams, or config examples (markdown format). Supported for single-select questions."
                    .to_string(),
            )),
        ),
    ]);

    let options_schema = JsonSchema::array(
        JsonSchema::object(
            option_props,
            Some(vec!["label".to_string()]),
            Some(false.into()),
        ),
        Some(
            "Optional choices for this question (up to 12 options). Omit or pass an empty array for a free-text-only question. Do not include an 'Other' option; free-text input is provided automatically."
                .to_string(),
        ),
    );

    let question_props = BTreeMap::from([
        (
            "question".to_string(),
            JsonSchema::string(Some(
                "The complete question to ask the user. Should be clear and specific. Example: \"Which library should we use for date formatting?\""
                    .to_string(),
            )),
        ),
        (
            "header".to_string(),
            JsonSchema::string(Some(
                "Optional short label displayed as a chip/tag (recommended <= 12 chars). For example: \"Auth method\", \"Library\", \"Approach\"."
                    .to_string(),
            )),
        ),
        ("options".to_string(), options_schema),
        (
            "multiSelect".to_string(),
            JsonSchema::boolean(Some(
                "Optional (default false). Set to true to allow the user to select multiple options instead of just one."
                    .to_string(),
            )),
        ),
    ]);

    let mut questions_schema = JsonSchema::array(
        JsonSchema::object(
            question_props,
            Some(vec!["question".to_string()]),
            Some(false.into()),
        ),
        Some(
            "Questions to ask the user (1-12 questions; users may answer selectively and leave optional questions unanswered)."
                .to_string(),
        ),
    );
    questions_schema.min_items = Some(MIN_QUESTIONS);

    let properties = BTreeMap::from([("questions".to_string(), questions_schema)]);

    ToolSpec::Function(ResponsesApiTool {
        name: ASK_USER_QUESTION_TOOL_NAME.to_string(),
        description: ask_user_question_tool_description(),
        strict: false,
        defer_loading: None,
        parameters: JsonSchema::object(
            properties,
            Some(vec!["questions".to_string()]),
            Some(false.into()),
        ),
        output_schema: None,
    })
}

pub fn ask_user_question_tool_description() -> String {
    concat!(
        "Asks the user one or more structured or free-text questions in an interactive dialog and waits for the response. Use it for decisions only the user can make, including yes/no scope choices, preferences and missing requirements. Check the request and code first and use sensible defaults for minor details.\n\n",
        "Ask each question in the dialog itself. Include the context needed to answer it, since the user may see only the dialog. Put the most important question first and prefer a few concrete choices. Use free text for open-ended questions.\n\n",
        "Send updates and answers through commentary. Use the dedicated approval flow for execution permissions. A skipped question never grants consent.\n\n",
        "- Only `question` is required for each item; `header`, `options`, `description`, `preview`, and `multiSelect` can be provided as needed\n",
        "- Omit `options` for a free-text-only question, or provide up to 12 choices\n",
        "- Users can type their own answer or skip a question. Apply a default only when the decision is optional\n",
        "- Use multiSelect: true to allow multiple answers to be selected for a question\n",
        "- If you recommend a specific option, make that the first option in the list and add \"(Recommended)\" at the end of the label\n",
        "- Use the optional `preview` field on options (markdown format) when comparing concrete visual artifacts like ASCII mockups, code snippets, diagrams, or config examples (single-select questions only)\n\n",
        "Plan mode note: In plan mode, use this tool to clarify requirements or choose between approaches BEFORE finalizing your plan. Do NOT use this tool to ask \"Is my plan ready?\" or \"Should I proceed?\" — present your final `<proposed_plan>` directly instead."
    )
    .to_string()
}

pub(crate) fn validate_and_convert_ask_user_question_args(
    args: AskUserQuestionToolArgs,
) -> Result<Vec<RequestUserInputQuestion>, String> {
    if args.questions.len() < MIN_QUESTIONS || args.questions.len() > MAX_QUESTIONS {
        return Err(format!(
            "{ASK_USER_QUESTION_TOOL_NAME} requires between {MIN_QUESTIONS} and {MAX_QUESTIONS} questions"
        ));
    }

    let mut seen_questions = HashSet::with_capacity(args.questions.len());
    let mut converted = Vec::with_capacity(args.questions.len());

    for (index, question) in args.questions.into_iter().enumerate() {
        let question_text = question.question.trim().to_string();
        if question_text.is_empty() {
            return Err("question text must not be empty".to_string());
        }
        if !seen_questions.insert(question_text.clone()) {
            return Err(
                "Question texts must be unique, option labels must be unique within each question"
                    .to_string(),
            );
        }

        let header = {
            let trimmed = question.header.trim();
            if trimmed.is_empty() {
                format!("Q{}", index + 1)
            } else {
                trimmed.to_string()
            }
        };

        if question.options.len() > MAX_OPTIONS {
            return Err(format!(
                "each question may provide at most {MAX_OPTIONS} options"
            ));
        }

        let (options, has_preview) = if question.options.is_empty() {
            (None, false)
        } else {
            let mut seen_labels = HashSet::with_capacity(question.options.len());
            let mut converted_options = Vec::with_capacity(question.options.len());
            let mut has_preview = false;

            for option in question.options {
                let label = option.label.trim().to_string();
                if label.is_empty() {
                    return Err("option labels must not be empty".to_string());
                }
                if !seen_labels.insert(label.clone()) {
                    return Err(
                        "Question texts must be unique, option labels must be unique within each question"
                            .to_string(),
                    );
                }
                let preview = option
                    .preview
                    .filter(|content| !content.trim().is_empty())
                    .filter(|_| !question.multi_select);
                if preview.is_some() {
                    has_preview = true;
                }
                converted_options.push(RequestUserInputQuestionOption {
                    label,
                    description: option.description,
                    preview,
                });
            }
            (Some(converted_options), has_preview)
        };

        let multi_select = question.multi_select && options.is_some();

        converted.push(RequestUserInputQuestion {
            id: question_text.clone(),
            header,
            question: question_text,
            // Standard, multi-select, and freeform-only questions always allow custom text.
            // Preview-enabled single-select questions use the preview + Notes view instead.
            is_other: !has_preview,
            is_secret: false,
            multi_select,
            options,
        });
    }

    Ok(converted)
}

#[cfg(test)]
#[path = "../../../test/tools/handlers/ask_user_question_spec_tests.rs"]
mod tests;
