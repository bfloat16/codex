/// Prompt used to create a handoff summary during local history compaction.
pub const SUMMARIZATION_PROMPT: &str = include_str!("../templates/compact/prompt.md");

/// Prompt used for partial "Summarize from here" compaction (preserving earlier messages verbatim).
pub const PARTIAL_SUMMARIZATION_PROMPT: &str =
    include_str!("../templates/compact/partial_prompt.md");

/// Closing reminder appended after optional boundary/user guidance in partial compaction requests.
pub const PARTIAL_SUMMARIZATION_TRAILER: &str = "\n\nREMINDER: Do NOT call any tools. Respond with plain text only — an <analysis> block followed by a <summary> block. Tool calls will be rejected and you will fail the task.";

/// Instruction appended to a generated compaction summary for the next model turn.
pub const SUMMARY_SUFFIX: &str = include_str!("../templates/compact/summary_suffix.md");

/// Instruction appended to a generated partial compaction summary when earlier messages are kept verbatim.
pub const PARTIAL_SUMMARY_SUFFIX: &str =
    include_str!("../templates/compact/partial_summary_suffix.md");

/// Legacy instruction that was prepended to summaries before [`SUMMARY_SUFFIX`] was introduced.
///
/// Keep this available so existing rollout entries can still be recognized and replayed.
pub const SUMMARY_PREFIX: &str = include_str!("../templates/compact/summary_prefix.md");
