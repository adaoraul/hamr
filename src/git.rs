use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

/// Thin wrapper over the `git` binary, always operating on one repository.
pub struct Git {
    repo: PathBuf,
}

impl Git {
    pub fn new(repo: &Path) -> Self {
        Git {
            repo: repo.to_path_buf(),
        }
    }

    pub fn is_repo(&self) -> bool {
        self.repo.join(".git").exists()
    }

    /// Run git with captured output; a non-zero exit becomes an error carrying stderr.
    fn run<S: AsRef<OsStr>>(&self, args: &[S]) -> Result<String> {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(&self.repo);
        for a in args {
            cmd.arg(a);
        }
        let out = cmd
            .output()
            .context("failed to run git — is it installed?")?;
        if !out.status.success() {
            let shown: Vec<String> = args
                .iter()
                .map(|a| a.as_ref().to_string_lossy().into_owned())
                .collect();
            bail!(
                "`git {}` failed:\n{}",
                shown.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Run git with inherited stdio, for commands that show progress or may
    /// prompt for credentials (fetch/pull/push/clone).
    fn run_interactive(&self, args: &[&str]) -> Result<()> {
        let status = Command::new("git")
            .arg("-C")
            .arg(&self.repo)
            .args(args)
            .status()
            .context("failed to run git — is it installed?")?;
        if !status.success() {
            bail!("`git {}` failed", args.join(" "));
        }
        Ok(())
    }

    pub fn init(&self) -> Result<()> {
        self.run(&["init"]).map(drop)
    }

    pub fn clone(url: &str, dest: &Path) -> Result<()> {
        let status = Command::new("git")
            .arg("clone")
            .arg(url)
            .arg(dest)
            .status()
            .context("failed to run git — is it installed?")?;
        if !status.success() {
            bail!("`git clone {url}` failed");
        }
        Ok(())
    }

    /// Stage everything under `path` (additions, modifications, and deletions).
    pub fn add_path(&self, path: &Path) -> Result<()> {
        self.run(&[
            OsStr::new("add"),
            OsStr::new("-A"),
            OsStr::new("--"),
            path.as_os_str(),
        ])
        .map(drop)
    }

    pub fn add_all(&self) -> Result<()> {
        self.run(&["add", "-A"]).map(drop)
    }

    /// Whether any index entry lives under `path`.
    pub fn is_tracked(&self, path: &Path) -> bool {
        self.run(&[OsStr::new("ls-files"), OsStr::new("--"), path.as_os_str()])
            .map(|out| !out.trim().is_empty())
            .unwrap_or(false)
    }

    pub fn commit(&self, msg: &str) -> Result<()> {
        self.run(&["commit", "-m", msg]).map(drop)
    }

    pub fn status_short(&self) -> Result<String> {
        self.run(&["status", "--short"])
    }

    /// One line per dirty (staged, modified, or untracked) path.
    pub fn dirty_paths(&self) -> Result<Vec<String>> {
        Ok(self
            .run(&["status", "--porcelain"])?
            .lines()
            .map(str::to_string)
            .collect())
    }

    pub fn branch(&self) -> Result<String> {
        if let Ok(b) = self.run(&["symbolic-ref", "--short", "HEAD"]) {
            return Ok(b.trim().to_string());
        }
        Ok(self
            .run(&["rev-parse", "--short", "HEAD"])
            .map(|s| format!("detached@{}", s.trim()))
            .unwrap_or_else(|_| "?".to_string()))
    }

    pub fn has_remote(&self) -> Result<bool> {
        Ok(!self.run(&["remote"])?.trim().is_empty())
    }

    pub fn has_upstream(&self) -> bool {
        self.run(&["rev-parse", "--abbrev-ref", "@{u}"]).is_ok()
    }

    /// (ahead, behind) relative to the upstream branch; None if no upstream.
    pub fn ahead_behind(&self) -> Option<(u32, u32)> {
        let out = self
            .run(&["rev-list", "--left-right", "--count", "@{u}...HEAD"])
            .ok()?;
        let mut counts = out.split_whitespace();
        let behind = counts.next()?.parse().ok()?;
        let ahead = counts.next()?.parse().ok()?;
        Some((ahead, behind))
    }

    pub fn fetch(&self) -> Result<()> {
        self.run_interactive(&["fetch"])
    }

    pub fn pull_rebase(&self) -> Result<()> {
        self.run_interactive(&["pull", "--rebase"])
    }

    pub fn push(&self) -> Result<()> {
        self.run_interactive(&["push"])
    }
}
