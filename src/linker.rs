//! The core engine: scan the repo's home/ tree, plan actions, apply them.
//! Also hosts the symlink-centric commands: link, unlink, add, restore.

use std::cmp::Ordering;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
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
    /// The winning repo file for this destination.
    pub repo_path: PathBuf,
    pub home_path: PathBuf,
    /// What the $HOME symlink must point at: the repo file itself, or the
    /// rendered copy under .rendered/ for templates.
    pub link_target: PathBuf,
    pub state: LinkState,
    pub render: Option<RenderPlan>,
    /// Which overlay the winner came from; `None` is the shared `home/` base.
    pub tag: Option<String>,
    /// Same destination provided by less specific active layers, most
    /// specific first. Always empty in a repo with no overlays.
    pub shadowed: Vec<PathBuf>,
}

/// One repo file competing for a $HOME destination during overlay resolution.
#[derive(Debug, Clone)]
struct Candidate {
    repo_path: PathBuf,
    rank: usize,
    tag: Option<String>,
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

/// Walk every active layer and resolve overlay precedence into one candidate
/// per $HOME destination.
///
/// Keyed on the destination rather than the repo-relative path, because
/// `home/x.tmpl` and `home.macos/x` have different names in the repo but the
/// same target — keying on anything else lets both of them win, and two items
/// sharing a `home_path` is the single most destructive state this engine can
/// reach (they fight over the link forever, overwrite each other's renders,
/// and collide in the backup directory).
fn resolve_candidates(ctx: &Ctx) -> Result<BTreeMap<PathBuf, (Candidate, Vec<Candidate>)>> {
    let mut winners: BTreeMap<PathBuf, (Candidate, Vec<Candidate>)> = BTreeMap::new();
    for layer in ctx.overlays.active() {
        if fs::symlink_metadata(&layer.root).is_err() {
            if layer.tag.is_none() {
                bail!(
                    "{} does not exist — is the repo initialized? (run `hamr init`)",
                    layer.root.display()
                );
            }
            // An active tag with no directory just contributes nothing; most
            // machines never create a `home.<hostname>/`.
            continue;
        }
        for entry in WalkDir::new(&layer.root)
            .follow_links(false)
            .sort_by_file_name()
        {
            let entry = entry.with_context(|| format!("walking {}", layer.root.display()))?;
            let ft = entry.file_type();
            // .gitkeep markers only exist to keep directories tracked by git.
            if !((ft.is_file() || ft.is_symlink()) && entry.file_name() != ".gitkeep") {
                continue;
            }
            let repo_path = entry.into_path();
            let home_path = paths::repo_to_home_target(ctx, &repo_path)?;
            let cand = Candidate {
                repo_path,
                rank: layer.rank,
                tag: layer.tag.clone(),
            };
            match winners.entry(home_path) {
                Entry::Vacant(v) => {
                    v.insert((cand, Vec::new()));
                }
                Entry::Occupied(mut o) => {
                    let shown = ui::tilde(ctx, o.key());
                    let slot = o.get_mut();
                    match cand.rank.cmp(&slot.0.rank) {
                        Ordering::Greater => {
                            let prev = std::mem::replace(&mut slot.0, cand);
                            slot.1.insert(0, prev);
                        }
                        Ordering::Less => slot.1.push(cand),
                        // Same layer (or two equally specific ones) claiming
                        // one destination — e.g. `x` beside `x.tmpl`. There is
                        // no principled winner, so say so instead of picking.
                        Ordering::Equal => bail!(
                            "{shown} is provided twice at the same precedence:\n  {}\n  {}\n\
                             remove one, or move it into a more specific overlay",
                            slot.0.repo_path.display(),
                            cand.repo_path.display(),
                        ),
                    }
                }
            }
        }
    }
    Ok(winners)
}

/// Every managed $HOME path on this machine, with its link state.
pub fn scan_all(ctx: &Ctx) -> Result<Vec<LinkItem>> {
    let vars = template::load_vars(ctx)?;
    let winners = resolve_candidates(ctx)?;
    let mut items = Vec::with_capacity(winners.len());
    for (home_path, (win, shadowed)) in winners {
        let (link_target, render) = if template::is_template(&win.repo_path) {
            let rendered = template::rendered_path(ctx, &home_path)?;
            let src = fs::read_to_string(&win.repo_path)
                .with_context(|| format!("reading template {}", win.repo_path.display()))?;
            let (content, missing_vars) = template::render(&src, &vars);
            let (content, stale) = if missing_vars.is_empty() {
                let stale = fs::read_to_string(&rendered)
                    .map(|cur| cur != content)
                    .unwrap_or(true);
                (Some(content), stale)
            } else {
                (None, false)
            };
            (
                rendered,
                Some(RenderPlan {
                    content,
                    missing_vars,
                    stale,
                }),
            )
        } else {
            (win.repo_path.clone(), None)
        };
        let state = classify(ctx, &link_target, &home_path)?;
        items.push(LinkItem {
            repo_path: win.repo_path,
            home_path,
            link_target,
            state,
            render,
            tag: win.tag,
            shadowed: shadowed.into_iter().map(|c| c.repo_path).collect(),
        });
    }
    Ok(items)
}

/// Narrow a scan to the paths the user named. Each may be given either as its
/// $HOME path or as a path inside any layer root.
fn select(ctx: &Ctx, items: Vec<LinkItem>, user_paths: &[PathBuf]) -> Result<Vec<LinkItem>> {
    let mut wanted = Vec::with_capacity(user_paths.len());
    for p in user_paths {
        let abs = paths::absolutize(p)?;
        wanted.push(if paths::is_managed_target(ctx, &abs) {
            paths::repo_to_home_target(ctx, &abs)?
        } else {
            abs
        });
    }
    // `starts_with` matches whole components, so `~/.config/fish` never
    // selects `~/.config/fishy`.
    for w in &wanted {
        if !items.iter().any(|i| i.home_path.starts_with(w)) {
            bail!("{} is not managed", ui::tilde(ctx, w));
        }
    }
    Ok(items
        .into_iter()
        .filter(|i| wanted.iter().any(|w| i.home_path.starts_with(w)))
        .collect())
}

/// The single funnel every command goes through. An empty `user_paths` means
/// everything.
///
/// Note this takes *user* paths, not repo roots: under overlays a destination's
/// winner cannot be decided from one root, so resolution always considers every
/// active layer and narrowing happens afterwards.
pub fn scan(ctx: &Ctx, user_paths: &[PathBuf]) -> Result<Vec<LinkItem>> {
    let all = scan_all(ctx)?;
    if user_paths.is_empty() {
        Ok(all)
    } else {
        select(ctx, all, user_paths)
    }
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
        } else if paths::is_managed_target(ctx, &target) {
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

/// Drop rendered files that no longer back a live template, so retired
/// secrets don't linger in .rendered/.
///
/// `live` must come from an **unrestricted** scan. Built from a narrowed one,
/// `hamr link ~/.zshrc` would delete every other rendered file on the machine.
///
/// Driving this from the live set rather than reverse-mapping each rendered
/// file back to a `.tmpl` also catches the case overlays introduce: a plain
/// `home.macos/.zshrc` shadowing `home/.zshrc.tmpl` leaves the old render
/// referenced by nothing, even though a template for that path still exists.
fn prune_renders(ctx: &Ctx, live: &BTreeSet<PathBuf>) {
    let dir = ctx.rendered_dir();
    if !dir.is_dir() || ctx.dry_run {
        return;
    }
    for entry in WalkDir::new(&dir).into_iter().flatten() {
        if entry.file_type().is_file() && !live.contains(entry.path()) {
            let _ = fs::remove_file(entry.path());
        }
    }
    remove_empty_dirs(&dir);
}

/// Rendered files that are still referenced. Keyed on `render.is_some()`, not
/// on content: a template whose vars are missing has no content yet but is
/// still live, and deleting its render would be wrong.
fn live_renders(items: &[LinkItem]) -> BTreeSet<PathBuf> {
    items
        .iter()
        .filter(|i| i.render.is_some())
        .map(|i| i.link_target.clone())
        .collect()
}

#[derive(Debug, Clone)]
pub enum OrphanReason {
    /// Still provided, but only by overlays that are inactive here.
    InactiveOverlay(Vec<String>),
    /// Nothing in the repo provides this path any more.
    Gone,
}

/// A $HOME link hamr made that nothing in the active set claims.
#[derive(Debug, Clone)]
pub struct Orphan {
    pub home_path: PathBuf,
    pub target: PathBuf,
    pub reason: OrphanReason,
}

pub fn orphan_desc(o: &Orphan) -> String {
    match &o.reason {
        OrphanReason::InactiveOverlay(tags) => {
            format!("only provided by {} (inactive here)", tags.join(", "))
        }
        OrphanReason::Gone => "no longer in the repo".to_string(),
    }
}

/// Links hamr created that the active set no longer accounts for.
///
/// Deliberately not a `LinkState`: `cmd_unlink` and `cmd_restore` both match
/// on that enum, and a variant they didn't handle would misbehave silently
/// with no compiler warning. A separate pass has no such failure mode.
///
/// `items` must be an unrestricted scan, or paths outside the narrowed set
/// would look unmanaged and be reported as orphans.
pub fn find_orphans(ctx: &Ctx, items: &[LinkItem]) -> Result<Vec<Orphan>> {
    let managed: BTreeSet<&PathBuf> = items.iter().map(|i| &i.home_path).collect();
    // Candidate destination -> the inactive overlays still providing it.
    let mut candidates: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();

    // 1. Inactive overlays. The dominant case: booting Linux after macOS makes
    //    every home.macos/ path a candidate.
    for layer in ctx.overlays.inactive() {
        for entry in WalkDir::new(&layer.root)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            let ft = entry.file_type();
            if !((ft.is_file() || ft.is_symlink()) && entry.file_name() != ".gitkeep") {
                continue;
            }
            if let Ok(home) = paths::repo_to_home_target(ctx, entry.path()) {
                candidates.entry(home).or_default().push(layer.label());
            }
        }
    }
    // 2. Leftover rendered files, for templates deleted from the repo outright.
    let rendered = ctx.rendered_dir();
    for entry in WalkDir::new(&rendered).into_iter().flatten() {
        if entry.file_type().is_file()
            && let Ok(rel) = entry.path().strip_prefix(&rendered)
        {
            candidates.entry(ctx.home.join(rel)).or_default();
        }
    }
    // 3. A bounded sweep of directories we already manage. This catches a file
    //    deleted from the repo without ever walking $HOME recursively — no
    //    node_modules, no caches.
    let dirs: BTreeSet<&Path> = items.iter().filter_map(|i| i.home_path.parent()).collect();
    for dir in dirs {
        let Ok(rd) = fs::read_dir(dir) else {
            continue;
        };
        for entry in rd.flatten() {
            candidates.entry(entry.path()).or_default();
        }
    }

    let mut orphans = Vec::new();
    for (home_path, tags) in candidates {
        // A path the active set still claims is not an orphan even if the
        // winning layer changed — that is an ordinary relink.
        if managed.contains(&home_path) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&home_path) else {
            continue;
        };
        if !meta.file_type().is_symlink() {
            continue;
        }
        let Ok(target) = fs::read_link(&home_path) else {
            continue;
        };
        if !paths::is_managed_target(ctx, &target) {
            continue;
        }
        orphans.push(Orphan {
            home_path,
            target,
            reason: if tags.is_empty() {
                OrphanReason::Gone
            } else {
                OrphanReason::InactiveOverlay(tags)
            },
        });
    }
    Ok(orphans)
}

