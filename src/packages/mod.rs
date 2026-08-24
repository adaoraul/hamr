//! Package installation from a plain text list in the repo.

pub mod arch;
pub mod brew;

use std::fs;

use anyhow::{Result, bail};

use crate::ctx::Ctx;
use crate::ui;

pub trait PackageManager {
    fn name(&self) -> &'static str;
    /// The subset of `pkgs` that is not currently installed.
    fn missing(&self, pkgs: &[String]) -> Result<Vec<String>>;
    /// Install with inherited stdio — the manager handles its own prompts.
    fn install(&self, pkgs: &[String]) -> Result<()>;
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

pub fn detect() -> Result<Box<dyn PackageManager>> {
    if let Some(pm) = arch::detect() {
        return Ok(Box::new(pm));
    }
    if let Some(pm) = brew::detect() {
        return Ok(Box::new(pm));
    }
    bail!("no supported package manager found (looked for paru, yay, pacman, brew)")
}

fn find_in_path(bin: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join(bin).is_file())
}

pub fn cmd_install(ctx: &Ctx) -> Result<u8> {
    let file = ctx.package_file();
    let Ok(content) = fs::read_to_string(&file) else {
        println!("no package list at {} — nothing to install", file.display());
        return Ok(0);
    };
    let pkgs = parse_package_list(&content);
    if pkgs.is_empty() {
        println!("package list {} is empty", file.display());
        return Ok(0);
    }
    let pm = detect()?;
    install_missing(ctx, &*pm, &pkgs)
}

/// The testable core of `install`: preview, confirm, install.
pub fn install_missing(ctx: &Ctx, pm: &dyn PackageManager, pkgs: &[String]) -> Result<u8> {
    let missing = pm.missing(pkgs)?;
    if missing.is_empty() {
        println!("all {} package(s) already installed", pkgs.len());
        return Ok(0);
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
