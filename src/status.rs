use anyhow::Result;

use crate::ctx::Ctx;
use crate::git::Git;
use crate::linker::{self, LinkState};
use crate::profile;
use crate::ui;

pub fn cmd_status(ctx: &Ctx, fetch: bool) -> Result<u8> {
    let mut attention = false;

    if let Some(line) = profile::summary_line(ctx) {
        println!("{line}");
    }

    let items = linker::scan(ctx, &[])?;
    let ok = items
        .iter()
        .filter(|i| matches!(i.state, LinkState::Ok))
        .count();
    println!("links: {} managed, {} ok", items.len(), ok);
    for item in &items {
        if !matches!(item.state, LinkState::Ok) {
            attention = true;
            println!(
                "  {:<20} {}",
                linker::state_desc(&item.state),
                ui::tilde(ctx, &item.home_path)
            );
        }
        // Which layer won matters when a file behaves differently per machine.
        if let Some(tag) = &item.tag {
            println!(
                "  {:<20} {} (from home.{tag}/)",
                "overlay",
                ui::tilde(ctx, &item.home_path)
            );
        }
        if let Some(render) = &item.render {
            if !render.missing_vars.is_empty() {
                attention = true;
                println!(
                    "  {:<20} {} (needs: {})",
                    "missing vars",
                    ui::tilde(ctx, &item.home_path),
                    render.missing_vars.join(", ")
                );
            } else if render.stale {
                attention = true;
                println!(
                    "  {:<20} {} (run `hamr link`)",
                    "stale render",
                    ui::tilde(ctx, &item.home_path)
                );
            }
        }
    }

    // Reported, never removed here: status is read-only.
    let orphans = linker::find_orphans(ctx, &items)?;
    for o in &orphans {
        attention = true;
        println!(
            "  {:<20} {} ({})",
            "orphaned link",
            ui::tilde(ctx, &o.home_path),
            linker::orphan_desc(o)
        );
    }
    if !orphans.is_empty() {
        println!("  remove them with `hamr link --prune`");
    }

    let git = Git::new(&ctx.repo);
    if git.is_repo() {
        if fetch {
            git.fetch()?;
        }
        let dirty = git.dirty_paths()?.len();
        if dirty > 0 {
            attention = true;
        }
        let mut line = format!("git: on {}, {} uncommitted change(s)", git.branch()?, dirty);
        match git.ahead_behind() {
            Some((ahead, behind)) => {
                line.push_str(&format!(", ahead {ahead} / behind {behind}"));
                if ahead + behind > 0 {
                    attention = true;
                }
            }
            None => line.push_str(", no upstream"),
        }
        println!("{line}");
    } else {
        println!("git: {} is not a git repository", ctx.repo.display());
        attention = true;
    }

    Ok(if attention { 2 } else { 0 })
}
