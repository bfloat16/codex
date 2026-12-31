use codex_shell_command::bash::parse_shell_script_into_commands;
use pretty_assertions::assert_eq;

#[test]
fn checks_every_stage_of_read_only_git_bash_pipelines() {
    for (script, allowed) in [
        ("pwd && git -C src status --short", true),
        ("git diff --stat && git log -5 --oneline", true),
        ("rg -n 'TODO' src | head -20", true),
        ("sed -n '20,50p' src/lib.rs", true),
        ("find src -type f -name '*.rs'", true),
        ("cat notes | tee copy", false),
        ("git diff --output=patch.txt", false),
        ("sed -i 's/x/y/g' file", false),
        ("find . -delete", false),
        ("rg --pre=helper pattern", false),
    ] {
        let commands = parse_shell_script_into_commands(script).unwrap();
        assert_eq!(
            commands.iter().all(|cmd| super::allows(cmd)),
            allowed,
            "{script}"
        );
    }
}