/// Remove orphaned links. Re-checks each path immediately before unlinking:
/// the classification was made before a confirmation prompt, and the one thing
/// this must never do is delete a real file.
fn remove_orphans(ctx: &Ctx, orphans: &[Orphan]) -> Result<usize> {
    let mut removed = 0;
    for o in orphans {
        match fs::symlink_metadata(&o.home_path) {
            Ok(m) if m.file_type().is_symlink() => {}
            _ => continue,
        }
        if !ctx.dry_run {
            fs::remove_file(&o.home_path)
                .with_context(|| format!("removing {}", o.home_path.display()))?;
        }
        println!(
            "{}unlink {}",
            if ctx.dry_run { "would " } else { "" },
            ui::tilde(ctx, &o.home_path)
        );
        removed += 1;
    }
    Ok(removed)
}

pub fn cmd_link(ctx: &Ctx, user_paths: &[PathBuf], force: bool, prune: bool) -> Result<u8> {
    if let Some(line) = crate::profile::summary_line(ctx) {
        println!("{line}");
    }
    let mut all = scan_all(ctx)?;
    if ensure_vars(ctx, &all)? {
        // Vars were just collected; renders must be recomputed.
        all = scan_all(ctx)?;
    }
    // Built before narrowing: pruning against a filtered set would delete
    // every rendered file the user didn't happen to name.
    let live = live_renders(&all);
    let items = if user_paths.is_empty() {
        all.clone()
    } else {
        select(ctx, all.clone(), user_paths)?
    };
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
    prune_renders(ctx, &live);
    print_report(ctx, &report);

    // After apply, so a link that was just re-pointed at a different layer is
    // already accounted for and can't be mistaken for an orphan.
    let mut orphans = find_orphans(ctx, &all)?;
    if !user_paths.is_empty() {
        let wanted: Vec<PathBuf> = user_paths
            .iter()
            .map(|p| paths::absolutize(p))
            .collect::<Result<_>>()?;
        orphans.retain(|o| wanted.iter().any(|w| o.home_path.starts_with(w)));
    }
    let mut unresolved = !report.conflicts.is_empty();
    if !orphans.is_empty() {
        if prune {
            println!("{} orphaned link(s) to remove:", orphans.len());
            for o in &orphans {
                println!("  {} ({})", ui::tilde(ctx, &o.home_path), orphan_desc(o));
            }
            if ctx.dry_run || ui::confirm(ctx, "remove these links?")? {
                let n = remove_orphans(ctx, &orphans)?;
                println!("{n} orphaned link(s) removed");
            } else {
                println!("left in place");
                unresolved = true;
            }
        } else {
            println!(
                "{} orphaned link(s) — remove with `hamr link --prune`:",
                orphans.len()
            );
            for o in &orphans {
                println!("  {} ({})", ui::tilde(ctx, &o.home_path), orphan_desc(o));
            }
            unresolved = true;
        }
    }
    Ok(if unresolved { 2 } else { 0 })
}

