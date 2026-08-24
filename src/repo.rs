//! Dotfiles repository lifecycle: init (fresh or from a remote) and sync.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::ctx::Ctx;
use crate::git::Git;
use crate::linker;
use crate::overlay;
use crate::packages;
use crate::timestamp;
use crate::ui;

/// Entries `.gitignore` must carry. `/hamr.profile` names the machine-local
/// tag pins, which must never reach another machine.
const IGNORE_ENTRIES: [&str; 4] = ["/backups/", "/.rendered/", "/hamr.vars", "/hamr.profile"];

/// A repo may consist only of overlays — mid-migration, or by design once
/// everything has been split per machine.
fn has_home_tree(repo: &Path) -> bool {
    if repo.join("home").is_dir() {
        return true;
    }
    fs::read_dir(repo).is_ok_and(|rd| {
        rd.flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("home.") && e.path().is_dir())
    })
}

fn is_hamr_repo(repo: &Path) -> bool {
    repo.join(".git").exists() && has_home_tree(repo)
}

/// Append any ignore entries the repo is missing.
///
/// `init` runs exactly once, so a repo created before an entry existed would
/// never gain it — and then `sync`'s `git add -A` would happily commit this
/// machine's `hamr.profile` and push its local tags to every other machine.
pub fn ensure_gitignore(ctx: &Ctx) -> Result<()> {
    let path = ctx.repo.join(".gitignore");
    let mut content = fs::read_to_string(&path).unwrap_or_default();
    let missing: Vec<&str> = IGNORE_ENTRIES
        .iter()
        .copied()
        .filter(|e| !content.lines().any(|l| l.trim() == *e))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    if ctx.dry_run {
        println!("would add to .gitignore: {}", missing.join(" "));
        return Ok(());
    }
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    for entry in &missing {
        content.push_str(entry);
        content.push('\n');
    }
    fs::write(&path, content).with_context(|| format!("writing {}", path.display()))?;
    println!("added {} to .gitignore", missing.join(", "));
    Ok(())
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
    fs::write(
        ctx.repo.join(".gitignore"),
        format!("{}\n", IGNORE_ENTRIES.join("\n")),
    )?;
    fs::write(
        ctx.package_file(),
        "# one package per line; '#' starts a comment\n",
    )?;
    fs::write(
        ctx.repo.join("README.md"),
        "# dotfiles\n\nManaged with hamr. `home/` mirrors $HOME; `packages.txt` lists packages to install.\n",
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
    if !has_home_tree(&ctx.repo) {
        bail!(
            "cloned repo has no home/ or home.<tag>/ directory — {} doesn't look like a hamr repo\n\
             (the clone is at {}; remove it before retrying)",
            url,
            ctx.repo.display()
        );
    }
    println!("cloned {url} to {}", ctx.repo.display());
    // The clone may predate an ignore entry; without this its first sync would
    // commit this machine's local profile.
    ensure_gitignore(ctx)?;
    // Link everything in safe mode; conflicts are reported, never overwritten.
    linker::cmd_link(ctx, &[], false, false)
}

/// For commit messages only. The real detection lives in `overlay`, which is
/// cross-platform; this just supplies a label when even that comes up empty.
fn hostname() -> String {
    overlay::hostname().unwrap_or_else(|| "unknown-host".into())
}

pub fn cmd_sync(ctx: &Ctx, no_commit: bool, no_push: bool, with_packages: bool) -> Result<u8> {
    let git = Git::new(&ctx.repo);
    if !git.is_repo() {
        bail!(
            "{} is not a git repository — run `hamr init` first",
            ctx.repo.display()
        );
    }

    // Before anything is staged: `git add -A` would otherwise sweep up this
    // machine's gitignored local state and push it to every other machine.
    ensure_gitignore(ctx)?;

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
    // Report-only: auto-deleting links in the middle of a sync is not the
    // moment for it, even when a pull just deactivated an overlay.
    let code = linker::cmd_link(ctx, &[], false, false)?;

    // 5. Packages, only on request (needs sudo/network).
    if with_packages {
        let pkg_code = packages::cmd_install(ctx)?;
        return Ok(code.max(pkg_code));
    }
    Ok(code)
}
