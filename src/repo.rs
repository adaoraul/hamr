//! Dotfiles repository lifecycle: init (fresh or from a remote) and sync.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::ctx::Ctx;
use crate::git::Git;
use crate::linker;
use crate::packages;
use crate::timestamp;
use crate::ui;

fn is_hamr_repo(repo: &Path) -> bool {
    repo.join(".git").exists() && repo.join("home").is_dir()
}

pub fn cmd_init(ctx: &Ctx, remote: Option<&str>) -> Result<u8> {
    if is_hamr_repo(&ctx.repo) {
        println!(
            "{} is already a hamr repo — nothing to do",
            ctx.repo.display()
        );
        return Ok(0);
    }
    if ctx.repo.exists() && ctx.repo.read_dir()?.next().is_some() {
        bail!(
            "{} exists and is not a hamr repo; refusing to touch it",
            ctx.repo.display()
        );
    }
    match remote {
        Some(url) => init_from_remote(ctx, url),
        None => init_fresh(ctx),
    }
}

fn init_fresh(ctx: &Ctx) -> Result<u8> {
    if ctx.dry_run {
        println!("would create a new dotfiles repo at {}", ctx.repo.display());
        return Ok(0);
    }
    fs::create_dir_all(ctx.repo_home())
        .with_context(|| format!("creating {}", ctx.repo_home().display()))?;
    fs::create_dir_all(ctx.repo.join("packages"))?;
    fs::write(
        ctx.repo.join(".gitignore"),
        "/backups/\n/.rendered/\n/hamr.vars\n",
    )?;
    fs::write(
        ctx.package_file(),
        "# one package per line; '#' starts a comment\n",
    )?;
    fs::write(
        ctx.repo.join("README.md"),
        "# dotfiles\n\nManaged with hamr. `home/` mirrors $HOME; `packages/` lists packages to install.\n",
    )?;
    // git doesn't track empty directories; keep home/ present on fresh clones.
    fs::write(ctx.repo_home().join(".gitkeep"), "")?;
    let git = Git::new(&ctx.repo);
    git.init()?;
    git.add_all()?;
    git.commit("hamr init")?;
    println!("initialized dotfiles repo at {}", ctx.repo.display());
    println!("next: `hamr add <file>` to start managing files");
    Ok(0)
}

fn init_from_remote(ctx: &Ctx, url: &str) -> Result<u8> {
    if ctx.dry_run {
        println!("would clone {url} to {}", ctx.repo.display());
        return Ok(0);
    }
    Git::clone(url, &ctx.repo)?;
    if !ctx.repo_home().is_dir() {
        bail!(
            "cloned repo has no home/ directory — {} doesn't look like a hamr repo",
            url
        );
    }
    println!("cloned {url} to {}", ctx.repo.display());
    // Link everything in safe mode; conflicts are reported, never overwritten.
    linker::cmd_link(ctx, &[], false)
}

fn hostname() -> String {
    fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| "unknown-host".into())
}

pub fn cmd_sync(ctx: &Ctx, no_commit: bool, no_push: bool, with_packages: bool) -> Result<u8> {
    let git = Git::new(&ctx.repo);
    if !git.is_repo() {
        bail!(
            "{} is not a git repository — run `hamr init` first",
            ctx.repo.display()
        );
    }

    // 1. Commit local changes.
    let dirty = git.dirty_paths()?;
    if !no_commit && !dirty.is_empty() {
        println!("local changes:");
        print!("{}", git.status_short()?);
        if ctx.dry_run {
            println!("would commit {} change(s)", dirty.len());
        } else if ui::confirm(ctx, "commit these changes?")? {
            git.add_all()?;
            git.commit(&format!(
                "sync from {} {}",
                hostname(),
                timestamp::utc_pretty()
            ))?;
            println!("committed");
        } else {
            println!("skipping commit");
        }
    }

    // 2. Pull (rebase) — only meaningful with a remote and an upstream branch.
    let has_remote = git.has_remote()?;
    if has_remote {
        if git.has_upstream() {
            if ctx.dry_run {
                println!("would pull --rebase");
            } else {
                git.pull_rebase().with_context(|| {
                    format!(
                        "pull failed — resolve manually in {} (undo with: git -C {} rebase --abort)",
                        ctx.repo.display(),
                        ctx.repo.display()
                    )
                })?;
            }
        } else {
            println!(
                "note: no upstream branch; skipping pull (set one with: git -C {} push -u origin <branch>)",
                ctx.repo.display()
            );
        }
    } else {
        println!("note: no git remote configured; skipping pull/push");
    }

    // 3. Push if we're ahead.
    if !no_push
        && has_remote
        && git.has_upstream()
        && let Some((ahead, _behind)) = git.ahead_behind()
        && ahead > 0
    {
        if ctx.dry_run {
            println!("would push {ahead} commit(s)");
        } else {
            git.push()?;
        }
    }

    // 4. Relink in safe mode; conflicts are reported, never auto-backed-up here.
    let code = linker::cmd_link(ctx, &[], false)?;

    // 5. Packages, only on request (needs sudo/network).
    if with_packages {
        let pkg_code = packages::cmd_install(ctx)?;
        return Ok(code.max(pkg_code));
    }
    Ok(code)
}
