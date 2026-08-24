//! The install flow against a mock package manager (no real pacman involved).

use std::cell::RefCell;
use std::path::Path;

use hamr::ctx::Ctx;
use hamr::packages::{self, PackageManager};

struct MockPm {
    installed: Vec<String>,
    install_calls: RefCell<Vec<Vec<String>>>,
}

impl MockPm {
    fn new(installed: &[&str]) -> Self {
        MockPm {
            installed: installed.iter().map(|s| s.to_string()).collect(),
            install_calls: RefCell::new(vec![]),
        }
    }
}

impl PackageManager for MockPm {
    fn name(&self) -> &'static str {
        "mock"
    }
    fn missing(&self, pkgs: &[String]) -> anyhow::Result<Vec<String>> {
        Ok(pkgs
            .iter()
            .filter(|p| !self.installed.contains(p))
            .cloned()
            .collect())
    }
    fn install(&self, pkgs: &[String]) -> anyhow::Result<()> {
        self.install_calls.borrow_mut().push(pkgs.to_vec());
        Ok(())
    }
}

fn ctx(dry_run: bool) -> Ctx {
    Ctx {
        dry_run,
        ..Ctx::new(
            Path::new("/nonexistent").into(),
            Path::new("/nonexistent/.dotfiles").into(),
        )
    }
}

fn pkgs(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| s.to_string()).collect()
}

#[test]
fn installs_only_the_missing_subset() {
    let pm = MockPm::new(&["git", "fish"]);
    let code =
        packages::install_missing(&ctx(false), &pm, &pkgs(&["git", "fish", "htop"])).unwrap();
    assert_eq!(code, 0);
    assert_eq!(*pm.install_calls.borrow(), vec![pkgs(&["htop"])]);
}

#[test]
fn all_installed_means_no_install_call() {
    let pm = MockPm::new(&["git"]);
    let code = packages::install_missing(&ctx(false), &pm, &pkgs(&["git"])).unwrap();
    assert_eq!(code, 0);
    assert!(pm.install_calls.borrow().is_empty());
}

#[test]
fn dry_run_never_installs() {
    let pm = MockPm::new(&[]);
    let code = packages::install_missing(&ctx(true), &pm, &pkgs(&["htop"])).unwrap();
    assert_eq!(code, 0);
    assert!(pm.install_calls.borrow().is_empty());
}
