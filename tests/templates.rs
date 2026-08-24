//! End-to-end template flow: render, link, re-render on var change, missing
//! vars, status reporting, restore materialization, and pruning.

use std::fs;
use std::path::Path;

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

fn hamr(home: &Path, repo: &Path) -> Command {
    let mut cmd = Command::cargo_bin("hamr").unwrap();
    cmd.env("HOME", home)
        .env_remove("HAMR_REPO")
        .env_remove("HAMR_PROFILE")
        .arg("--repo")
        .arg(repo)
        .arg("-y");
    cmd
}

/// A repo with one template and one plain file.
fn setup() -> (TempDir, TempDir) {
    let home = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    let git_dir = repo.path().join("home/.config/git");
    fs::create_dir_all(&git_dir).unwrap();
    fs::write(
        git_dir.join("config.tmpl"),
        "[user]\n\tname = {{git_name}}\n\temail = {{git_email}}\n",
    )
    .unwrap();
    fs::write(repo.path().join("home/.plain"), "no placeholders\n").unwrap();
    (home, repo)
}

fn write_vars(repo: &Path, body: &str) {
    fs::write(repo.join("hamr.vars"), body).unwrap();
}

#[test]
fn renders_and_links_template() {
    let (home, repo) = setup();
    write_vars(
        repo.path(),
        "git_name = \"Ada L\"\ngit_email = \"ada@example.org\"\n",
    );
    hamr(home.path(), repo.path())
        .arg("link")
        .assert()
        .success();

    // $HOME gets the de-.tmpl'd path, as a symlink into .rendered/.
    let live = home.path().join(".config/git/config");
    let target = fs::read_link(&live).unwrap();
    assert_eq!(target, repo.path().join(".rendered/.config/git/config"));
    let content = fs::read_to_string(&live).unwrap();
    assert!(content.contains("name = Ada L"));
    assert!(content.contains("email = ada@example.org"));

    // The plain file still links straight into the repo.
    let plain_target = fs::read_link(home.path().join(".plain")).unwrap();
    assert_eq!(plain_target, repo.path().join("home/.plain"));
}

#[test]
fn rerenders_when_vars_change() {
    let (home, repo) = setup();
    write_vars(repo.path(), "git_name = \"A\"\ngit_email = \"a@x.y\"\n");
    hamr(home.path(), repo.path())
        .arg("link")
        .assert()
        .success();

    write_vars(repo.path(), "git_name = \"B\"\ngit_email = \"a@x.y\"\n");
    hamr(home.path(), repo.path())
        .arg("link")
        .assert()
        .success()
        .stdout(predicate::str::contains("rerender"));
    let content = fs::read_to_string(home.path().join(".config/git/config")).unwrap();
    assert!(content.contains("name = B"));
}

#[test]
fn missing_vars_fail_loudly_when_noninteractive() {
    let (home, repo) = setup();
    write_vars(repo.path(), "git_name = \"A\"\n");
    hamr(home.path(), repo.path())
        .arg("link")
        .assert()
        .failure()
        .stderr(predicate::str::contains("git_email"))
        .stderr(predicate::str::contains("hamr.vars"));
}

#[test]
fn status_reports_stale_render_without_writing() {
    let (home, repo) = setup();
    write_vars(repo.path(), "git_name = \"A\"\ngit_email = \"a@x.y\"\n");
    hamr(home.path(), repo.path())
        .arg("link")
        .assert()
        .success();

    write_vars(repo.path(), "git_name = \"C\"\ngit_email = \"a@x.y\"\n");
    hamr(home.path(), repo.path())
        .arg("status")
        .assert()
        .code(2)
        .stdout(predicate::str::contains("stale render"));
    // status must not have rewritten the render
    let content = fs::read_to_string(home.path().join(".config/git/config")).unwrap();
    assert!(content.contains("name = A"));
}

#[test]
fn restore_materializes_rendered_content() {
    let (home, repo) = setup();
    write_vars(repo.path(), "git_name = \"A\"\ngit_email = \"a@x.y\"\n");
    hamr(home.path(), repo.path())
        .arg("link")
        .assert()
        .success();

    hamr(home.path(), repo.path())
        .arg("restore")
        .arg(home.path().join(".config/git/config"))
        .assert()
        .success();
    let live = home.path().join(".config/git/config");
    assert!(
        !fs::symlink_metadata(&live)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(fs::read_to_string(&live).unwrap().contains("name = A"));
    assert!(!repo.path().join("home/.config/git/config.tmpl").exists());
}

#[test]
fn deleted_template_render_is_pruned() {
    let (home, repo) = setup();
    write_vars(repo.path(), "git_name = \"A\"\ngit_email = \"a@x.y\"\n");
    hamr(home.path(), repo.path())
        .arg("link")
        .assert()
        .success();
    let rendered = repo.path().join(".rendered/.config/git/config");
    assert!(rendered.exists());

    fs::remove_file(repo.path().join("home/.config/git/config.tmpl")).unwrap();
    fs::remove_file(home.path().join(".config/git/config")).unwrap();
    hamr(home.path(), repo.path())
        .arg("link")
        .assert()
        .success();
    assert!(!rendered.exists());
}
