use super::*;
use pretty_assertions::assert_eq;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;

#[tokio::test]
async fn git_metadata_commands_do_not_inherit_stdin() {
    const CHILD_ENV: &str = "CODEX_GIT_UTILS_STDIN_CHILD";

    if std::env::var_os(CHILD_ENV).is_some() {
        let temp_dir = tempfile::tempdir().expect("create temp dir");
        let status = Command::new("git")
            .args(["init", "-q"])
            .current_dir(temp_dir.path())
            .stdin(Stdio::null())
            .status()
            .await
            .expect("initialize test repository");
        assert!(status.success(), "initialize test repository");

        let git = Path::new("git");
        let mut runner = LocalFsmonitorProbeRunner {
            git,
            cwd: temp_dir.path(),
        };
        assert!(
            crate::FsmonitorProbeRunner::run_probe(&mut runner, &["cat-file", "--batch"])
                .await
                .is_some()
        );
        assert!(
            run_git_command_with_timeout_from(
                git,
                &["cat-file", "--batch"],
                temp_dir.path(),
                crate::FsmonitorOverride::Disabled,
            )
            .await
            .is_some()
        );
        return;
    }

    let mut child = Command::new(std::env::current_exe().expect("find current test executable"))
        .args(["git_metadata_commands_do_not_inherit_stdin", "--nocapture"])
        .env(CHILD_ENV, "1")
        .stdin(Stdio::piped())
        .spawn()
        .expect("spawn child test process");
    let stdin = child.stdin.take().expect("hold child stdin open");
    let status = child.wait().await.expect("wait for child test process");
    drop(stdin);

    assert!(status.success(), "child test process failed: {status}");
}

#[test]
fn canonicalize_git_remote_url_normalizes_github_variants() {
    for remote in [
        "git@github.com:OpenAI/Codex.git",
        "ssh://git@github.com/openai/codex.git",
        "ssh://git@github.com:22/OpenAI/Codex.git",
        "https://github.com/openai/codex.git",
        "https://github.com:443/openai/codex.git",
        "https://token@github.com/openai/codex/",
        "github.com/OpenAI/Codex.git",
    ] {
        assert_eq!(
            canonicalize_git_remote_url(remote),
            Some("github.com/openai/codex".to_string())
        );
    }
}

#[test]
fn canonicalize_git_remote_url_handles_ghe_without_lowercasing_path() {
    assert_eq!(
        canonicalize_git_remote_url("git@ghe.company.com:Org/Repo.git"),
        Some("ghe.company.com/Org/Repo".to_string())
    );
    assert_eq!(
        canonicalize_git_remote_url("ssh://git@ghe.company.com:2222/Org/Repo.git"),
        Some("ghe.company.com:2222/Org/Repo".to_string())
    );
}

#[test]
fn canonicalize_git_remote_url_rejects_non_repository_values() {
    for remote in ["", "file:///tmp/repo", "github.com/openai", "/tmp/repo"] {
        assert_eq!(canonicalize_git_remote_url(remote), None);
    }
}

/// Fetch remotes must be sanitized before they enter workspace metadata.
#[test]
fn parse_git_remote_urls_sanitizes_fetch_credentials() {
    let remotes = parse_git_remote_urls(
        "origin\thttps://alice:secret@github.com/org/repo.git (fetch)\n\
         origin\thttps://alice:secret@github.com/org/repo.git (push)\n\
         upstream\tgit@github.com:org/upstream.git (fetch)\n",
    );

    assert_eq!(
        remotes,
        Some(BTreeMap::from([
            (
                "origin".to_string(),
                SanitizedGitUrl::try_from("https://github.com/org/repo.git")
                    .expect("parse expected remote URL"),
            ),
            (
                "upstream".to_string(),
                SanitizedGitUrl::try_from("git@github.com:org/upstream.git")
                    .expect("parse expected remote URL"),
            ),
        ]))
    );
}

/// Malformed remote entries are omitted instead of leaking their raw contents.
#[test]
fn parse_git_remote_urls_skips_malformed_entries() {
    let remotes = parse_git_remote_urls(
        "bad\thttps://alice:secret@[invalid (fetch)\n\
         origin\thttps://github.com/org/repo.git (fetch)\n",
    );

    assert_eq!(
        remotes,
        Some(BTreeMap::from([(
            "origin".to_string(),
            SanitizedGitUrl::try_from("https://github.com/org/repo.git")
                .expect("parse expected remote URL"),
        )]))
    );
}

/// Both metadata collection paths must sanitize credentials introduced by `insteadOf`.
#[tokio::test]
async fn git_metadata_collection_sanitizes_rewritten_remote_credentials() {
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let repo = temp_dir.path();

    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(repo)
        .status()
        .expect("initialize test repository");
    assert!(status.success(), "initialize test repository");

    let status = std::process::Command::new("git")
        .args([
            "config",
            "url.https://alice:secret-token@example.invalid/.insteadOf",
            "https://short.invalid/",
        ])
        .current_dir(repo)
        .status()
        .expect("configure credential-bearing remote rewrite");
    assert!(
        status.success(),
        "configure credential-bearing remote rewrite"
    );

    let status = std::process::Command::new("git")
        .args([
            "remote",
            "add",
            "origin",
            "https://short.invalid/org/repo.git",
        ])
        .current_dir(repo)
        .status()
        .expect("configure rewritten remote");
    assert!(status.success(), "configure rewritten remote");

    let git_info = collect_git_info(repo).await.expect("collect git info");
    let remotes = get_git_remote_urls_assume_git_repo(repo).await;
    let expected = SanitizedGitUrl::try_from("https://example.invalid/org/repo.git")
        .expect("parse expected remote URL");

    assert_eq!(
        (git_info.repository_url, remotes),
        (
            Some(expected.clone()),
            Some(BTreeMap::from([("origin".to_string(), expected)])),
        )
    );
}

