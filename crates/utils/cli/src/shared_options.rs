//! Shared command-line flags used by both interactive and non-interactive Codex entry points.

use crate::CliConfigOverrides;
use crate::SandboxModeCliArg;
use clap::Args;
use codex_protocol::config_types::ProfileV2Name;
use std::path::PathBuf;

#[derive(Args, Clone, Debug, Default)]
pub struct SharedCliOptions {
    /// Optional image(s) to attach to the initial prompt.
    #[arg(
        long = "image",
        short = 'i',
        value_name = "FILE",
        value_delimiter = ',',
        num_args = 1..
    )]
    pub images: Vec<PathBuf>,

    /// Optional audio file(s) to attach to the initial prompt.
    #[arg(
        long = "audio",
        value_name = "FILE",
        value_delimiter = ',',
        num_args = 1..
    )]
    pub audio: Vec<PathBuf>,

    /// Deprecated compatibility option. Parsed but ignored; model selection uses config.toml.
    #[arg(long, short = 'm')]
    pub model: Option<String>,

    /// Layer $CODEX_HOME/<name>.config.toml on top of the base user config.
    #[arg(long = "profile", short = 'p')]
    pub config_profile_v2: Option<ProfileV2Name>,

    /// Select the sandbox policy to use when executing model-generated shell
    /// commands.
    #[arg(long = "sandbox", short = 's')]
    pub sandbox_mode: Option<SandboxModeCliArg>,

    /// Route approval requests through automatic review using the workspace-write sandbox.
    #[arg(
        long = "approve-for-me",
        alias = "not-so-yolo",
        default_value_t = false,
        conflicts_with_all = ["sandbox_mode", "dangerously_bypass_approvals_and_sandbox"]
    )]
    pub auto_review: bool,

    /// Skip all confirmation prompts and execute commands without sandboxing.
    /// EXTREMELY DANGEROUS. Intended solely for running in environments that are externally sandboxed.
    #[arg(
        long = "dangerously-bypass-approvals-and-sandbox",
        alias = "yolo",
        default_value_t = false
    )]
    pub dangerously_bypass_approvals_and_sandbox: bool,

    /// Allow bypassing mandatory file-deletion approval prompts when the active approval policy permits it.
    /// DANGEROUS. Read-only mode still blocks file deletions.
    #[arg(long = "dangerously-bypass-deletion-approval", default_value_t = false)]
    pub bypass_deletion_approval: bool,

    /// Run enabled hooks without requiring persisted hook trust for this invocation.
    /// DANGEROUS. Intended only for automation that already vets hook sources.
    #[arg(long = "dangerously-bypass-hook-trust", default_value_t = false)]
    pub bypass_hook_trust: bool,

    /// Disable all hooks for this invocation.
    #[arg(long = "disable-hooks", default_value_t = false)]
    pub disable_hooks: bool,

    /// Tell the agent to use the specified directory as its working root.
    #[clap(long = "cd", short = 'C', value_name = "DIR")]
    pub cwd: Option<PathBuf>,

    /// Select one or more execution environment ids from `environments.toml`
    /// (comma-separated or repeated; the first entry is the primary environment,
    /// for example `--env a100-s04` or `--env a100-s04,local`).
    #[arg(long = "env", value_name = "ENV", value_delimiter = ',')]
    pub environments: Vec<String>,

    /// Run the session in a new managed Git worktree.
    #[arg(long = "worktree", default_value_t = false)]
    pub worktree: bool,

    /// Additional directories that should be writable alongside the primary workspace.
    #[arg(long = "add-dir", value_name = "DIR", value_hint = clap::ValueHint::DirPath)]
    pub add_dir: Vec<PathBuf>,
}

