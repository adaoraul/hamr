//! Overlay resolution: `home.<tag>/` layered over the shared `home/` base.

use std::fs;
use std::path::Path;

use assert_cmd::Command;
use predicates::prelude::*;
use predicates::str::contains;

/// Tags are pinned through $HAMR_PROFILE so each test describes a machine
/// rather than the host it runs on — macOS overlays are exercised from Linux
/// CI, and nothing here depends on /etc/os-release or the real hostname.
fn hamr(home: &Path, repo: &Path, profile: &str) -> Command {
    let mut cmd = Command::cargo_bin("hamr").unwrap();
    cmd.env("HOME", home)
        .env_remove("HAMR_REPO")
        .env("HAMR_PROFILE", profile)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .arg("--repo")
        .arg(repo)
        .arg("-y");
    cmd
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// A fresh repo plus an empty $HOME, with `profile` active.
fn setup(profile: &str) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("dots");
    fs::create_dir_all(&home).unwrap();
    hamr(&home, &repo, profile).arg("init").assert().success();
    (tmp, home, repo)
}

#[test]
fn overlay_file_wins_over_the_base() {
    let (_tmp, home, repo) = setup("macos");
    write(&repo.join("home/.zshrc"), "base\n");
    write(&repo.join("home.macos/.zshrc"), "mac\n");
    write(&repo.join("home/.shared"), "shared\n");

    hamr(&home, &repo, "macos").arg("link").assert().success();

    assert_eq!(fs::read_to_string(home.join(".zshrc")).unwrap(), "mac\n");
    assert_eq!(
        fs::read_link(home.join(".zshrc")).unwrap(),
        repo.join("home.macos/.zshrc")
    );
    // The base still supplies everything the overlay doesn't override.
    assert_eq!(
        fs::read_to_string(home.join(".shared")).unwrap(),
        "shared\n"
    );
}

#[test]
fn later_tags_outrank_earlier_ones() {
    let (_tmp, home, repo) = setup("linux,arch");
    write(&repo.join("home/.conf"), "base\n");
    write(&repo.join("home.linux/.conf"), "linux\n");
    write(&repo.join("home.arch/.conf"), "arch\n");

    hamr(&home, &repo, "linux,arch")
        .arg("link")
        .assert()
        .success();

    assert_eq!(fs::read_to_string(home.join(".conf")).unwrap(), "arch\n");
}

#[test]
fn an_inactive_overlay_contributes_nothing() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home/.shared"), "shared\n");
    write(&repo.join("home.macos/.mac-only"), "mac\n");

    hamr(&home, &repo, "linux").arg("link").assert().success();

    assert!(home.join(".shared").exists());
    assert!(!home.join(".mac-only").exists());
}

/// An active tag with no directory is the normal case — almost nobody creates
/// a `home.<hostname>/`. It must not trip the "is the repo initialized?" bail.
#[test]
fn an_active_tag_without_a_directory_is_fine() {
    let (_tmp, home, repo) = setup("linux,arch,some-host");
    write(&repo.join("home/.conf"), "base\n");

    hamr(&home, &repo, "linux,arch,some-host")
        .arg("link")
        .assert()
        .success();

    assert_eq!(fs::read_to_string(home.join(".conf")).unwrap(), "base\n");
}

/// Two files in one layer claiming the same destination have no principled
/// winner. Before overlays the `.tmpl` quietly won on walk order.
#[test]
fn equally_specific_providers_are_an_error() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home/.zshrc"), "plain\n");
    write(&repo.join("home/.zshrc.tmpl"), "template\n");

    hamr(&home, &repo, "linux")
        .arg("link")
        .assert()
        .failure()
        .stderr(contains("provided twice at the same precedence"));
}

/// Promoting a file into an overlay (or dropping back to the base) points the
/// link at a different repo file. That is provably ours, so it self-heals
/// rather than becoming a conflict that demands --force.
#[test]
fn changing_the_winner_relinks_without_force() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home/.conf"), "base\n");
    hamr(&home, &repo, "linux").arg("link").assert().success();
    assert_eq!(
        fs::read_link(home.join(".conf")).unwrap(),
        repo.join("home/.conf")
    );

    write(&repo.join("home.linux/.conf"), "linux\n");
    hamr(&home, &repo, "linux")
        .arg("link")
        .assert()
        .success()
        .stdout(contains("relink"));

    assert_eq!(
        fs::read_link(home.join(".conf")).unwrap(),
        repo.join("home.linux/.conf")
    );
    assert_eq!(fs::read_to_string(home.join(".conf")).unwrap(), "linux\n");
}

