//! Two-machine round-trip: machine A and machine B share a bare remote; a
//! change made on B reaches A's $HOME via `hamr sync` on both sides.

use std::fs;
use std::path::Path;
use std::process::Command as Proc;

use assert_cmd::Command;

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

fn git(args: &[&str]) {
    let status = Proc::new("git")
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

#[test]
fn sync_round_trips_between_two_machines() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("remote.git");
    let home_a = tmp.path().join("home_a");
    let repo_a = tmp.path().join("repo_a");
    let home_b = tmp.path().join("home_b");
    let repo_b = tmp.path().join("repo_b");
    fs::create_dir_all(&home_a).unwrap();
    fs::create_dir_all(&home_b).unwrap();
    git(&["init", "--bare", remote.to_str().unwrap()]);

    // Machine A: init, add a file, wire up the remote, sync (commits + pushes).
    hamr(&home_a, &repo_a).arg("init").assert().success();
    let file_a = home_a.join(".config/app.conf");
    fs::create_dir_all(file_a.parent().unwrap()).unwrap();
    fs::write(&file_a, "version = 1\n").unwrap();
    hamr(&home_a, &repo_a)
        .arg("add")
        .arg(&file_a)
        .assert()
        .success();

    git(&[
        "-C",
        repo_a.to_str().unwrap(),
        "remote",
        "add",
        "origin",
        remote.to_str().unwrap(),
    ]);
    hamr(&home_a, &repo_a)
        .args(["sync", "-y"])
        .assert()
        .success();
    // First sync has no upstream yet; set it once, as the CLI suggests.
    git(&[
        "-C",
        repo_a.to_str().unwrap(),
        "push",
        "-u",
        "origin",
        "HEAD",
    ]);

    // Machine B: init from the remote; the file appears, linked.
    hamr(&home_b, &repo_b)
        .args(["init", "--remote", remote.to_str().unwrap()])
        .assert()
        .success();
    let file_b = home_b.join(".config/app.conf");
    assert_eq!(fs::read_to_string(&file_b).unwrap(), "version = 1\n");

    // Machine B edits through the symlink and syncs (commit + push).
    fs::write(&file_b, "version = 2\n").unwrap();
    hamr(&home_b, &repo_b)
        .args(["sync", "-y"])
        .assert()
        .success();

    // Machine A syncs and sees B's edit in its own $HOME.
    hamr(&home_a, &repo_a)
        .args(["sync", "-y"])
        .assert()
        .success();
    assert_eq!(fs::read_to_string(&file_a).unwrap(), "version = 2\n");
}
