use super::*;
use pretty_assertions::assert_eq;

#[test]
fn resume_parses_prompt_after_global_flags() {
    const PROMPT: &str = "echo resume-with-global-flags-after-subcommand";
    let cli = Cli::parse_from([
        "codex-exec",
        "resume",
        "--last",
        "--json",
        "--model",
        "gpt-5.2-codex",
        "--dangerously-bypass-approvals-and-sandbox",
        "--skip-git-repo-check",
        "--ephemeral",
        "--ignore-user-config",
        "--ignore-rules",
        PROMPT,
    ]);

    assert!(cli.ephemeral);
    assert!(cli.ignore_user_config);
    assert!(cli.ignore_rules);
    let Some(Command::Resume(args)) = cli.command else {
        panic!("expected resume command");
    };
    let effective_prompt = args.prompt.clone().or_else(|| {
        if args.last {
            args.session_id.clone()
        } else {
            None
        }
    });
    assert_eq!(effective_prompt.as_deref(), Some(PROMPT));
}

#[test]
fn resume_accepts_output_flags_after_subcommand() {
    const PROMPT: &str = "echo resume-with-output-file";
    let cli = Cli::parse_from([
        "codex-exec",
        "resume",
        "session-123",
        "-o",
        "/tmp/resume-output.md",
        "--output-schema",
        "/tmp/schema.json",
        PROMPT,
    ]);

    assert_eq!(
        cli.last_message_file,
        Some(PathBuf::from("/tmp/resume-output.md"))
    );
    assert_eq!(cli.output_schema, Some(PathBuf::from("/tmp/schema.json")));
    let Some(Command::Resume(args)) = cli.command else {
        panic!("expected resume command");
    };
    assert_eq!(args.session_id.as_deref(), Some("session-123"));
    assert_eq!(args.prompt.as_deref(), Some(PROMPT));
}

#[test]
fn fork_parses_prompt_after_global_flags() {
    const PROMPT: &str = "continue on the fork";
    let cli = Cli::parse_from([
        "codex-exec",
        "fork",
        "session-123",
        "--json",
        "--model",
        "gpt-5.2-codex",
        "--thread-source",
        "automated_review",
        "--skip-git-repo-check",
        "--ephemeral",
        PROMPT,
    ]);

    assert!(cli.json);
    assert!(cli.ephemeral);
    assert_eq!(
        cli.thread_source,
        Some(ThreadSource::Feature("automated_review".to_string()))
    );
    let Some(Command::Fork(args)) = cli.command else {
        panic!("expected fork command");
    };
    assert_eq!(args.session_id, "session-123");
    assert_eq!(args.prompt.as_deref(), Some(PROMPT));
}

#[test]
fn parses_audio_attachments_on_root_resume_and_fork() {
    let root = Cli::parse_from([
        "codex-exec",
        "--audio",
        "clip1.wav,clip2.mp3",
        "--",
        "transcribe",
    ]);
    assert_eq!(
        root.audio,
        vec![PathBuf::from("clip1.wav"), PathBuf::from("clip2.mp3")]
    );
    assert_eq!(root.prompt.as_deref(), Some("transcribe"));

    let resume = Cli::parse_from([
        "codex-exec",
        "resume",
        "--last",
        "--audio",
        "follow_up.m4a",
        "summarize",
    ]);
    let Some(Command::Resume(resume_args)) = resume.command else {
        panic!("expected resume command");
    };
    assert_eq!(resume_args.audio, vec![PathBuf::from("follow_up.m4a")]);
    assert_eq!(resume_args.prompt.as_deref(), Some("summarize"));

    let fork = Cli::parse_from([
        "codex-exec",
        "fork",
        "session-123",
        "--audio",
        "fork_clip.ogg",
        "analyze",
    ]);
    let Some(Command::Fork(fork_args)) = fork.command else {
        panic!("expected fork command");
    };
    assert_eq!(fork_args.audio, vec![PathBuf::from("fork_clip.ogg")]);
    assert_eq!(fork_args.prompt.as_deref(), Some("analyze"));
}

#[test]
fn parses_config_isolation_flags() {
    let cli = Cli::parse_from([
        "codex-exec",
        "--ignore-user-config",
        "--ignore-rules",
        "summarize",
    ]);

    assert!(cli.ignore_user_config);
    assert!(cli.ignore_rules);
}

#[test]
fn approve_for_me_flag_applies_to_resume_when_passed_at_exec_root() {
    for flag in ["--approve-for-me", "--not-so-yolo"] {
        let cli = Cli::parse_from(["codex-exec", flag, "resume", "--last"]);

        assert!(cli.auto_review);
    }
}

#[test]
fn approve_for_me_flag_conflicts_with_other_sandbox_modes() {
    for conflicting_args in [
        vec!["--sandbox", "read-only"],
        vec!["--dangerously-bypass-approvals-and-sandbox"],
    ] {
        let mut args = vec!["codex-exec", "--approve-for-me"];
        args.extend(conflicting_args);
        args.push("summarize");

        let error = Cli::try_parse_from(args).expect_err("flags should conflict");
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }
}

#[test]
fn worktree_flag_is_accepted_after_fork_subcommand() {
    let cli = Cli::try_parse_from(["codex-exec", "fork", "session-id", "--worktree"])
        .expect("worktree should be a global exec argument");

    assert!(cli.worktree);
    assert!(matches!(cli.command, Some(Command::Fork(_))));
}

#[test]
fn worktree_flag_is_accepted_before_fork_subcommand() {
    let cli = Cli::try_parse_from(["codex-exec", "--worktree", "fork", "session-id"])
        .expect("worktree should be accepted before the fork subcommand");

    assert!(cli.worktree);
    assert!(matches!(cli.command, Some(Command::Fork(_))));
}
