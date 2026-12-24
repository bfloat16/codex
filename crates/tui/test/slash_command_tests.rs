use pretty_assertions::assert_eq;
use std::str::FromStr;

use super::SlashCommand;

#[test]
fn stop_command_is_canonical_name() {
    assert_eq!(SlashCommand::Stop.command(), "stop");
}

#[test]
fn clean_alias_parses_to_stop_command() {
    assert_eq!(SlashCommand::from_str("clean"), Ok(SlashCommand::Stop));
}

#[test]
fn certain_commands_are_available_during_task() {
    assert!(SlashCommand::Goal.available_during_task());
    assert!(SlashCommand::Ide.available_during_task());
    assert!(SlashCommand::Title.available_during_task());
    assert!(SlashCommand::Statusline.available_during_task());
    assert!(SlashCommand::Raw.available_during_task());
    assert!(SlashCommand::Raw.available_in_side_conversation());
    assert!(SlashCommand::Raw.supports_inline_args());
}

#[test]
fn auto_review_command_is_approve() {
    assert_eq!(SlashCommand::AutoReview.command(), "approve");
    assert_eq!(
        SlashCommand::from_str("approve"),
        Ok(SlashCommand::AutoReview)
    );
}
