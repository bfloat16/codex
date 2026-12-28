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
        environment: Some("a100-s04".to_string()),
        ..Default::default()
    });
    assert_eq!(options.environment.as_deref(), Some("a100-s04"));

    options.apply_subcommand_overrides(SharedCliOptions {
        environment: Some("local".to_string()),
        ..Default::default()
    });
    assert_eq!(options.environment.as_deref(), Some("local"));
}