pub fn cmd_unlink(ctx: &Ctx, user_paths: &[PathBuf]) -> Result<u8> {
    let all = scan_all(ctx)?;
    let items = if user_paths.is_empty() {
        all.clone()
    } else {
        select(ctx, all.clone(), user_paths)?
    };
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
    // Links from inactive overlays are hamr's too, and nothing else can reach
    // them — without this, deactivating a tag would leave links forever.
    let mut orphans = find_orphans(ctx, &all)?;
    if !user_paths.is_empty() {
        let wanted: Vec<PathBuf> = user_paths
            .iter()
            .map(|p| paths::absolutize(p))
            .collect::<Result<_>>()?;
        orphans.retain(|o| wanted.iter().any(|w| o.home_path.starts_with(w)));
    }
    removed += remove_orphans(ctx, &orphans)?;
    println!(
        "{removed} link(s) removed; files remain in {}",
        ctx.repo.display()
    );
    Ok(0)
}

pub fn cmd_add(ctx: &Ctx, user_paths: &[PathBuf], for_tag: Option<&str>) -> Result<u8> {
    if !ctx.repo_home().is_dir() {
        bail!(
            "{} does not exist — run `hamr init` first",
            ctx.repo_home().display()
        );
    }
    // Adding into an overlay that isn't active here would move the file out of
    // $HOME and then link nothing back, because the scan would never see it.
    // Refuse rather than quietly leave the user without their config.
    let root = match for_tag {
        Some(tag) => {
            if !ctx.overlays.is_active(tag) {
                bail!(
                    "tag {tag:?} is not active on this machine, so a file added to home.{tag}/ \
                     could not be linked back\nactivate it first: hamr profile --add {tag}"
                );
            }
            ctx.overlay_dir(tag)
        }
        None => ctx.repo_home(),
    };
    let git = Git::new(&ctx.repo);
    for p in user_paths {
        let abs = paths::absolutize(p)?;
        let Ok(meta) = fs::symlink_metadata(&abs) else {
            bail!("{} does not exist", abs.display());
        };
        let managed_link = meta.file_type().is_symlink() && {
            let target = fs::read_link(&abs)?;
            if !paths::is_managed_target(ctx, &target) {
                bail!(
                    "{} is a symlink (to {}); refusing to add it",
                    abs.display(),
                    target.display()
                );
            }
            true
        };
        // Already managed with no overlay named: nothing to do. Checked before
        // the existence test below, because the repo copy already being there
        // is exactly what "already managed" means.
        if managed_link && for_tag.is_none() {
            println!("{} is already managed — skipping", ui::tilde(ctx, &abs));
            continue;
        }
        let repo_path = paths::home_to_repo(ctx, &root, &abs)?;
        if fs::symlink_metadata(&repo_path).is_ok() {
            bail!("{} already exists in the repo", repo_path.display());
        }
        // Another layer serving the same destination is legitimate — that is
        // what an override is — but it must not be a surprise, since whichever
        // layer is more specific will win on machines where both apply.
        for layer in ctx.overlays.all() {
            if layer.root == root {
                continue;
            }
            let other = paths::home_to_repo(ctx, &layer.root, &abs)?;
            let mut tmpl = other.clone().into_os_string();
            tmpl.push(".");
            tmpl.push(template::TMPL_EXT);
            if fs::symlink_metadata(&other).is_ok() || fs::symlink_metadata(&tmpl).is_ok() {
                println!(
                    "note: {} is also provided by {}",
                    ui::tilde(ctx, &abs),
                    layer.label()
                );
            }
        }
        if managed_link {
            // Already managed and an overlay was named: this is how you
            // specialize a shared file. Copy the currently-winning content in
            // and let resolution promote it; the base copy stays put.
            let tag = for_tag.unwrap_or_default();
            if ctx.dry_run {
                println!(
                    "would copy {} into home.{tag}/ as an override",
                    ui::tilde(ctx, &abs)
                );
                continue;
            }
            if let Some(parent) = repo_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&abs, &repo_path)
                .with_context(|| format!("copying {} to {}", abs.display(), repo_path.display()))?;
        } else {
            if ctx.dry_run {
                println!(
                    "would move {} to {} and link it back",
                    ui::tilde(ctx, &abs),
                    repo_path.display()
                );
                continue;
            }
            move_path(&abs, &repo_path)?;
        }
        // Relink just this path. Pass the home-side path: a repo-side one
        // would still work, but an empty slice would try to link the whole
        // repo mid-add, conflicts and all.
        let items = scan(ctx, std::slice::from_ref(&abs))?;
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
    let items = scan(ctx, user_paths)?;
    println!(
        "restore moves these back into $HOME as regular files and removes them from the repo:"
    );
    for item in &items {
        println!("  {}", ui::tilde(ctx, &item.home_path));
    }
    if !ctx.dry_run && !ui::confirm(ctx, "continue?")? {
        bail!("aborted");
    }
    let git = Git::new(&ctx.repo);
    let mut touched: Vec<PathBuf> = Vec::new();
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
                touched.push(item.repo_path.clone());
                // Every layer that also served this path has to go too, or the
                // next `link` resurrects the shadowed copy and the file the
                // user just restored becomes a conflict.
                for other in &item.shadowed {
                    let _ = fs::remove_file(other);
                    println!("  also removed {}", other.display());
                    touched.push(other.clone());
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
        for path in &touched {
            prune_empty_ancestors(ctx, path);
            // A never-tracked path has nothing to stage; git would error on it.
            if git.is_repo()
                && git.is_tracked(path)
                && let Err(e) = git.add_path(path)
            {
                eprintln!("warning: could not stage removal: {e:#}");
            }
        }
        // An inactive overlay may still provide these paths; it is left alone,
        // but silently re-linking them on another machine would be a surprise.
        for item in &items {
            for layer in ctx.overlays.inactive() {
                let other = paths::home_to_repo(ctx, &layer.root, &item.home_path)?;
                if fs::symlink_metadata(&other).is_ok() {
                    println!(
                        "note: {} is still provided by {} (inactive here)",
                        ui::tilde(ctx, &item.home_path),
                        layer.label()
                    );
                }
            }
        }
    }
    Ok(0)
}

/// Best-effort removal of now-empty parent directories, stopping at the layer
/// root that owns the path (or the first non-empty directory).
///
/// The stop must be the *owning* root: anchoring it at the repo would let a
/// restore of the last file in an overlay delete the overlay directory itself.
fn prune_empty_ancestors(ctx: &Ctx, from: &Path) {
    let Some(stop) = ctx.overlays.layer_of(from).map(|l| l.root.clone()) else {
        return;
    };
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
