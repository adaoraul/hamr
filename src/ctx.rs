use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::cli::Cli;
use crate::overlay::{self, HostFacts, Overlays, TagInputs};

/// Everything path- and mode-dependent flows through this. Built once from the
/// environment in `main`; tests construct it with [`Ctx::new`].
pub struct Ctx {
    pub home: PathBuf,
    pub repo: PathBuf,
    pub dry_run: bool,
    pub assume_yes: bool,
    /// The `home[.tag]/` chain for this machine, resolved once at startup.
    pub overlays: Overlays,
    /// What was detected about the machine. Feeds the `hamr_*` template vars,
    /// and describes the host even when the tag list was pinned by hand.
    pub facts: HostFacts,
}

impl Ctx {
    /// A context over explicit paths with only the base `home/` layer.
    /// Tests build on this (`Ctx { dry_run: true, ..Ctx::new(h, r) }`) rather
    /// than writing struct literals, so new fields don't ripple into every
    /// fixture.
    pub fn new(home: PathBuf, repo: PathBuf) -> Self {
        let overlays = Overlays::base_only(&repo);
        Ctx {
            home,
            repo,
            dry_run: false,
            assume_yes: true,
            overlays,
            facts: overlay::base_facts(),
        }
    }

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

        // `--profile`/$HAMR_PROFILE replace detection outright; `--tag` and
        // hamr.profile only add to it. Same manual-env shape as HAMR_REPO above.
        let replace = cli.profile.clone().or_else(|| {
            std::env::var("HAMR_PROFILE")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.split(',').map(|t| t.trim().to_string()).collect())
        });
        // Detection forks a subprocess for the hostname, so skip it entirely
        // when the tag list is being replaced — that also makes tests driven by
        // $HAMR_PROFILE independent of the host they run on.
        let facts = if replace.is_some() {
            overlay::base_facts()
        } else {
            overlay::detect_facts()
        };
        let profile_file = repo.join("hamr.profile");
        let file_tags = match fs::read_to_string(&profile_file) {
            Ok(s) => overlay::parse_tag_list(&s, &profile_file)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", profile_file.display())),
        };
        let tags = overlay::resolve_tags(&TagInputs {
            facts: facts.clone(),
            replace,
            file_tags,
            cli_tags: cli.tags.clone(),
        })?;
        let overlays = Overlays::resolve(&repo, tags);

        Ok(Ctx {
            home,
            repo,
            dry_run: cli.dry_run,
            assume_yes: cli.yes,
            overlays,
            facts,
        })
    }

    /// The shared base directory inside the repo that mirrors $HOME.
    /// Overlay roots live beside it; see [`Ctx::overlay_dir`].
    pub fn repo_home(&self) -> PathBuf {
        self.repo.join("home")
    }

    /// Where files for `tag` live, whether or not the directory exists yet.
    pub fn overlay_dir(&self, tag: &str) -> PathBuf {
        self.repo.join(format!("home.{tag}"))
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

    /// Gitignored list of extra tags pinned on this machine.
    pub fn profile_file(&self) -> PathBuf {
        self.repo.join("hamr.profile")
    }

    /// Committed, non-secret var files: shared defaults, then one per active
    /// tag, least → most specific. They live in their own directory so that
    /// "this is committed" is obvious at a glance next to `hamr.vars`.
    pub fn committed_var_files(&self) -> Vec<PathBuf> {
        let dir = self.repo.join("vars");
        let mut files = vec![dir.join("defaults.vars")];
        files.extend(
            self.overlays
                .tags()
                .iter()
                .map(|t| dir.join(format!("{}.vars", t.name))),
        );
        files
    }

    /// Every var file, lowest precedence first. The gitignored `hamr.vars`
    /// comes last: it is the only layer unique to this checkout, and it is
    /// where answers to `hamr link`'s prompts are written, so a committed file
    /// outranking it would silently discard what the user just typed.
    pub fn var_files(&self) -> Vec<PathBuf> {
        let mut files = self.committed_var_files();
        files.push(self.vars_file());
        files
    }

    /// The shared package list.
    pub fn package_file(&self) -> PathBuf {
        self.repo.join("packages.txt")
    }

    /// Shared list plus one per active tag, least → most specific. Unioned
    /// rather than overridden — a package list is additive and there is no way
    /// to express "unset".
    pub fn package_files(&self) -> Vec<PathBuf> {
        let mut files = vec![self.package_file()];
        files.extend(
            self.overlays
                .tags()
                .iter()
                .map(|t| self.repo.join(format!("packages.{}.txt", t.name))),
        );
        files
    }
}
