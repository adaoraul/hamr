//! Package installation from a plain text list in the repo.

pub mod arch;
pub mod brew;
pub mod nix;

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};

use crate::ctx::Ctx;
use crate::ui;

pub trait PackageManager {
    fn name(&self) -> &'static str;
    /// The subset of `pkgs` that is not currently installed.
    fn missing(&self, pkgs: &[String]) -> Result<Vec<String>>;
    /// Install with inherited stdio — the manager handles its own prompts.
    fn install(&self, pkgs: &[String]) -> Result<()>;
    /// True when packages come from a system configuration (NixOS) rather than a
    /// command: hamr then reports what is missing instead of installing it.
    fn declarative(&self) -> bool {
        false
    }
}

/// One package per line; `#` starts a comment (full-line or trailing).
pub fn parse_package_list(content: &str) -> Vec<String> {
    content
        .lines()
        .filter_map(|line| {
            let line = line.split('#').next().unwrap_or("").trim();
            (!line.is_empty()).then(|| line.to_string())
        })
        .collect()
}

/// Pick a package manager, letting the machine's tags break ties.
///
/// Probing `PATH` alone is only coincidentally right: Homebrew also runs on
/// Linux, so a `macos` tag is better evidence than binary order.
pub fn detect(ctx: &Ctx) -> Result<Box<dyn PackageManager>> {
    if ctx.overlays.is_active("macos")
        && let Some(pm) = brew::detect()
    {
        return Ok(Box::new(pm));
    }
    // Tag-gated like brew: `nix-store` also exists on machines that use Nix next to a
    // real package manager.
    if ctx.overlays.is_active("nixos") {
        let pm = nix::detect().context("`nix-store` not found on a nixos machine")?;
        return Ok(Box::new(pm));
    }
    if let Some(pm) = arch::detect() {
        return Ok(Box::new(pm));
    }
    if let Some(pm) = brew::detect() {
        return Ok(Box::new(pm));
    }
    bail!(
        "no supported package manager found (looked for paru, yay, pacman, brew; nix on a nixos machine)"
    )
}

/// Every package list that applies here, unioned in tag order and deduped.
///
/// Union rather than override: a package list is inherently additive and there
/// is no way to express "unset", so a more specific file shadowing a shared one
/// would be a trap. Returns the packages and the files that actually existed.
pub fn load_package_list(ctx: &Ctx) -> (Vec<String>, Vec<(PathBuf, usize)>) {
    let mut pkgs: Vec<String> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut files = Vec::new();
    for path in ctx.package_files() {
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        let list = parse_package_list(&content);
        files.push((path, list.len()));
        for p in list {
            if seen.insert(p.clone()) {
                pkgs.push(p);
            }
        }
    }
    (pkgs, files)
}

fn find_in_path(bin: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join(bin).is_file())
}

pub fn cmd_install(ctx: &Ctx) -> Result<u8> {
    let (pkgs, files) = load_package_list(ctx);
    if files.is_empty() {
        // List the paths we looked at: with per-tag lists, "no package list"
        // on its own leaves the user guessing which name we expected.
        println!("no package list found — looked for:");
        for path in ctx.package_files() {
            println!("  {}", path.display());
        }
        return Ok(0);
    }
    if pkgs.is_empty() {
        println!("package list is empty");
        return Ok(0);
    }
    if files.len() > 1 {
        let listed = files
            .iter()
            .map(|(p, n)| {
                let name = p.file_name().unwrap_or(p.as_os_str()).to_string_lossy();
                format!("{name} ({n})")
            })
            .collect::<Vec<_>>()
            .join(" + ");
        println!("{listed} -> {} unique package(s)", pkgs.len());
    }
    let pm = detect(ctx)?;
    install_missing(ctx, &*pm, &pkgs)
}

/// The testable core of `install`: preview, confirm, install.
pub fn install_missing(ctx: &Ctx, pm: &dyn PackageManager, pkgs: &[String]) -> Result<u8> {
    let missing = pm.missing(pkgs)?;
    if missing.is_empty() {
        println!("all {} package(s) already installed", pkgs.len());
        return Ok(0);
    }
    if pm.declarative() {
        // Nothing to run, and "install now?" would be a lie. Exit 2: needs attention.
        println!(
            "{} package(s) not found in the {} profiles:",
            missing.len(),
            pm.name()
        );
        for p in &missing {
            println!("  {p}");
        }
        println!("add them to your system configuration and rebuild (or drop them from the list)");
        return Ok(2);
    }
    println!("{} package(s) to install via {}:", missing.len(), pm.name());
    for p in &missing {
        println!("  {p}");
    }
    if ctx.dry_run {
        println!("dry run — nothing installed");
        return Ok(0);
    }
    if !ui::confirm(ctx, "install now?")? {
        println!("aborted");
        return Ok(1);
    }
    pm.install(&missing)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_packages_skipping_comments_and_blanks() {
        let list = "\
# core tools
git
fish   # my shell

  htop
ripgrep# trailing without space
";
        assert_eq!(
            parse_package_list(list),
            vec!["git", "fish", "htop", "ripgrep"]
        );
    }

    #[test]
    fn empty_and_comment_only_lists_are_empty() {
        assert!(parse_package_list("").is_empty());
        assert!(parse_package_list("# nothing\n\n  \n# here\n").is_empty());
    }
}
