use std::fs;
use std::io::ErrorKind;
use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;
use tempfile::NamedTempFile;

use crate::MAX_SCRIPT_BYTES;
use crate::Workflow;

#[derive(Clone)]
pub struct Scripts {
    saved: PathBuf,
    runs: PathBuf,
    project: Option<PathBuf>,
    allow: Vec<String>,
    deny: Vec<String>,
    named_only: bool,
    nested_disabled: bool,
}

impl Scripts {
    pub fn new(home: &Path, thread: &str) -> Self {
        Self {
            saved: home.join("workflows"),
            project: None,
            allow: Vec::new(),
            deny: Vec::new(),
            named_only: false,
            nested_disabled: false,
            runs: home
                .join("tmp")
                .join("tasks")
                .join(thread)
                .join("workflows"),
        }
    }

    /// Only opt in once the caller has established trust in this workspace.
    pub fn with_project(mut self, root: &Path) -> Self {
        self.project = Some(root.join(".codex").join("workflows"));
        self
    }

    /// Apply the host's workflow policy to nested calls. Top-level approval stays with the host.
    pub fn with_policy(mut self, allow: Vec<String>, deny: Vec<String>, named_only: bool) -> Self {
        self.allow = allow;
        self.deny = deny;
        self.named_only = named_only;
        self
    }

    /// Use when every script needs its own approval, which nested calls cannot request.
    pub fn disable_nested(mut self) -> Self {
        self.nested_disabled = true;
        self
    }

    pub(super) fn load_nested(&self, name: Option<&str>, path: Option<&Path>) -> Result<String> {
        ensure!(!self.nested_disabled, "Nested workflows are disabled");
        ensure!(
            !self.named_only || name.is_some(),
            "Only named workflows are allowed"
        );
        ensure!(
            self.allow.is_empty()
                || name.is_some_and(|name| self.allow.iter().any(|entry| entry == name)),
            "Nested workflow is not on the allowlist"
        );
        let denied = |name: &str| {
            self.deny
                .iter()
                .any(|entry| entry.eq_ignore_ascii_case(name))
        };
        let lookup = name.or_else(|| path?.file_stem()?.to_str());
        ensure!(!lookup.is_some_and(denied), "Nested workflow denied");
        let child = Workflow::parse(&self.load(name, path)?)?;
        ensure!(!denied(&child.meta.name), "Nested workflow denied");
        Ok(child.source)
    }

    pub fn run_dir(&self) -> &Path {
        &self.runs
    }

    pub fn persist(&self, id: &str, script: &str) -> Result<PathBuf> {
        self.write(&self.runs, id, script, /*overwrite*/ false)
    }

    pub fn save(
        &self,
        name: &str,
        script: &str,
        project: bool,
        overwrite: bool,
    ) -> Result<PathBuf> {
        let dir = if project {
            self.project.as_ref().context("No trusted project")?
        } else {
            &self.saved
        };
        self.write(dir, name, script, overwrite)
    }

    fn write(&self, dir: &Path, name: &str, script: &str, overwrite: bool) -> Result<PathBuf> {
        ensure!(valid_name(name), "Invalid workflow name");
        ensure!(script.len() <= MAX_SCRIPT_BYTES, "Workflow exceeds 128 KiB");
        self.check_dir(dir, /*create*/ true)?;
        let path = dir.join(format!("{name}.js"));
        if let Some(meta) = metadata(&path)? {
            ensure!(meta.is_file(), "Expected a regular workflow file");
            ensure!(overwrite, "Workflow already exists");
        }
        let mut file = NamedTempFile::new_in(dir)?;
        file.write_all(script.as_bytes())?;
        if overwrite {
            file.persist(&path)?;
        } else {
            file.persist_noclobber(&path)?;
        }
        Ok(path)
    }

    fn check_dir(&self, dir: &Path, create: bool) -> Result<()> {
        let root = if self.project.as_deref() == Some(dir) {
            dir.ancestors().nth(2)
        } else {
            self.saved.parent()
        }
        .context("Invalid workflow directory")?;
        let mut current = root.to_owned();
        for part in dir.strip_prefix(root)?.components() {
            ensure!(
                matches!(part, std::path::Component::Normal(_)),
                "Invalid workflow directory"
            );
            current.push(part);
            if create && metadata(&current)?.is_none() {
                match fs::create_dir(&current) {
                    Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e.into()),
                    _ => {}
                }
            }
            if let Some(meta) = metadata(&current)? {
                ensure!(meta.is_dir(), "Expected a workflow directory");
            }
        }
        Ok(())
    }

    pub fn load(&self, name: Option<&str>, path: Option<&Path>) -> Result<String> {
        let path = match (name, path) {
            (Some(name), None) if valid_name(name) => {
                let file = format!("{name}.js");
                if let Some(dir) = &self.project {
                    self.check_dir(dir, /*create*/ false)?;
                    let path = dir.join(&file);
                    if metadata(&path)?.is_some() {
                        return read(&path);
                    }
                }
                self.saved.join(file)
            }
            (None, Some(path))
                if path.parent().is_some_and(|dir| {
                    dir == self.saved || dir == self.runs || Some(dir) == self.project.as_deref()
                }) =>
            {
                path.to_owned()
            }
            _ => anyhow::bail!(
                "Use a saved workflow name or a workflow path in this thread or a trusted workflow directory"
            ),
        };
        self.check_dir(
            path.parent().context("Missing workflow directory")?,
            /*create*/ false,
        )?;
        read(&path)
    }
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(!meta.is_symlink(), "Workflow symlinks are not allowed");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Workflow reparse points are not allowed"
        );
    }
    Ok(Some(meta))
}

fn read(path: &Path) -> Result<String> {
    ensure!(
        path.extension().is_some_and(|ext| ext == "js")
            && path
                .file_name()
                .is_some_and(|name| !name.to_string_lossy().contains(':'))
            && metadata(path)?.is_some_and(|meta| meta.is_file()),
        "Expected a regular .js file"
    );
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    ensure!(
        file.metadata()?.is_file(),
        "Expected a regular workflow file"
    );
    let mut script = String::new();
    file.take(MAX_SCRIPT_BYTES as u64 + 1)
        .read_to_string(&mut script)?;
    ensure!(script.len() <= MAX_SCRIPT_BYTES, "Workflow exceeds 128 KiB");
    Ok(script)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
