//! The core engine: scan the repo's home/ tree, plan actions, apply them.
//! Also hosts the symlink-centric commands: link, unlink, add, restore.

use std::fs;
use std::io::{ErrorKind, IsTerminal};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use walkdir::WalkDir;

use crate::ctx::Ctx;
use crate::git::Git;
use crate::paths;
use crate::template;
use crate::timestamp;
use crate::ui;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkState {
    /// Symlink exists and points at exactly the repo file.
    Ok,
    /// Nothing at the $HOME path.
    Missing,
    /// Symlink points into the repo's home/ tree but at the wrong place
    /// (repo moved, file renamed). Provably ours, safe to fix.
    StaleManaged(PathBuf),
    /// Symlink points somewhere outside the repo.
    WrongSymlink(PathBuf),
    /// A regular file occupies the $HOME path.
    ConflictFile,
    /// A real directory occupies the $HOME path where a file link must go.
    ConflictDir,
}

/// Render bookkeeping for `*.tmpl` items.
#[derive(Debug, Clone)]
pub struct RenderPlan {
    /// Fully substituted content; `None` while vars are missing.
    pub content: Option<String>,
    pub missing_vars: Vec<String>,
    /// Rendered file absent or out of date vs template+vars.
    pub stale: bool,
}

#[derive(Debug, Clone)]
pub struct LinkItem {
    pub repo_path: PathBuf,
    pub home_path: PathBuf,
    /// What the $HOME symlink must point at: the repo file itself, or the
    /// rendered copy under .rendered/ for templates.
    pub link_target: PathBuf,
    pub state: LinkState,
    pub render: Option<RenderPlan>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Noop,
    CreateLink,
    RelinkStale,
    BackupThenLink,
    ReportConflict,
    /// Link is fine but the rendered file needs (re)writing.
    Rerender,
}

#[derive(Debug)]
pub struct Planned {
    pub item: LinkItem,
    pub action: Action,
}

pub fn state_desc(state: &LinkState) -> String {
    match state {
        LinkState::Ok => "ok".into(),
        LinkState::Missing => "missing".into(),
        LinkState::StaleManaged(t) => format!("stale link -> {}", t.display()),
        LinkState::WrongSymlink(t) => format!("foreign link -> {}", t.display()),
        LinkState::ConflictFile => "existing file".into(),
        LinkState::ConflictDir => "existing directory".into(),
    }
}

/// Walk the given repo-side roots (empty slice = the whole home/ tree) and
/// classify every file's $HOME target.
pub fn scan(ctx: &Ctx, repo_roots: &[PathBuf]) -> Result<Vec<LinkItem>> {
    let default_root = [ctx.repo_home()];
    let roots: &[PathBuf] = if repo_roots.is_empty() {
        &default_root
    } else {
        repo_roots
    };
    let vars = template::load_vars(ctx)?;
    let mut items = Vec::new();
    for root in roots {
        if fs::symlink_metadata(root).is_err() {
            bail!(
                "{} does not exist — is the repo initialized? (run `hamr init`)",
                root.display()
            );
        }
        for entry in WalkDir::new(root).follow_links(false).sort_by_file_name() {
            let entry = entry.with_context(|| format!("walking {}", root.display()))?;
            let ft = entry.file_type();
            // .gitkeep markers only exist to keep directories tracked by git.
            if (ft.is_file() || ft.is_symlink()) && entry.file_name() != ".gitkeep" {
                let repo_path = entry.into_path();
                let (home_path, link_target, render) = if template::is_template(&repo_path) {
                    let home_path = paths::repo_to_home(ctx, &template::strip_tmpl(&repo_path))?;
                    let rendered = template::rendered_path(ctx, &repo_path)?;
                    let src = fs::read_to_string(&repo_path)
                        .with_context(|| format!("reading template {}", repo_path.display()))?;
                    let (content, missing_vars) = template::render(&src, &vars);
                    let (content, stale) = if missing_vars.is_empty() {
                        let stale = fs::read_to_string(&rendered)
                            .map(|cur| cur != content)
                            .unwrap_or(true);
                        (Some(content), stale)
                    } else {
                        (None, false)
                    };
                    let plan = RenderPlan {
                        content,
                        missing_vars,
                        stale,
                    };
                    (home_path, rendered, Some(plan))
                } else {
                    let home_path = paths::repo_to_home(ctx, &repo_path)?;
                    (home_path, repo_path.clone(), None)
                };
                let state = classify(ctx, &link_target, &home_path)?;
                items.push(LinkItem {
                    repo_path,
                    home_path,
                    link_target,
                    state,
                    render,
                });
            }
        }
    }
    Ok(items)
}

