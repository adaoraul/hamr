//! Nix/NixOS backend: reports what is missing, never installs.
//!
//! A NixOS machine's packages belong to its configuration, so there is nothing for
//! hamr to run. Instead `missing` compares the list against what the system and user
//! profiles contain, and `install_missing` (see `PackageManager::declarative`) turns
//! the answer into "add these to your configuration".
//!
//! The comparison is by package name (`ripgrep`, not `rg`): store paths look like
//! `<hash>-<pname>-<version>`, so stripping the hash and the version leaves the name a
//! `packages.txt` line would use. A name that is a program on `PATH` also counts, since
//! lists are shared with other platforms where the package and command names agree.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::PackageManager;

pub struct NixPm;

pub fn detect() -> Option<NixPm> {
    super::find_in_path("nix-store").then_some(NixPm)
}

impl PackageManager for NixPm {
    fn name(&self) -> &'static str {
        "nix"
    }

    fn declarative(&self) -> bool {
        true
    }

    fn missing(&self, pkgs: &[String]) -> Result<Vec<String>> {
        let installed = installed_names()?;
        Ok(pkgs
            .iter()
            .filter(|p| !installed.contains(p.as_str()) && !super::find_in_path(p))
            .cloned()
            .collect())
    }

    fn install(&self, _pkgs: &[String]) -> Result<()> {
        bail!("nix packages are declared in the system configuration, not installed by hamr")
    }
}

/// `<hash>-<pname>-<version>[-<output>]` -> `<pname>`.
///
/// The version is whatever follows the first `-` that is followed by a digit, which is
/// how nixpkgs names are conventionally split. A name with no version is kept whole.
pub fn pname(store_basename: &str) -> String {
    let name = store_basename
        .split_once('-')
        .map_or(store_basename, |(_, n)| n);
    let bytes = name.as_bytes();
    for i in 0..bytes.len().saturating_sub(1) {
        if bytes[i] == b'-' && bytes[i + 1].is_ascii_digit() {
            return name[..i].to_string();
        }
    }
    name.to_string()
}

/// Profiles whose contents count as installed: the system's, this user's, and the
/// imperative `nix profile`.
fn profile_roots() -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from("/run/current-system/sw")];
    if let Some(user) = std::env::var_os("USER") {
        roots.push(Path::new("/etc/profiles/per-user").join(user));
    }
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(Path::new(&home).join(".nix-profile"));
    }
    roots
        .into_iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect()
}

/// Direct references of a profile: its packages, without their dependencies.
fn references(path: &Path) -> Result<Vec<String>> {
    let out = Command::new("nix-store")
        .arg("--query")
        .arg("--references")
        .arg(path)
        .output()
        .context("failed to run nix-store")?;
    if !out.status.success() {
        bail!(
            "`nix-store --query --references {}` failed:\n{}",
            path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect())
}

fn installed_names() -> Result<HashSet<String>> {
    let mut names = HashSet::new();
    for root in profile_roots() {
        for path in references(&root)? {
            let base = path.rsplit('/').next().unwrap_or(&path);
            let name = pname(base);
            // Home Manager nests its packages one level down in this environment.
            if name == "home-manager-path" {
                for inner in references(Path::new(&path))? {
                    names.insert(pname(inner.rsplit('/').next().unwrap_or(&inner)));
                }
            }
            names.insert(name);
        }
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "0620sjh9kscc4cgz918607gl6mv1g604";

    fn p(rest: &str) -> String {
        pname(&format!("{H}-{rest}"))
    }

    #[test]
    fn strips_hash_and_version() {
        assert_eq!(p("ripgrep-15.1.0"), "ripgrep");
        assert_eq!(p("lua-language-server-3.18.2"), "lua-language-server");
        assert_eq!(p("rust-analyzer-2026-10-12"), "rust-analyzer");
        assert_eq!(p("go-task-3.45.4"), "go-task");
    }

    #[test]
    fn strips_output_suffixes_with_the_version() {
        assert_eq!(p("bzip2-1.0.8-man"), "bzip2");
        assert_eq!(p("openssl-3.6.0-bin"), "openssl");
    }

    #[test]
    fn keeps_unversioned_and_digit_led_names() {
        assert_eq!(p("home-manager-path"), "home-manager-path");
        assert_eq!(p("7zip-25.01"), "7zip");
        assert_eq!(p("python3-3.13.1"), "python3");
    }
}