/// Templates render to a path keyed on the $HOME destination, so a plain
/// overlay file and a base template compete for one rendered output — and the
/// now-unreferenced render must be cleaned up even though its .tmpl still
/// exists in the repo.
#[test]
fn overlay_can_shadow_a_template_and_its_render_is_pruned() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home/.conf.tmpl"), "value = {{v}}\n");
    fs::write(repo.join("hamr.vars"), "v = \"from-template\"\n").unwrap();

    hamr(&home, &repo, "linux").arg("link").assert().success();
    let rendered = repo.join(".rendered/.conf");
    assert!(rendered.is_file());
    assert_eq!(
        fs::read_to_string(home.join(".conf")).unwrap(),
        "value = from-template\n"
    );

    // A plain overlay file now serves ~/.conf; the template is shadowed.
    write(&repo.join("home.linux/.conf"), "plain\n");
    hamr(&home, &repo, "linux").arg("link").assert().success();

    assert_eq!(fs::read_to_string(home.join(".conf")).unwrap(), "plain\n");
    assert!(
        !rendered.exists(),
        "shadowed render should not linger in .rendered/"
    );
}

/// Narrowing must not take the rendered-file cleanup down with it.
#[test]
fn linking_one_path_keeps_other_renders() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home/.one.tmpl"), "a = {{v}}\n");
    write(&repo.join("home/.two.tmpl"), "b = {{v}}\n");
    fs::write(repo.join("hamr.vars"), "v = \"x\"\n").unwrap();
    hamr(&home, &repo, "linux").arg("link").assert().success();
    assert!(repo.join(".rendered/.two").is_file());

    hamr(&home, &repo, "linux")
        .arg("link")
        .arg(home.join(".one"))
        .assert()
        .success();

    assert!(
        repo.join(".rendered/.two").is_file(),
        "a narrowed link must not prune unrelated renders"
    );
}

#[test]
fn status_and_unlink_reach_overlay_files() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home.linux/.only-linux"), "x\n");
    hamr(&home, &repo, "linux").arg("link").assert().success();
    assert!(home.join(".only-linux").exists());

    hamr(&home, &repo, "linux")
        .arg("status")
        .assert()
        .stdout(contains("1 managed, 1 ok"));

    hamr(&home, &repo, "linux").arg("unlink").assert().success();
    assert!(!home.join(".only-linux").exists());
    // The repo copy is untouched.
    assert!(repo.join("home.linux/.only-linux").is_file());
}