fn classify(ctx: &Ctx, link_target: &Path, home_path: &Path) -> Result<LinkState> {
    let meta = match fs::symlink_metadata(home_path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(LinkState::Missing),
        Err(e) => {
            return Err(e).with_context(|| format!("inspecting {}", home_path.display()));
        }
    };
    if meta.file_type().is_symlink() {
        let target = fs::read_link(home_path)
            .with_context(|| format!("reading link {}", home_path.display()))?;
        if target == link_target {
            Ok(LinkState::Ok)
        } else if target.starts_with(ctx.repo_home()) || target.starts_with(ctx.rendered_dir()) {
            Ok(LinkState::StaleManaged(target))
        } else {
            Ok(LinkState::WrongSymlink(target))
        }
    } else if meta.is_dir() {
        Ok(LinkState::ConflictDir)
    } else {
        Ok(LinkState::ConflictFile)
    }
}

/// Pure decision table; conflicts only become backups when `force` is set.
pub fn plan(items: Vec<LinkItem>, force: bool) -> Vec<Planned> {
    items
        .into_iter()
        .map(|item| {
            let render_stale = item.render.as_ref().is_some_and(|r| r.stale);
            let action = match item.state {
                LinkState::Ok if render_stale => Action::Rerender,
                LinkState::Ok => Action::Noop,
                LinkState::Missing => Action::CreateLink,
                LinkState::StaleManaged(_) => Action::RelinkStale,
                LinkState::WrongSymlink(_) | LinkState::ConflictFile | LinkState::ConflictDir => {
                    if force {
                        Action::BackupThenLink
                    } else {
                        Action::ReportConflict
                    }
                }
            };
            Planned { item, action }
        })
        .collect()
}

#[derive(Debug, Default)]
pub struct ApplyReport {
    pub created: usize,
    pub relinked: usize,
    pub unchanged: usize,
    pub backed_up: usize,
    pub rendered: usize,
    pub backup_dir: Option<PathBuf>,
    pub conflicts: Vec<LinkItem>,
}

/// Write a template's rendered output when it is missing or stale.
fn write_render(ctx: &Ctx, item: &LinkItem) -> Result<bool> {
    let Some(render) = &item.render else {
        return Ok(false);
    };
    if !render.stale {
        return Ok(false);
    }
    let Some(content) = &render.content else {
        bail!(
            "template {} has unresolved vars: {}",
            item.repo_path.display(),
            render.missing_vars.join(", ")
        );
    };
    if !ctx.dry_run {
        if let Some(parent) = item.link_target.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        fs::write(&item.link_target, content)
            .with_context(|| format!("writing {}", item.link_target.display()))?;
    }
    Ok(true)
}

/// Execute a plan. In dry-run mode prints what would happen and touches nothing.
pub fn apply(ctx: &Ctx, planned: &[Planned]) -> Result<ApplyReport> {
    let mut report = ApplyReport::default();
    let would = if ctx.dry_run { "would " } else { "" };
    for p in planned {
        let item = &p.item;
        let shown = ui::tilde(ctx, &item.home_path);
        // Rendered content must exist before any link points at it.
        if !matches!(p.action, Action::Noop | Action::ReportConflict) {
            write_render(ctx, item)?;
        }
        match p.action {
            Action::Noop => report.unchanged += 1,
            Action::ReportConflict => report.conflicts.push(item.clone()),
            Action::Rerender => {
                println!("{would}rerender {shown}");
                report.rendered += 1;
            }
            Action::CreateLink => {
                if !ctx.dry_run {
                    make_link(&item.link_target, &item.home_path)?;
                }
                println!("{would}link {shown}");
                report.created += 1;
            }
            Action::RelinkStale => {
                if !ctx.dry_run {
                    fs::remove_file(&item.home_path)
                        .with_context(|| format!("removing stale link {shown}"))?;
                    make_link(&item.link_target, &item.home_path)?;
                }
                println!("{would}relink {shown}");
                report.relinked += 1;
            }
            Action::BackupThenLink => {
                if !ctx.dry_run {
                    let backup_root = match &report.backup_dir {
                        Some(dir) => dir.clone(),
                        None => {
                            let dir = ctx.backups_dir().join(timestamp::utc_compact());
                            report.backup_dir = Some(dir.clone());
                            dir
                        }
                    };
                    let rel = item
                        .home_path
                        .strip_prefix(&ctx.home)
                        .unwrap_or(&item.home_path);
                    move_path(&item.home_path, &backup_root.join(rel))?;
                    make_link(&item.link_target, &item.home_path)?;
                }
                println!("{would}back up and link {shown}");
                report.backed_up += 1;
            }
        }
    }
    Ok(report)
}

