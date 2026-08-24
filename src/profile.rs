//! `hamr profile`: what this machine looks like to hamr, and how to change it.
//!
//! Mostly a report. It exists because every other overlay symptom — a file
//! that never links, a value that never changes — is invisible without one.

use std::fs;

use anyhow::Result;
use walkdir::WalkDir;

use crate::ctx::Ctx;
use crate::overlay;
use crate::template::{self, VarOrigin};

pub fn cmd_profile(ctx: &Ctx, add: &[String], rm: &[String]) -> Result<u8> {
    if !add.is_empty() || !rm.is_empty() {
        edit_pinned_tags(ctx, add, rm)?;
        println!();
    }
    report(ctx)
}

/// Rewrite the gitignored `hamr.profile`. Kept as a command so pinning a tag
/// isn't a "go hand-edit this file you can't see" instruction.
fn edit_pinned_tags(ctx: &Ctx, add: &[String], rm: &[String]) -> Result<()> {
    // This is where the file first comes into existence, so it is where the
    // ignore rule has to be in place — an older repo won't have one.
    crate::repo::ensure_gitignore(ctx)?;
    let path = ctx.profile_file();
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let mut tags = overlay::parse_tag_list(&existing, &path)?;

    for t in rm {
        let t = overlay::validate_user_tag(t)?;
        let before = tags.len();
        tags.retain(|x| *x != t);
        if tags.len() == before {
            println!("{t} was not pinned");
        }
    }
    for t in add {
        let t = overlay::validate_user_tag(t)?;
        if tags.contains(&t) {
            println!("{t} is already pinned");
        } else {
            tags.push(t);
        }
    }

    if ctx.dry_run {
        println!("would write {} with: {}", path.display(), tags.join(" "));
        return Ok(());
    }
    if tags.is_empty() {
        let _ = fs::remove_file(&path);
        println!("no pinned tags left; removed {}", path.display());
        return Ok(());
    }
    let body = format!(
        "# Extra tags for this machine only — never committed.\n# Edit with `hamr profile --add/--rm`.\n{}\n",
        tags.join("\n")
    );
    fs::write(&path, body)?;
    println!("pinned tags: {}", tags.join(" "));
    println!("(takes effect on the next command)");
    Ok(())
}

fn count_files(root: &std::path::Path) -> usize {
    WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter(|e| {
            (e.file_type().is_file() || e.file_type().is_symlink()) && e.file_name() != ".gitkeep"
        })
        .count()
}

fn report(ctx: &Ctx) -> Result<u8> {
    let tags = ctx.overlays.tags();
    if tags.is_empty() {
        println!("tags: (none detected)");
    } else {
        println!(
            "tags (least -> most specific): {}",
            tags.iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        );
        for t in tags {
            println!("  {:<20} {}", t.name, t.source.label());
        }
    }
    let pinned = ctx.profile_file();
    if pinned.is_file() {
        println!("pinned in {}", pinned.display());
    }

    println!("\noverlays");
    for layer in ctx.overlays.active() {
        if layer.root.is_dir() {
            println!(
                "  {:<24} {} file(s)",
                layer.label(),
                count_files(&layer.root)
            );
        } else {
            println!("  {:<24} (no directory yet)", layer.label());
        }
    }
    // The whole reason this command exists: an overlay whose tag never matches
    // is otherwise completely silent.
    for layer in ctx.overlays.inactive() {
        println!(
            "  {:<24} {} file(s)  INACTIVE — no such tag on this machine",
            layer.label(),
            count_files(&layer.root)
        );
    }

    println!("\nvars (later wins)");
    let set = template::load_var_set(ctx)?;
    for (path, n) in &set.loaded {
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        let local = if *path == ctx.vars_file() {
            "  (local, gitignored)"
        } else {
            ""
        };
        println!("  {name:<24} {n} value(s){local}");
    }
    let builtins = set
        .origin
        .values()
        .filter(|o| **o == VarOrigin::Builtin)
        .count();
    println!("  {:<24} {builtins} value(s)", "built-ins");
    // A stale local value silently shadowing a newly-committed one is the
    // known cost of hamr.vars winning, so make the shadowing visible.
    let shadowed: Vec<&String> = set
        .origin
        .iter()
        .filter(|(k, o)| {
            matches!(o, VarOrigin::File(p) if *p == ctx.vars_file())
                && set.loaded.iter().any(|(lp, _)| {
                    *lp != ctx.vars_file()
                        && fs::read_to_string(lp)
                            .ok()
                            .and_then(|s| {
                                let label = lp.file_name()?.to_string_lossy().into_owned();
                                template::parse_vars(&s, &label).ok()
                            })
                            .is_some_and(|m| m.contains_key(*k))
                })
        })
        .map(|(k, _)| k)
        .collect();
    if !shadowed.is_empty() {
        println!(
            "  note: {} overrides {} from a committed file",
            ctx.vars_file().display(),
            shadowed
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    let (pkgs, files) = crate::packages::load_package_list(ctx);
    if !files.is_empty() {
        println!("\npackages");
        for (path, n) in &files {
            let name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy();
            println!("  {name:<24} {n} package(s)");
        }
        if files.len() > 1 {
            println!("  {:<24} {} unique", "total", pkgs.len());
        }
    }
    Ok(0)
}

/// Shared one-liner for `link` and `status`, so the active profile is visible
/// wherever overlay behavior could surprise someone.
pub fn summary_line(ctx: &Ctx) -> Option<String> {
    let tags = ctx.overlays.tags();
    if tags.is_empty() {
        return None;
    }
    let names = tags
        .iter()
        .map(|t| t.name.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let live = ctx
        .overlays
        .active()
        .iter()
        .filter(|l| l.tag.is_some() && l.root.is_dir())
        .count();
    let inactive = ctx.overlays.inactive().len();
    let mut s = format!("profile: {names} ({live} overlay(s) active");
    if inactive > 0 {
        s.push_str(&format!(", {inactive} present but inactive"));
    }
    s.push(')');
    Some(s)
}