#[tokio::test]
async fn local_git_branches_excludes_detached_head_entry() {
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let repo = temp_dir.path();
    let envs = vec![
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
    ];
    let run_git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .envs(envs.clone())
            .args(args)
            .current_dir(repo)
            .status()
            .expect("run Git command");
        assert_eq!(status.code(), Some(0), "Git command failed: {args:?}");
    };

    run_git(&["init", "-q", "--initial-branch=main"]);
    run_git(&[
        "-c",
        "user.name=Codex Tests",
        "-c",
        "user.email=codex-tests@example.com",
        "commit",
        "--allow-empty",
        "-q",
        "-m",
        "initial",
    ]);
    run_git(&["branch", "feature/local"]);
    run_git(&["checkout", "--detach", "-q"]);

    assert_eq!(
        local_git_branches(repo).await,
        vec!["main".to_string(), "feature/local".to_string()]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn fsmonitor_override_rejects_configured_helper() {
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let git = temp_dir.path().join("git");
    let log = temp_dir.path().join("git.log");
    std::fs::write(
        &git,
        "#!/bin/sh\n\
         if [ \"$1\" = \"-c\" ] && [ \"$2\" = \"safe.bareRepository=explicit\" ]; then shift 2; fi\n\
         printf '%s\\n' \"$*\" >>\"$0.log\"\n\
         case \"$1\" in\n\
         config) printf '/tmp/fsmonitor-helper\\000' ;;\n\
         *) printf 'worktree output\\n' ;;\n\
         esac\n",
    )
    .expect("write fake Git");
    let mut permissions = std::fs::metadata(&git)
        .expect("read fake Git metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&git, permissions).expect("mark fake Git executable");

    // The config response mirrors:
    // git -c core.fsmonitor=/tmp/fsmonitor-helper \
    //   config --null --get core.fsmonitor
    let fsmonitor = detect_local_fsmonitor_override(&git, temp_dir.path()).await;
    let output = run_git_command_with_timeout_from(
        &git,
        &["status", "--porcelain"],
        temp_dir.path(),
        fsmonitor,
    )
    .await
    .expect("run fake Git");

    assert_eq!(
        (output.status.code(), output.stdout),
        (Some(0), b"worktree output\n".to_vec())
    );
    let disabled_hooks = format!("core.hooksPath={DISABLED_HOOKS_PATH}");
    assert_eq!(
        std::fs::read_to_string(log)
            .expect("read fake Git log")
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>(),
        vec![
            "config --null --get core.fsmonitor".to_string(),
            "config --null --type=bool --fixed-value --get core.fsmonitor /tmp/fsmonitor-helper"
                .to_string(),
            format!("-c {disabled_hooks} -c core.fsmonitor=false status --porcelain"),
        ]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn fsmonitor_override_uses_effective_layered_config_value() {
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let repo = temp_dir.path().join("repo");
    std::fs::create_dir(&repo).expect("create repository directory");
    let init_status = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .expect("initialize test repository");
    assert_eq!(init_status.code(), Some(0), "initialize test repository");

    let git = temp_dir.path().join("git");
    let global_config = temp_dir.path().join("git.global");
    let log = temp_dir.path().join("git.log");
    std::fs::write(
        &git,
        "#!/bin/sh\n\
         if [ \"$1\" = \"-c\" ] && [ \"$2\" = \"safe.bareRepository=explicit\" ]; then shift 2; fi\n\
         printf '%s\\n' \"$*\" >>\"$0.log\"\n\
         case \"$1\" in\n\
         config)\n\
           GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=\"$0.global\" exec git \"$@\"\n\
           ;;\n\
         version) printf 'feature: fsmonitor--daemon\\n' ;;\n\
         *) printf 'worktree output\\n' ;;\n\
         esac\n",
    )
    .expect("write layered-config Git");
    let mut permissions = std::fs::metadata(&git)
        .expect("read layered-config Git metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&git, permissions).expect("mark layered-config Git executable");

    let global_status = std::process::Command::new("git")
        .args([
            "config",
            "--file",
            global_config.to_str().expect("global config path"),
            "core.fsmonitor",
            "/tmp/fsmonitor-helper",
        ])
        .status()
        .expect("write global fsmonitor helper");
    assert_eq!(
        global_status.code(),
        Some(0),
        "write global fsmonitor helper"
    );
    let local_status = std::process::Command::new("git")
        .args(["config", "core.fsmonitor", "true"])
        .current_dir(&repo)
        .status()
        .expect("write local built-in fsmonitor config");
    assert_eq!(
        local_status.code(),
        Some(0),
        "write local built-in fsmonitor config"
    );

    let fsmonitor = detect_local_fsmonitor_override(&git, repo.as_path()).await;
    let output = run_git_command_with_timeout_from(
        &git,
        &["status", "--porcelain"],
        repo.as_path(),
        fsmonitor,
    )
    .await
    .expect("run Git with layered config");
    assert_eq!(
        (output.status.code(), output.stdout),
        (Some(0), b"worktree output\n".to_vec())
    );

    let actual = std::fs::read_to_string(log).expect("read layered-config Git log");
    let disabled_hooks = format!("core.hooksPath={DISABLED_HOOKS_PATH}");
    assert_eq!(
        actual.lines().map(str::to_string).collect::<Vec<_>>(),
        vec![
            "config --null --get core.fsmonitor".to_string(),
            "version --build-options".to_string(),
            format!("-c {disabled_hooks} -c core.fsmonitor=true status --porcelain"),
        ]
    );
}
