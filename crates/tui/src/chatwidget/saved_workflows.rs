//! Discover command names only. The workflow tool resolves and reads the script at invocation.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use super::ChatWidget;
use crate::slash_command::SlashCommand;

impl ChatWidget {
    pub(super) fn saved_workflows(&self) -> Vec<String> {
        let policy = &self.config.workflows;
        if !policy.enabled || self.active_side_conversation {
            return Vec::new();
        }

        let trusted_cwd = (self.local_worktree_operations
            && self.config.active_project.is_trusted())
        .then_some(self.config.cwd.as_path());
        discover(
            &self.config.codex_home,
            trusted_cwd,
            &policy.allow,
            &policy.deny,
        )
    }

    pub(super) fn refresh_saved_workflows(&mut self) {
        self.bottom_pane.set_saved_workflows(self.saved_workflows());
    }
}

pub(super) fn discover(
    home: &Path,
    trusted_cwd: Option<&Path>,
    allow: &[String],
    deny: &[String],
) -> Vec<String> {
    let mut names = BTreeSet::new();
    let mut directories = vec![home.join("workflows")];
    if let Some(cwd) = trusted_cwd {
        let project = cwd.join(".codex");
        if regular_metadata(project.as_path()).is_some_and(|m| m.is_dir()) {
            directories.push(project.join("workflows"));
        }
    }
    for dir in directories {
        if !regular_metadata(&dir).is_some_and(|m| m.is_dir()) {
            continue;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".js"))
            else {
                continue;
            };
            if !name.is_empty()
                && name.len() <= 128
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                && name.to_ascii_lowercase().parse::<SlashCommand>().is_err()
                && (allow.is_empty() || allow.iter().any(|allowed| allowed == name))
                && !deny.iter().any(|blocked| blocked == name)
                && regular_metadata(&path).is_some_and(|m| m.is_file())
            {
                names.insert(name.to_owned());
            }
        }
    }
    names.into_iter().collect()
}

fn regular_metadata(path: &Path) -> Option<fs::Metadata> {
    let metadata = fs::symlink_metadata(path).ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }
    (!metadata.is_symlink()).then_some(metadata)
}
