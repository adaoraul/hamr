use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::cli::Cli;

/// Everything path- and mode-dependent flows through this. Built once from the
/// environment in `main`; tests construct it directly against temp directories.
pub struct Ctx {
    pub home: PathBuf,
    pub repo: PathBuf,
    pub dry_run: bool,
    pub assume_yes: bool,
}

impl Ctx {
    pub fn from_cli(cli: &Cli) -> Result<Self> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .context("HOME is not set")?;
        let home = std::path::absolute(&home)
            .with_context(|| format!("cannot resolve HOME ({})", home.display()))?;
        let repo = cli
            .repo
            .clone()
            .or_else(|| std::env::var_os("HAMR_REPO").map(PathBuf::from))
            .unwrap_or_else(|| home.join(".dotfiles"));
        // Symlink targets are written as absolute paths, so the repo path must be
        // absolute no matter how it was given.
        let repo = std::path::absolute(&repo)
            .with_context(|| format!("cannot resolve repo path {}", repo.display()))?;
        Ok(Ctx {
            home,
            repo,
            dry_run: cli.dry_run,
            assume_yes: cli.yes,
        })
    }

    /// The directory inside the repo that mirrors $HOME.
    pub fn repo_home(&self) -> PathBuf {
        self.repo.join("home")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.repo.join("backups")
    }

    /// Gitignored output tree for rendered templates; $HOME links point here.
    pub fn rendered_dir(&self) -> PathBuf {
        self.repo.join(".rendered")
    }

    /// Gitignored `key = "value"` file feeding `{{placeholders}}` in *.tmpl files.
    pub fn vars_file(&self) -> PathBuf {
        self.repo.join("hamr.vars")
    }

    pub fn package_file(&self) -> PathBuf {
        self.repo.join("packages").join("arch.txt")
    }
}