fn make_link(repo_path: &Path, home_path: &Path) -> Result<()> {
    if let Some(parent) = home_path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    symlink(repo_path, home_path)
        .with_context(|| format!("linking {} -> {}", home_path.display(), repo_path.display()))
}

/// Move a file or directory, creating the destination's parents and falling
/// back to copy+remove when crossing filesystems.
pub fn move_path(src: &Path, dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    match fs::rename(src, dest) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::CrossesDevices => {
            copy_recursive(src, dest)?;
            if fs::symlink_metadata(src)?.is_dir() {
                fs::remove_dir_all(src)?;
            } else {
                fs::remove_file(src)?;
            }
            Ok(())
        }
        Err(e) => Err(e).with_context(|| format!("moving {} to {}", src.display(), dest.display())),
    }
}

fn copy_recursive(src: &Path, dest: &Path) -> Result<()> {
    let ft = fs::symlink_metadata(src)?.file_type();
    if ft.is_symlink() {
        symlink(fs::read_link(src)?, dest)?;
    } else if ft.is_dir() {
        fs::create_dir_all(dest)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &dest.join(entry.file_name()))?;
        }
    } else {
        fs::copy(src, dest).with_context(|| format!("copying {}", src.display()))?;
    }
    Ok(())
}

/// Map user-supplied paths (home-side or repo-side) to repo-side roots that
/// must already exist in the repo.
fn resolve_repo_roots(ctx: &Ctx, user_paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    user_paths
        .iter()
        .map(|p| {
            let abs = paths::absolutize(p)?;
            let repo_path = if abs.starts_with(ctx.repo_home()) {
                abs
            } else {
                paths::home_to_repo(ctx, &abs)?
            };
            if fs::symlink_metadata(&repo_path).is_err() {
                // A home-side path may be served by a template: try `<path>.tmpl`.
                let mut tmpl = repo_path.clone().into_os_string();
                tmpl.push(".");
                tmpl.push(template::TMPL_EXT);
                let tmpl = PathBuf::from(tmpl);
                if fs::symlink_metadata(&tmpl).is_ok() {
                    return Ok(tmpl);
                }
                bail!(
                    "{} is not managed (nothing at {})",
                    p.display(),
                    repo_path.display()
                );
            }
            Ok(repo_path)
        })
        .collect()
}

fn print_report(ctx: &Ctx, report: &ApplyReport) {
    let would = if ctx.dry_run { " (dry run)" } else { "" };
    let rendered = if report.rendered > 0 {
        format!(", {} rerendered", report.rendered)
    } else {
        String::new()
    };
    println!(
        "{} linked, {} relinked, {} backed up, {} unchanged{}{}",
        report.created, report.relinked, report.backed_up, report.unchanged, rendered, would
    );
    if let Some(dir) = &report.backup_dir {
        println!("backups saved to {}", dir.display());
    }
    if !report.conflicts.is_empty() {
        println!(
            "{} conflict(s) — re-run with --force to back these up and link:",
            report.conflicts.len()
        );
        for item in &report.conflicts {
            println!(
                "  {} ({})",
                ui::tilde(ctx, &item.home_path),
                state_desc(&item.state)
            );
        }
    }
}

