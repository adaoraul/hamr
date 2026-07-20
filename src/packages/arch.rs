//! Arch/CachyOS backend: paru or yay when available (AUR support), else pacman.

use std::process::Command;

use anyhow::{Context, Result, bail};

use super::PackageManager;

#[derive(Clone, Copy)]
enum Helper {
    Paru,
    Yay,
    Pacman,
}

pub struct ArchPm {
    helper: Helper,
}

pub fn detect() -> Option<ArchPm> {
    [
        ("paru", Helper::Paru),
        ("yay", Helper::Yay),
        ("pacman", Helper::Pacman),
    ]
    .into_iter()
    .find(|(bin, _)| super::find_in_path(bin))
    .map(|(_, helper)| ArchPm { helper })
}

impl PackageManager for ArchPm {
    fn name(&self) -> &'static str {
        match self.helper {
            Helper::Paru => "paru",
            Helper::Yay => "yay",
            Helper::Pacman => "pacman",
        }
    }

    fn missing(&self, pkgs: &[String]) -> Result<Vec<String>> {
        // `pacman -T` prints the unsatisfied ones; exit 0 = all installed,
        // 127 = some missing. Installed AUR packages are in the local db too.
        let out = Command::new("pacman")
            .arg("-T")
            .args(pkgs)
            .output()
            .context("failed to run pacman")?;
        match out.status.code() {
            Some(0) => Ok(vec![]),
            Some(127) => Ok(String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect()),
            _ => bail!(
                "`pacman -T` failed:\n{}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        }
    }

    fn install(&self, pkgs: &[String]) -> Result<()> {
        // AUR helpers run as the normal user (they call sudo themselves);
        // plain pacman needs sudo up front.
        let mut cmd = match self.helper {
            Helper::Pacman => {
                let mut c = Command::new("sudo");
                c.arg("pacman");
                c
            }
            _ => Command::new(self.name()),
        };
        cmd.arg("-S").arg("--needed").args(pkgs);
        let status = cmd
            .status()
            .with_context(|| format!("failed to run {}", self.name()))?;
        if !status.success() {
            bail!("package installation failed");
        }
        Ok(())
    }
}
