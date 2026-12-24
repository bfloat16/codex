use super::*;
use crate::workspace_command::WorkspaceCommand;
use pretty_assertions::assert_eq;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;

#[tokio::test]
async fn branch_diff_stats_prefers_remote_default_ref_over_stale_local_branch() {
    let runner = FakeRunner::new(vec![
        response(
            &["git", "rev-parse", "--git-dir"],
            /*exit_code*/ 0,
            ".git\n",
        ),
        response(&["git", "remote"], /*exit_code*/ 0, "origin\n"),
        response(
            &["git", "symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
            /*exit_code*/ 0,
            "refs/remotes/origin/main\n",
        ),
        response(
            &[
                "git",
                "rev-parse",
                "--verify",
                "--quiet",
                "refs/remotes/origin/main",
            ],
            /*exit_code*/ 0,
            "remote-main-sha\n",
        ),
        response(
            &["git", "merge-base", "HEAD", "refs/remotes/origin/main"],
            /*exit_code*/ 0,
            "base-sha\n",
        ),
        response(
            &["git", "diff", "--numstat", "base-sha..HEAD"],
            /*exit_code*/ 0,
            "1\t0\tfile\n",
        ),
    ]);

    let stats = branch_diff_stats_to_default_branch(&runner, Path::new("/repo"))
        .await
        .expect("branch diff stats");

    assert_eq!(
        stats,
        GitBranchDiffStats {
            additions: 1,
            deletions: 0,
        }
    );
    assert!(runner.saw(&["git", "merge-base", "HEAD", "refs/remotes/origin/main"]));
}

#[tokio::test]
async fn open_pull_request_uses_current_branch_view_first() {
    let runner = FakeRunner::new(vec![response(
        &["gh", "pr", "view", "--json", "number,url,state"],
        /*exit_code*/ 0,
        r#"{"number":20252,"url":"https://github.com/openai/codex/pull/20252","state":"OPEN"}"#,
    )]);

    let pull_request = open_pull_request(&runner, Path::new("/repo"))
        .await
        .expect("pull request");

    assert_eq!(
        pull_request,
        StatusLinePullRequest {
            number: 20_252,
            url: "https://github.com/openai/codex/pull/20252".to_string(),
        }
    );
    assert!(!runner.saw(&["git", "rev-parse", "HEAD"]));
}

#[tokio::test]
async fn open_pull_request_falls_back_to_parent_repo_commit_lookup() {
    let runner = FakeRunner::new(vec![
        response(
            &["gh", "pr", "view", "--json", "number,url,state"],
            /*exit_code*/ 1,
            "",
        ),
        response(
            &["git", "rev-parse", "HEAD"],
            /*exit_code*/ 0,
            "head-sha\n",
        ),
        response(
            &["gh", "repo", "view", "--json", "nameWithOwner,parent"],
            /*exit_code*/ 0,
            r#"{"nameWithOwner":"fcoury/codex","parent":{"nameWithOwner":"openai/codex"}}"#,
        ),
        response(
            &[
                "gh",
                "api",
                "-H",
                "Accept: application/vnd.github+json",
                "repos/openai/codex/commits/head-sha/pulls",
            ],
            /*exit_code*/ 0,
            r#"[{"number":20252,"html_url":"https://github.com/openai/codex/pull/20252","state":"open"}]"#,
        ),
    ]);

    let pull_request = open_pull_request(&runner, Path::new("/repo"))
        .await
        .expect("pull request");

    assert_eq!(
        pull_request,
        StatusLinePullRequest {
            number: 20_252,
            url: "https://github.com/openai/codex/pull/20252".to_string(),
        }
    );
    assert!(runner.saw(&[
        "gh",
        "api",
        "-H",
        "Accept: application/vnd.github+json",
        "repos/openai/codex/commits/head-sha/pulls",
    ]));
}

#[test]
fn status_line_pr_view_parser_requires_open_pr() {
    assert_eq!(
        pull_request_from_view_output(
            r#"{"number":20252,"url":"https://github.com/openai/codex/pull/20252","state":"OPEN"}"#
        ),
        Some(StatusLinePullRequest {
            number: 20_252,
            url: "https://github.com/openai/codex/pull/20252".to_string(),
        })
    );

    assert_eq!(
        pull_request_from_view_output(
            r#"{"number":20252,"url":"https://github.com/openai/codex/pull/20252","state":"MERGED"}"#
        ),
        None
    );
}

#[test]
fn status_line_pr_fallback_searches_parent_repo_first() {
    assert_eq!(
        repo_search_order_from_output(
            r#"{"nameWithOwner":"fcoury/codex","parent":{"nameWithOwner":"openai/codex"}}"#
        ),
        Some(vec!["openai/codex".to_string(), "fcoury/codex".to_string()])
    );
}

fn response(argv: &[&str], exit_code: i32, stdout: &str) -> FakeResponse {
    let mut argv: Vec<String> = argv.iter().map(|arg| (*arg).to_string()).collect();
    if argv.first().map(String::as_str) == Some("git") {
        argv.splice(
            1..1,
            [
                "-c".to_string(),
                codex_git_utils::SAFE_BARE_REPOSITORY_CONFIG.to_string(),
            ],
        );
    }
    FakeResponse {
        argv,
        output: WorkspaceCommandOutput {
            exit_code,
            stdout: stdout.to_string(),
            stderr: String::new(),
        },
    }
}

struct FakeResponse {
    argv: Vec<String>,
    output: WorkspaceCommandOutput,
}

struct FakeRunner {
    responses: Mutex<VecDeque<FakeResponse>>,
    seen: Mutex<Vec<Vec<String>>>,
}

impl FakeRunner {
    fn new(responses: Vec<FakeResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn saw(&self, argv: &[&str]) -> bool {
        let mut argv: Vec<String> = argv.iter().map(|arg| (*arg).to_string()).collect();
        if argv.first().map(String::as_str) == Some("git") {
            argv.splice(
                1..1,
                [
                    "-c".to_string(),
                    codex_git_utils::SAFE_BARE_REPOSITORY_CONFIG.to_string(),
                ],
            );
        }
        self.seen
            .lock()
            .expect("seen lock")
            .iter()
            .any(|seen| seen == &argv)
    }
}

impl WorkspaceCommandExecutor for FakeRunner {
    fn run(
        &self,
        command: WorkspaceCommand,
    ) -> Pin<
        Box<dyn Future<Output = Result<WorkspaceCommandOutput, WorkspaceCommandError>> + Send + '_>,
    > {
        self.seen
            .lock()
            .expect("seen lock")
            .push(command.argv.clone());
        Box::pin(async move {
            let mut responses = self.responses.lock().expect("responses lock");
            let index = responses
                .iter()
                .position(|response| response.argv == command.argv)
                .unwrap_or_else(|| panic!("missing fake response for {:?}", command.argv));
            let response = responses.remove(index).expect("fake response");
            Ok(response.output)
        })
    }
}
