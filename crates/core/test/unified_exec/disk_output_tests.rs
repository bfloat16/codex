use super::*;
use pretty_assertions::assert_eq;

#[test]
fn detects_interactive_prompt_patterns_including_ansi_cr_and_passwords() {
    assert!(looks_like_interactive_prompt(
        "Proceed with install? (y/n) "
    ));
    assert!(looks_like_interactive_prompt("Install package [Y/n]"));
    assert!(looks_like_interactive_prompt(
        "Install package [\x1b[1mY\x1b[0m/n] "
    ));
    assert!(looks_like_interactive_prompt(
        "Are you sure you want to continue? (yes/no)"
    ));
    assert!(looks_like_interactive_prompt(
        "Some log line\nDo you want to overwrite the config?\x1b[0m "
    ));
    assert!(looks_like_interactive_prompt("Press Enter to continue"));
    assert!(looks_like_interactive_prompt("Overwrite? "));
    assert!(looks_like_interactive_prompt("[sudo] password for alice: "));
    assert!(looks_like_interactive_prompt(
        "Enter passphrase for key '/home/alice/.ssh/id_ed25519': "
    ));

    // Carriage-return overwrite supersedes an earlier prompt on the same line.
    assert!(!looks_like_interactive_prompt(
        "Are you sure? (y/n)\rInstalling packages..."
    ));
    assert!(!looks_like_interactive_prompt(
        "Compiling codex-core v0.1.0"
    ));
    assert!(!looks_like_interactive_prompt(
        "Are you sure? line earlier\nRunning tests..."
    ));
    assert!(!looks_like_interactive_prompt(""));
}

#[tokio::test]
async fn disk_output_writer_enforces_size_cap_and_reads_utf8_safe_tail() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("proc-42-call.output");
    let stats = Arc::new(DiskOutputStats::new());
    let mut writer = DiskOutputWriter::new(path.clone(), Arc::clone(&stats), /*max_bytes*/ 16);

    assert_eq!(
        writer.append(b"0123456789").await,
        DiskWriteOutcome::Written
    );
    assert_eq!(stats.bytes_written(), 10);

    assert_eq!(
        writer.append(b"abcdefghij").await,
        DiskWriteOutcome::SizeCapExceeded
    );
    assert!(writer.is_capped());
    assert_eq!(stats.bytes_written(), 16);
    assert_eq!(
        writer.append(b"ignored").await,
        DiskWriteOutcome::SizeCapExceeded
    );
    writer.flush().await;

    let content = tokio::fs::read_to_string(&path).await?;
    assert!(content.starts_with("0123456789abcdef"));
    assert!(content.contains("output truncated: exceeded 16 B disk cap"));

    // Verify mid-UTF-8 seek skips leading continuation bytes cleanly.
    let utf8_path = dir.path().join("utf8.output");
    tokio::fs::write(&utf8_path, "aa😀bb").await?;
    // "aa😀bb" is 2 + 4 + 2 = 8 bytes; reading the last 4 bytes starts mid-emoji.
    let tail = read_file_tail(&utf8_path, /*max_bytes*/ 4).await?;
    assert_eq!(tail, "bb");
    assert!(!tail.contains('\u{FFFD}'));
    Ok(())
}