#[test]
fn add_for_an_inactive_tag_is_refused_and_leaves_the_file_alone() {
    let (_tmp, home, repo) = setup("linux");
    let live = home.join(".conf");
    fs::write(&live, "mine\n").unwrap();

    hamr(&home, &repo, "linux")
        .arg("add")
        .arg(&live)
        .arg("--for")
        .arg("macos")
        .assert()
        .failure()
        .stderr(contains("not active on this machine"));

    // The whole point: the file is still there, still a real file.
    assert_eq!(fs::read_to_string(&live).unwrap(), "mine\n");
    assert!(
        !fs::symlink_metadata(&live)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn add_for_an_active_tag_lands_in_the_overlay() {
    let (_tmp, home, repo) = setup("linux");
    let live = home.join(".conf");
    fs::write(&live, "mine\n").unwrap();

    hamr(&home, &repo, "linux")
        .arg("add")
        .arg(&live)
        .arg("--for")
        .arg("linux")
        .assert()
        .success();

    assert_eq!(
        fs::read_to_string(repo.join("home.linux/.conf")).unwrap(),
        "mine\n"
    );
    assert_eq!(fs::read_link(&live).unwrap(), repo.join("home.linux/.conf"));
}

/// The natural way to specialize a shared file: it is already a managed link,
/// so `--for` copies the winning content into the overlay instead of skipping.
#[test]
fn add_for_specializes_an_already_managed_file() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home/.conf"), "shared\n");
    hamr(&home, &repo, "linux").arg("link").assert().success();

    hamr(&home, &repo, "linux")
        .arg("add")
        .arg(home.join(".conf"))
        .arg("--for")
        .arg("linux")
        .assert()
        .success();

    assert_eq!(
        fs::read_to_string(repo.join("home.linux/.conf")).unwrap(),
        "shared\n"
    );
    // The base copy stays put for machines where the overlay is inactive.
    assert_eq!(
        fs::read_to_string(repo.join("home/.conf")).unwrap(),
        "shared\n"
    );
    assert_eq!(
        fs::read_link(home.join(".conf")).unwrap(),
        repo.join("home.linux/.conf")
    );
}

/// Restoring has to clear every active layer, or the shadowed copy re-links on
/// the next run and the restored file becomes a conflict.
#[test]
fn restore_removes_shadowed_copies_too() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home/.conf"), "base\n");
    write(&repo.join("home.linux/.conf"), "linux\n");
    hamr(&home, &repo, "linux").arg("link").assert().success();

    hamr(&home, &repo, "linux")
        .arg("restore")
        .arg(home.join(".conf"))
        .assert()
        .success();

    assert!(!repo.join("home.linux/.conf").exists());
    assert!(!repo.join("home/.conf").exists());
    assert_eq!(fs::read_to_string(home.join(".conf")).unwrap(), "linux\n");

    // And it stays restored.
    hamr(&home, &repo, "linux").arg("link").assert().success();
    assert!(
        !fs::symlink_metadata(home.join(".conf"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

/// Deactivating a tag used to be a silent no-op: the overlay stays in the
/// working tree on every machine, so its links keep resolving and nothing
/// could remove them.
#[test]
fn deactivating_a_tag_orphans_its_links() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home.linux/.only-linux"), "x\n");
    hamr(&home, &repo, "linux").arg("link").assert().success();
    assert!(home.join(".only-linux").exists());

    // Same repo, different machine.
    hamr(&home, &repo, "macos")
        .arg("link")
        .assert()
        .code(2)
        .stdout(contains("orphaned link").and(contains("home.linux/")));
    assert!(home.join(".only-linux").exists(), "reported, not removed");

    hamr(&home, &repo, "macos")
        .arg("link")
        .arg("--prune")
        .assert()
        .success();
    assert!(!home.join(".only-linux").exists());
    // The repo copy is never touched — the other machine still needs it.
    assert!(repo.join("home.linux/.only-linux").is_file());
}

#[test]
fn a_file_deleted_from_the_repo_is_orphaned() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home/.gone"), "x\n");
    write(&repo.join("home/.stays"), "y\n");
    hamr(&home, &repo, "linux").arg("link").assert().success();

    fs::remove_file(repo.join("home/.gone")).unwrap();
    hamr(&home, &repo, "linux")
        .arg("link")
        .arg("--prune")
        .assert()
        .success();

    assert!(!home.join(".gone").exists());
    assert!(home.join(".stays").exists());
}

/// The one thing pruning must never do.
#[test]
fn prune_never_deletes_a_real_file() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home.macos/.conf"), "mac\n");
    // A real file sits exactly where the inactive overlay would link.
    fs::write(home.join(".conf"), "precious\n").unwrap();

    hamr(&home, &repo, "linux")
        .arg("link")
        .arg("--prune")
        .assert()
        .success();

    assert_eq!(
        fs::read_to_string(home.join(".conf")).unwrap(),
        "precious\n"
    );
    assert!(
        !fs::symlink_metadata(home.join(".conf"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

/// A foreign symlink at a candidate path is not ours to remove either.
#[test]
fn prune_never_touches_a_foreign_symlink() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home.macos/.conf"), "mac\n");
    let elsewhere = home.join("elsewhere.txt");
    fs::write(&elsewhere, "other\n").unwrap();
    std::os::unix::fs::symlink(&elsewhere, home.join(".conf")).unwrap();

    hamr(&home, &repo, "linux")
        .arg("link")
        .arg("--prune")
        .assert()
        .success();

    assert_eq!(fs::read_link(home.join(".conf")).unwrap(), elsewhere);
}

#[test]
fn unlink_reaches_orphans_from_inactive_overlays() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home.linux/.only-linux"), "x\n");
    hamr(&home, &repo, "linux").arg("link").assert().success();

    // Nothing in the macos profile's active set claims this path, so plain
    // `unlink` has to reach it or it can never be cleaned up.
    hamr(&home, &repo, "macos").arg("unlink").assert().success();
    assert!(!home.join(".only-linux").exists());
}

#[test]
fn status_reports_orphans_and_exits_2() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home.linux/.only-linux"), "x\n");
    hamr(&home, &repo, "linux").arg("link").assert().success();

    hamr(&home, &repo, "macos")
        .arg("status")
        .assert()
        .code(2)
        .stdout(contains("orphaned link"));
}

#[test]
fn profile_reports_inactive_overlays() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home.darwin/.oops"), "x\n");
    write(&repo.join("home.linux/.fine"), "y\n");

    hamr(&home, &repo, "linux")
        .arg("profile")
        .assert()
        .success()
        .stdout(contains("home.darwin/").and(contains("INACTIVE")));
}

#[test]
fn per_tag_vars_layer_under_the_local_file() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home/.conf.tmpl"), "copy={{clip}} who={{who}}\n");
    write(&repo.join("vars/defaults.vars"), "who = \"shared\"\n");
    write(&repo.join("vars/linux.vars"), "clip = \"wl-copy\"\n");

    hamr(&home, &repo, "linux").arg("link").assert().success();
    assert_eq!(
        fs::read_to_string(home.join(".conf")).unwrap(),
        "copy=wl-copy who=shared\n"
    );

    // The gitignored local file has the last word.
    fs::write(repo.join("hamr.vars"), "who = \"local\"\n").unwrap();
    hamr(&home, &repo, "linux").arg("link").assert().success();
    assert_eq!(
        fs::read_to_string(home.join(".conf")).unwrap(),
        "copy=wl-copy who=local\n"
    );
}

#[test]
fn builtin_vars_are_reserved() {
    let (_tmp, home, repo) = setup("linux");
    write(&repo.join("home/.conf.tmpl"), "arch={{hamr_arch}}\n");
    hamr(&home, &repo, "linux").arg("link").assert().success();
    assert!(
        fs::read_to_string(home.join(".conf"))
            .unwrap()
            .starts_with("arch=")
    );

    fs::write(repo.join("hamr.vars"), "hamr_arch = \"pdp11\"\n").unwrap();
    hamr(&home, &repo, "linux")
        .arg("link")
        .assert()
        .failure()
        .stderr(contains("reserved"));
}
