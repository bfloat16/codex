//! Tests shared command-line option inheritance.

use pretty_assertions::assert_eq;
use std::path::PathBuf;

use super::SharedCliOptions;

#[test]
fn inherits_worktree_from_root_without_clearing_subcommand_choice() {
    let mut options = SharedCliOptions::default();
    let root = SharedCliOptions {
        worktree: true,
        ..Default::default()
    };
    options.inherit_exec_root_options(&root);
    assert!(options.worktree);

    options.inherit_exec_root_options(&SharedCliOptions::default());
    assert!(options.worktree);
}

#[test]
fn applies_worktree_subcommand_override_without_clearing_root_choice() {
    let mut options = SharedCliOptions::default();
    options.apply_subcommand_overrides(SharedCliOptions {
        worktree: true,
        ..Default::default()
    });
    assert!(options.worktree);

    options.apply_subcommand_overrides(SharedCliOptions::default());
    assert!(options.worktree);
}

#[test]
fn inherits_and_overrides_audio_attachments() {
    let mut options = SharedCliOptions {
        audio: vec![PathBuf::from("sub.wav")],
        ..Default::default()
    };
    options.inherit_exec_root_options(&SharedCliOptions {
        audio: vec![PathBuf::from("root.mp3")],
        ..Default::default()
    });
    assert_eq!(
        options.audio,
        vec![PathBuf::from("root.mp3"), PathBuf::from("sub.wav")]
    );

    options.apply_subcommand_overrides(SharedCliOptions {
        audio: vec![PathBuf::from("override.m4a")],
        ..Default::default()
    });
    assert_eq!(options.audio, vec![PathBuf::from("override.m4a")]);
}

#[test]
fn inherits_and_overrides_environment_selection() {
    let mut options = SharedCliOptions::default();
    options.inherit_exec_root_options(&SharedCliOptions {
        environments: vec!["a100-s04".to_string(), "local".to_string()],
        ..Default::default()
    });
    assert_eq!(
        options.environments,
        vec!["a100-s04".to_string(), "local".to_string()]
    );

    options.apply_subcommand_overrides(SharedCliOptions {
        environments: vec!["local".to_string()],
        ..Default::default()
    });
    assert_eq!(options.environments, vec!["local".to_string()]);
}

#[test]
fn env_flag_parses_comma_separated_and_repeated_values_without_consuming_prompt() {
    use clap::Parser;

    #[derive(Parser)]
    struct TestCli {
        #[command(flatten)]
        shared: SharedCliOptions,
        prompt: Option<String>,
    }

    let comma = TestCli::try_parse_from(["codex", "--env", "a100-s04,local", "list files"])
        .expect("comma-separated --env should parse");
    assert_eq!(
        comma.shared.environments,
        vec!["a100-s04".to_string(), "local".to_string()]
    );
    assert_eq!(comma.prompt.as_deref(), Some("list files"));

    let repeated =
        TestCli::try_parse_from(["codex", "--env", "a100-s04", "--env", "local", "list files"])
            .expect("repeated --env should parse");
    assert_eq!(
        repeated.shared.environments,
        vec!["a100-s04".to_string(), "local".to_string()]
    );
    assert_eq!(repeated.prompt.as_deref(), Some("list files"));
}
