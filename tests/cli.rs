//! End-to-end tests spawning the real binary with $HOME pointed at a tempdir.

use std::fs;
use std::path::Path;

use assert_cmd::Command;
use predicates::str::contains;

fn hamr(home: &Path, repo: &Path) -> Command {
    let mut cmd = Command::cargo_bin("hamr").unwrap();
    cmd.env("HOME", home)
        .env_remove("HAMR_REPO")
        .env_remove("HAMR_PROFILE")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .arg("--repo")
        .arg(repo);
    cmd
}

#[test]
fn init_add_link_status_happy_path() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("dots");
    fs::create_dir_all(&home).unwrap();

    hamr(&home, &repo).arg("init").assert().success();
    assert!(repo.join(".git").exists());
    assert!(repo.join("home").is_dir());
    assert!(repo.join("packages.txt").is_file());
    assert_eq!(
        fs::read_to_string(repo.join(".gitignore")).unwrap(),
        "/backups/\n/.rendered/\n/hamr.vars\n/hamr.profile\n"
    );

    // Second init is an idempotent no-op.
    hamr(&home, &repo)
        .arg("init")
        .assert()
        .success()
        .stdout(contains("already"));

    // Add a file; it becomes a link, the content lands in the repo.
    let file = home.join(".testrc");
    fs::write(&file, "value = 1\n").unwrap();
    hamr(&home, &repo).arg("add").arg(&file).assert().success();
    assert!(
        fs::symlink_metadata(&file)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_to_string(repo.join("home/.testrc")).unwrap(),
        "value = 1\n"
    );

    // Linking again succeeds and changes nothing.
    hamr(&home, &repo).arg("link").assert().success();

    // Status: link is fine but the add is staged and uncommitted -> exit 2.
    hamr(&home, &repo)
        .arg("status")
        .assert()
        .code(2)
        .stdout(contains("1 managed, 1 ok"));
}

#[test]
fn init_refuses_foreign_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("not-dotfiles");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("important.txt"), "keep me\n").unwrap();

    hamr(&home, &repo)
        .arg("init")
        .assert()
        .failure()
        .stderr(contains("refusing"));
    assert!(repo.join("important.txt").exists());
}

#[test]
fn link_conflict_exits_2_without_force() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("dots");
    fs::create_dir_all(&home).unwrap();
    hamr(&home, &repo).arg("init").assert().success();

    fs::create_dir_all(repo.join("home")).unwrap();
    fs::write(repo.join("home/.conflictrc"), "repo\n").unwrap();
    fs::write(home.join(".conflictrc"), "local\n").unwrap();

    hamr(&home, &repo)
        .arg("link")
        .assert()
        .code(2)
        .stdout(contains("conflict"));

    // With --force -y the file is backed up and replaced.
    hamr(&home, &repo)
        .args(["link", "--force", "-y"])
        .assert()
        .success();
    assert!(
        fs::symlink_metadata(home.join(".conflictrc"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(repo.join("backups").is_dir());
}

#[test]
fn prompts_refuse_non_tty_without_yes() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("dots");
    fs::create_dir_all(&home).unwrap();
    hamr(&home, &repo).arg("init").assert().success();

    fs::write(repo.join("home/.x"), "repo\n").unwrap();
    fs::write(home.join(".x"), "local\n").unwrap();

    // Without -y and with stdin not a TTY, --force must fail loudly, not hang.
    hamr(&home, &repo)
        .args(["link", "--force"])
        .assert()
        .failure()
        .stderr(contains("--yes"));
}