/// Collect vars referenced by templates but absent from hamr.vars; prompt for
/// them tfvars-style (answers are saved) or fail loudly when non-interactive.
fn ensure_vars(ctx: &Ctx, items: &[LinkItem]) -> Result<bool> {
    let missing: std::collections::BTreeSet<String> = items
        .iter()
        .filter_map(|i| i.render.as_ref())
        .flat_map(|r| r.missing_vars.iter().cloned())
        .collect();
    if missing.is_empty() {
        return Ok(false);
    }
    let listed = missing.iter().cloned().collect::<Vec<_>>().join(", ");
    if ctx.dry_run {
        println!("would prompt for missing template vars: {listed}");
        return Ok(false);
    }
    if ctx.assume_yes || !std::io::stdin().is_terminal() {
        bail!(
            "missing template vars: {listed}\nadd them to {} as `key = \"value\"` lines",
            ctx.vars_file().display()
        );
    }
    println!(
        "templates need values (saved to {}):",
        ctx.vars_file().display()
    );
    let mut new = std::collections::BTreeMap::new();
    for key in &missing {
        new.insert(key.clone(), ui::prompt_line(&format!("  {key} = "))?);
    }
    template::append_vars(ctx, &new)?;
    Ok(true)
}

/// Drop rendered files whose template no longer exists, so retired secrets
/// don't linger in .rendered/.
fn prune_renders(ctx: &Ctx) {
    let dir = ctx.rendered_dir();
    if !dir.is_dir() || ctx.dry_run {
        return;
    }
    for entry in WalkDir::new(&dir).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(&dir) else {
            continue;
        };
        let mut tmpl = ctx.repo_home().join(rel).into_os_string();
        tmpl.push(".");
        tmpl.push(template::TMPL_EXT);
        if fs::symlink_metadata(PathBuf::from(tmpl)).is_err() {
            let _ = fs::remove_file(entry.path());
        }
    }
    remove_empty_dirs(&dir);
}

pub fn cmd_link(ctx: &Ctx, user_paths: &[PathBuf], force: bool) -> Result<u8> {
    let roots = resolve_repo_roots(ctx, user_paths)?;
    let mut items = scan(ctx, &roots)?;
    if ensure_vars(ctx, &items)? {
        // Vars were just collected; renders must be recomputed.
        items = scan(ctx, &roots)?;
    }
    let planned = plan(items, force);

    let backups: Vec<&Planned> = planned
        .iter()
        .filter(|p| p.action == Action::BackupThenLink)
        .collect();
    if !backups.is_empty() && !ctx.dry_run {
        println!(
            "these existing files will be moved to {}:",
            ctx.backups_dir().display()
        );
        for p in &backups {
            println!(
                "  {} ({})",
                ui::tilde(ctx, &p.item.home_path),
                state_desc(&p.item.state)
            );
        }
        if !ui::confirm(ctx, "back up and replace these files?")? {
            bail!("aborted");
        }
    }

    let report = apply(ctx, &planned)?;
    prune_renders(ctx);
    print_report(ctx, &report);
    Ok(if report.conflicts.is_empty() { 0 } else { 2 })
}

pub fn cmd_unlink(ctx: &Ctx, user_paths: &[PathBuf]) -> Result<u8> {
    let roots = resolve_repo_roots(ctx, user_paths)?;
    let items = scan(ctx, &roots)?;
    let would = if ctx.dry_run { "would " } else { "" };
    let mut removed = 0usize;
    for item in &items {
        if matches!(item.state, LinkState::Ok | LinkState::StaleManaged(_)) {
            if !ctx.dry_run {
                fs::remove_file(&item.home_path)
                    .with_context(|| format!("removing {}", item.home_path.display()))?;
            }
            println!("{would}unlink {}", ui::tilde(ctx, &item.home_path));
            removed += 1;
        }
    }
    println!(
        "{removed} link(s) removed; files remain in {}",
        ctx.repo_home().display()
    );
    Ok(0)
}

