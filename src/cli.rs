use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "hamr",
    version,
    about = "A simple stow-style dotfiles manager",
    long_about = "Keeps your dotfiles in a git repository (default ~/.dotfiles) whose home/ \
                  directory mirrors $HOME, and symlinks them into place. Also installs \
                  packages from a plain text list in the repo."
)]
pub struct Cli {
    /// Path to the dotfiles repository [env: HAMR_REPO] [default: ~/.dotfiles]
    #[arg(long, global = true, value_name = "PATH")]
    pub repo: Option<PathBuf>,

    /// Show what would be done without changing anything
    #[arg(short = 'n', long, global = true)]
    pub dry_run: bool,

    /// Answer yes to all confirmation prompts
    #[arg(short = 'y', long, global = true)]
    pub yes: bool,

    /// Use exactly these tags instead of detecting them [env: HAMR_PROFILE]
    #[arg(long, global = true, value_name = "TAGS", value_delimiter = ',')]
    pub profile: Option<Vec<String>>,

    /// Add an extra tag on top of the detected ones (repeatable)
    #[arg(long = "tag", global = true, value_name = "TAG")]
    pub tags: Vec<String>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Create a new dotfiles repo, or clone an existing one
    Init {
        /// Clone from this git URL instead of creating a fresh repo
        #[arg(long, value_name = "URL")]
        remote: Option<String>,
    },

    /// Move files from $HOME into the repo and symlink them back
    Add {
        /// Files or directories under $HOME (relative paths resolve against the cwd)
        #[arg(required = true)]
        paths: Vec<PathBuf>,

        /// Place them in the home.<tag>/ overlay instead of the shared home/
        #[arg(long = "for", value_name = "TAG")]
        for_tag: Option<String>,
    },

    /// Move files out of the repo back into $HOME as regular files
    Restore {
        /// Managed paths (either the $HOME path or the path inside the repo)
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },

    /// Create symlinks in $HOME for all managed files
    #[command(alias = "apply")]
    Link {
        /// Restrict to these paths (default: everything in the repo)
        paths: Vec<PathBuf>,

        /// Back up conflicting files to <repo>/backups/ and link anyway
        #[arg(long)]
        force: bool,

        /// Also remove managed links that nothing in the active profile provides
        #[arg(long)]
        prune: bool,
    },

    /// Remove managed symlinks from $HOME (the repo is untouched)
    Unlink {
        /// Restrict to these paths (default: everything in the repo)
        paths: Vec<PathBuf>,
    },

    /// Show link states and git status
    Status {
        /// Run `git fetch` first so ahead/behind counts are current
        #[arg(long)]
        fetch: bool,
    },

    /// Commit local changes, pull --rebase, push, and relink
    Sync {
        /// Don't auto-commit local changes
        #[arg(long)]
        no_commit: bool,

        /// Don't push
        #[arg(long)]
        no_push: bool,

        /// Also install packages from the package list
        #[arg(long)]
        packages: bool,
    },

    /// Install packages from the repo's package list
    Install,

    /// Show this machine's tags, overlays, var files and package lists
    Profile {
        /// Pin an extra tag for this machine only (repeatable)
        #[arg(long = "add", value_name = "TAG")]
        add: Vec<String>,

        /// Unpin a tag (repeatable)
        #[arg(long = "rm", value_name = "TAG")]
        rm: Vec<String>,
    },
}
