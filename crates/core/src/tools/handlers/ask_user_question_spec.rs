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
pub const MAX_QUESTIONS: usize = 4;
pub const MIN_OPTIONS: usize = 2;
pub const MAX_OPTIONS: usize = 4;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct AskUserQuestionOptionInput {
    pub label: String,
    pub description: String,
    #[serde(default)]
    pub preview: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct AskUserQuestionInput {
    pub question: String,
    pub header: String,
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
                "The display text for this option that the user will click or select. Should be concise (1-5 words) and clearly describe the choice."
                    .to_string(),
            )),
        ),
        (
            "description".to_string(),
            JsonSchema::string(Some(
                "Explanation of what this option means or what will happen if chosen. Useful for providing context about trade-offs or implications."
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

    let mut options_schema = JsonSchema::array(
        JsonSchema::object(
            option_props,
            Some(vec!["label".to_string(), "description".to_string()]),
            Some(false.into()),
        ),
        Some(
            "The available choices for this question. Must have 2-4 options. Each option should be a distinct, mutually exclusive choice (unless multiSelect is enabled). There should be no 'Other' option, that will be provided automatically."
                .to_string(),
        ),
    );
    options_schema.min_items = Some(MIN_OPTIONS);
    options_schema.max_items = Some(MAX_OPTIONS);

    let question_props = BTreeMap::from([
        (
            "question".to_string(),
            JsonSchema::string(Some(
                "The complete question to ask the user. Should be clear, specific, and end with a question mark. Example: \"Which library should we use for date formatting?\" If multiSelect is true, phrase it accordingly, e.g. \"Which features do you want to enable?\""
                    .to_string(),
            )),
        ),
        (
            "header".to_string(),
            JsonSchema::string(Some(
                "Very short label displayed as a chip/tag (max 12 chars). For example: \"Auth method\", \"Library\", \"Approach\"."
                    .to_string(),
            )),
        ),
        ("options".to_string(), options_schema),
        (
            "multiSelect".to_string(),
            JsonSchema::boolean(Some(
                "Set to true to allow the user to select multiple options instead of just one. Use when choices are not mutually exclusive."
                    .to_string(),
            )),
        ),
    ]);

    let mut questions_schema = JsonSchema::array(
        JsonSchema::object(
            question_props,
            Some(vec![
                "question".to_string(),
                "header".to_string(),
                "options".to_string(),
                "multiSelect".to_string(),
            ]),
            Some(false.into()),
        ),
        Some("Questions to ask the user (1-4 questions)".to_string()),
    );
    questions_schema.min_items = Some(MIN_QUESTIONS);
    questions_schema.max_items = Some(MAX_QUESTIONS);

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
        "Asks the user multiple choice questions to gather information, clarify ambiguity, understand preferences, make decisions or offer them choices.\n\n",
        "Use this tool when you need to ask the user questions during execution. This allows you to:\n",
        "1. Gather user preferences or requirements\n",
        "2. Clarify ambiguous instructions\n",
        "3. Get decisions on implementation choices as you work\n",
        "4. Offer choices to the user about what direction to take.\n\n",
        "Usage notes:\n",
        "- Users will always be able to select \"Other\" to provide custom text input\n",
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

    for question in args.questions {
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

        let header = question.header.trim().to_string();
        if header.is_empty() {
            return Err("question header must not be empty".to_string());
        }

        if question.options.len() < MIN_OPTIONS || question.options.len() > MAX_OPTIONS {
            return Err(format!(
                "each question must provide between {MIN_OPTIONS} and {MAX_OPTIONS} options"
            ));
        }

        let mut seen_labels = HashSet::with_capacity(question.options.len());
        let mut options = Vec::with_capacity(question.options.len());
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
            options.push(RequestUserInputQuestionOption {
                label,
                description: option.description,
                preview,
            });
        }

        converted.push(RequestUserInputQuestion {
            id: question_text.clone(),
            header,
            question: question_text,
            // Standard and multi-select questions always include "Other".
            // Preview-enabled single-select questions use the preview + Notes view instead.
            is_other: !has_preview,
            is_secret: false,
            multi_select: question.multi_select,
            options: Some(options),
        });
    }

    Ok(converted)
}

#[cfg(test)]
#[path = "../../../test/tools/handlers/ask_user_question_spec_tests.rs"]
mod tests;