pub fn cmd_add(ctx: &Ctx, user_paths: &[PathBuf]) -> Result<u8> {
    if !ctx.repo_home().is_dir() {
        bail!(
            "{} does not exist — run `hamr init` first",
            ctx.repo_home().display()
        );
    }
    let git = Git::new(&ctx.repo);
    for p in user_paths {
        let abs = paths::absolutize(p)?;
        let Ok(meta) = fs::symlink_metadata(&abs) else {
            bail!("{} does not exist", abs.display());
        };
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&abs)?;
            if target.starts_with(ctx.repo_home()) {
                println!("{} is already managed — skipping", ui::tilde(ctx, &abs));
                continue;
            }
            bail!(
                "{} is a symlink (to {}); refusing to add it",
                abs.display(),
                target.display()
            );
        }
        let repo_path = paths::home_to_repo(ctx, &abs)?;
        if fs::symlink_metadata(&repo_path).is_ok() {
            bail!("{} already exists in the repo", repo_path.display());
        }
        if ctx.dry_run {
            println!(
                "would move {} to {} and link it back",
                ui::tilde(ctx, &abs),
                repo_path.display()
            );
            continue;
        }
        move_path(&abs, &repo_path)?;
        // Relink just this subtree; every target is now Missing, so no conflicts.
        let items = scan(ctx, std::slice::from_ref(&repo_path))?;
        apply(ctx, &plan(items, false))?;
        if git.is_repo() {
            git.add_path(&repo_path)?;
        } else {
            println!(
                "note: {} is not a git repository; skipping git add",
                ctx.repo.display()
            );
        }
        println!("added {}", ui::tilde(ctx, &abs));
    }
    Ok(0)
}

pub fn cmd_restore(ctx: &Ctx, user_paths: &[PathBuf]) -> Result<u8> {
    let roots = resolve_repo_roots(ctx, user_paths)?;
    println!(
        "restore moves these back into $HOME as regular files and removes them from the repo:"
    );
    for root in &roots {
        println!("  {}", ui::tilde(ctx, &paths::repo_to_home(ctx, root)?));
    }
    if !ctx.dry_run && !ui::confirm(ctx, "continue?")? {
        bail!("aborted");
    }
    let git = Git::new(&ctx.repo);
    for root in &roots {
        let items = scan(ctx, std::slice::from_ref(root))?;
        for item in &items {
            let shown = ui::tilde(ctx, &item.home_path);
            match item.state {
                LinkState::Ok | LinkState::StaleManaged(_) | LinkState::Missing => {
                    if ctx.dry_run {
                        println!("would restore {shown}");
                        continue;
                    }
                    if !matches!(item.state, LinkState::Missing) {
                        fs::remove_file(&item.home_path)
                            .with_context(|| format!("removing link {shown}"))?;
                    }
                    match &item.render {
                        // Templates: materialize the rendered content as a real
                        // file; the placeholder source leaves the repo with it.
                        Some(render) => {
                            let Some(content) = &render.content else {
                                bail!(
                                    "cannot restore {shown}: unresolved vars: {}",
                                    render.missing_vars.join(", ")
                                );
                            };
                            if let Some(parent) = item.home_path.parent() {
                                fs::create_dir_all(parent)?;
                            }
                            fs::write(&item.home_path, content)?;
                            fs::remove_file(&item.repo_path)?;
                            let _ = fs::remove_file(&item.link_target);
                        }
                        None => move_path(&item.repo_path, &item.home_path)?,
                    }
                    println!("restored {shown}");
                }
                _ => {
                    println!(
                        "warning: {shown} is {} — leaving the repo copy in place",
                        state_desc(&item.state)
                    );
                }
            }
        }
        if !ctx.dry_run {
            remove_empty_dirs(root);
            prune_empty_ancestors(ctx, root);
            // A never-tracked path has nothing to stage; git would error on it.
            if git.is_repo()
                && git.is_tracked(root)
                && let Err(e) = git.add_path(root)
            {
                eprintln!("warning: could not stage removal: {e:#}");
            }
        }
    }
    Ok(0)
}

/// Best-effort removal of now-empty parent directories, stopping at the
/// repo's home/ root (or the first non-empty directory).
fn prune_empty_ancestors(ctx: &Ctx, from: &Path) {
    let stop = ctx.repo_home();
    let mut cur = from.parent();
    while let Some(dir) = cur {
        if dir == stop || !dir.starts_with(&stop) || fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
}

/// Best-effort bottom-up removal of now-empty directories under (and including) root.
fn remove_empty_dirs(root: &Path) {
    if !root.is_dir() {
        return;
    }
    for entry in WalkDir::new(root)
        .contents_first(true)
        .into_iter()
        .flatten()
    {
        if entry.file_type().is_dir() {
            let _ = fs::remove_dir(entry.path());
        }
    }
}
