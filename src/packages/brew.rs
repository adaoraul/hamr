//! Homebrew backend (macOS, or Linuxbrew): formulae and casks.

use std::collections::HashSet;
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::PackageManager;

pub struct BrewPm;

pub fn detect() -> Option<BrewPm> {
    super::find_in_path("brew").then_some(BrewPm)
}

impl PackageManager for BrewPm {
    fn name(&self) -> &'static str {
        "brew"
    }

    fn missing(&self, pkgs: &[String]) -> Result<Vec<String>> {
        let installed = installed_names()?;
        Ok(pkgs
            .iter()
            .filter(|p| !installed.contains(p.as_str()))
            .cloned()
            .collect())
    }

    fn install(&self, pkgs: &[String]) -> Result<()> {
        let status = Command::new("brew")
            .arg("install")
            .args(pkgs)
            .status()
            .context("failed to run brew")?;
        if !status.success() {
            bail!("package installation failed");
        }
        Ok(())
    }
}

/// Names of all installed formulae and casks, combined.
fn installed_names() -> Result<HashSet<String>> {
    let mut names = HashSet::new();
    for kind in ["--formula", "--cask"] {
        let out = Command::new("brew")
            .arg("list")
            .arg(kind)
            .arg("-1")
            .output()
            .context("failed to run brew list")?;
        if !out.status.success() {
            bail!(
                "`brew list {kind}` failed:\n{}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        names.extend(
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(|l| l.trim().to_string()),
        );
    }
    Ok(names)
}