impl SharedCliOptions {
    pub fn take_auto_review_config_overrides(&mut self, overrides: &mut CliConfigOverrides) {
        if self.auto_review {
            overrides
                .raw_overrides
                .push(r#"approvals_reviewer="auto_review""#.to_string());
            overrides
                .raw_overrides
                .push(r#"approval_policy="on-request""#.to_string());
            overrides
                .raw_overrides
                .push(r#"sandbox_mode="workspace-write""#.to_string());
            self.auto_review = false;
        }
    }

    pub fn inherit_exec_root_options(&mut self, root: &Self) {
        let self_selected_sandbox_mode = self.sandbox_mode.is_some()
            || self.auto_review
            || self.dangerously_bypass_approvals_and_sandbox;
        let Self {
            images,
            audio,
            model,
            config_profile_v2,
            sandbox_mode,
            auto_review,
            dangerously_bypass_approvals_and_sandbox,
            bypass_deletion_approval,
            bypass_hook_trust,
            disable_hooks,
            cwd,
            environments,
            worktree,
            add_dir,
        } = self;
        let Self {
            images: root_images,
            audio: root_audio,
            model: root_model,
            config_profile_v2: root_config_profile_v2,
            sandbox_mode: root_sandbox_mode,
            auto_review: root_auto_review,
            dangerously_bypass_approvals_and_sandbox: root_dangerously_bypass_approvals_and_sandbox,
            bypass_deletion_approval: root_bypass_deletion_approval,
            bypass_hook_trust: root_bypass_hook_trust,
            disable_hooks: root_disable_hooks,
            cwd: root_cwd,
            environments: root_environments,
            worktree: root_worktree,
            add_dir: root_add_dir,
        } = root;

        if model.is_none() {
            model.clone_from(root_model);
        }
        if config_profile_v2.is_none() {
            config_profile_v2.clone_from(root_config_profile_v2);
        }
        if !self_selected_sandbox_mode {
            *sandbox_mode = *root_sandbox_mode;
            *auto_review = *root_auto_review;
            *dangerously_bypass_approvals_and_sandbox =
                *root_dangerously_bypass_approvals_and_sandbox;
        }
        if !*bypass_deletion_approval {
            *bypass_deletion_approval = *root_bypass_deletion_approval;
        }
        if !*bypass_hook_trust {
            *bypass_hook_trust = *root_bypass_hook_trust;
        }
        if !*disable_hooks {
            *disable_hooks = *root_disable_hooks;
        }
        if cwd.is_none() {
            cwd.clone_from(root_cwd);
        }
        if environments.is_empty() {
            environments.clone_from(root_environments);
        }
        *worktree |= *root_worktree;
        if !root_images.is_empty() {
            let mut merged_images = root_images.clone();
            merged_images.append(images);
            *images = merged_images;
        }
        if !root_audio.is_empty() {
            let mut merged_audio = root_audio.clone();
            merged_audio.append(audio);
            *audio = merged_audio;
        }
        if !root_add_dir.is_empty() {
            let mut merged_add_dir = root_add_dir.clone();
            merged_add_dir.append(add_dir);
            *add_dir = merged_add_dir;
        }
    }

    pub fn apply_subcommand_overrides(&mut self, subcommand: Self) {
        let subcommand_selected_sandbox_mode = subcommand.sandbox_mode.is_some()
            || subcommand.auto_review
            || subcommand.dangerously_bypass_approvals_and_sandbox;
        let Self {
            images,
            audio,
            model,
            config_profile_v2,
            sandbox_mode,
            auto_review,
            dangerously_bypass_approvals_and_sandbox,
            bypass_deletion_approval,
            bypass_hook_trust,
            disable_hooks,
            cwd,
            environments,
            worktree,
            add_dir,
        } = subcommand;

        if let Some(model) = model {
            self.model = Some(model);
        }
        if let Some(config_profile_v2) = config_profile_v2 {
            self.config_profile_v2 = Some(config_profile_v2);
        }
        if subcommand_selected_sandbox_mode {
            self.sandbox_mode = sandbox_mode;
            self.auto_review = auto_review;
            self.dangerously_bypass_approvals_and_sandbox =
                dangerously_bypass_approvals_and_sandbox;
        }
        if bypass_deletion_approval {
            self.bypass_deletion_approval = true;
        }
        if bypass_hook_trust {
            self.bypass_hook_trust = true;
        }
        if disable_hooks {
            self.disable_hooks = true;
        }
        if let Some(cwd) = cwd {
            self.cwd = Some(cwd);
        }
        if !environments.is_empty() {
            self.environments = environments;
        }
        self.worktree |= worktree;
        if !images.is_empty() {
            self.images = images;
        }
        if !audio.is_empty() {
            self.audio = audio;
        }
        if !add_dir.is_empty() {
            self.add_dir.extend(add_dir);
        }
    }
}

#[cfg(test)]
#[path = "../test/shared_options_tests.rs"]
mod tests;
