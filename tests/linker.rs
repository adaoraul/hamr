//! Integration tests for the symlink engine against a fake $HOME in a tempdir.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use hamr::ctx::Ctx;
use hamr::linker::{self, Action, LinkState};

fn test_ctx(tmp: &Path) -> Ctx {
    let home = tmp.join("home");
    let repo = tmp.join("dotfiles");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(repo.join("home")).unwrap();
    Ctx::new(home, repo)
}

fn seed(ctx: &Ctx, rel: &str, content: &str) -> PathBuf {
    let p = ctx.repo_home().join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, content).unwrap();
    p
}

#[test]
fn link_creates_symlinks_and_is_idempotent() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = test_ctx(tmp.path());
    let repo_file = seed(&ctx, ".config/fish/config.fish", "set -x FOO 1\n");

    let code = linker::cmd_link(&ctx, &[], false, false).unwrap();
    assert_eq!(code, 0);

    let home_file = ctx.home.join(".config/fish/config.fish");
    let meta = fs::symlink_metadata(&home_file).unwrap();
    assert!(meta.file_type().is_symlink());
    assert_eq!(fs::read_link(&home_file).unwrap(), repo_file);
    // Parent directories are real directories, not links.
    assert!(
        !fs::symlink_metadata(ctx.home.join(".config"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    // Reading through the link sees the repo content.
    assert_eq!(fs::read_to_string(&home_file).unwrap(), "set -x FOO 1\n");

    // Second run: everything Ok -> Noop.
    let items = linker::scan(&ctx, &[]).unwrap();
    assert!(items.iter().all(|i| matches!(i.state, LinkState::Ok)));
    let planned = linker::plan(items, false);
    assert!(planned.iter().all(|p| p.action == Action::Noop));
}

#[test]
fn conflicts_reported_without_force_and_backed_up_with_force() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = test_ctx(tmp.path());
    seed(&ctx, ".zshrc", "repo version\n");
    fs::write(ctx.home.join(".zshrc"), "local version\n").unwrap();

    // Safe mode: conflict reported, file untouched, exit code 2.
    let code = linker::cmd_link(&ctx, &[], false, false).unwrap();
    assert_eq!(code, 2);
    assert_eq!(
        fs::read_to_string(ctx.home.join(".zshrc")).unwrap(),
        "local version\n"
    );

    // Force: file moves to backups/, link created.
    let code = linker::cmd_link(&ctx, &[], true, false).unwrap();
    assert_eq!(code, 0);
    let meta = fs::symlink_metadata(ctx.home.join(".zshrc")).unwrap();
    assert!(meta.file_type().is_symlink());

    let backup_runs: Vec<_> = fs::read_dir(ctx.backups_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(backup_runs.len(), 1);
    let backed_up = backup_runs[0].join(".zshrc");
    assert_eq!(fs::read_to_string(&backed_up).unwrap(), "local version\n");
}

#[test]
fn stale_managed_links_are_fixed_without_force() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = test_ctx(tmp.path());
    let repo_file = seed(&ctx, ".gitconfig", "[user]\n");
    // Simulate a link left behind after the file moved within the repo.
    symlink(
        ctx.repo_home().join("old-location"),
        ctx.home.join(".gitconfig"),
    )
    .unwrap();

    let items = linker::scan(&ctx, &[]).unwrap();
    assert!(matches!(items[0].state, LinkState::StaleManaged(_)));

    let code = linker::cmd_link(&ctx, &[], false, false).unwrap();
    assert_eq!(code, 0);
    assert_eq!(
        fs::read_link(ctx.home.join(".gitconfig")).unwrap(),
        repo_file
    );
}

#[test]
fn foreign_symlinks_are_conflicts() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = test_ctx(tmp.path());
    seed(&ctx, ".vimrc", "repo\n");
    fs::write(tmp.path().join("elsewhere"), "other\n").unwrap();
    symlink(tmp.path().join("elsewhere"), ctx.home.join(".vimrc")).unwrap();

    let items = linker::scan(&ctx, &[]).unwrap();
    assert!(matches!(items[0].state, LinkState::WrongSymlink(_)));
    let code = linker::cmd_link(&ctx, &[], false, false).unwrap();
    assert_eq!(code, 2);
    // Untouched.
    assert_eq!(
        fs::read_link(ctx.home.join(".vimrc")).unwrap(),
        tmp.path().join("elsewhere")
    );
}

#[test]
fn dry_run_touches_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = test_ctx(tmp.path());
    seed(&ctx, ".config/app/settings.toml", "x = 1\n");
    fs::write(ctx.home.join(".profile"), "old\n").unwrap();
    seed(&ctx, ".profile", "new\n");
    ctx.dry_run = true;

    let code = linker::cmd_link(&ctx, &[], true, false).unwrap();
    assert_eq!(code, 0);
    // No link was created, the conflicting file is unchanged, no backups dir.
    assert!(fs::symlink_metadata(ctx.home.join(".config")).is_err());
    assert_eq!(
        fs::read_to_string(ctx.home.join(".profile")).unwrap(),
        "old\n"
    );
    assert!(!ctx.backups_dir().exists());
}

#[test]
fn unlink_removes_links_but_keeps_repo_files() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = test_ctx(tmp.path());
    let repo_file = seed(&ctx, ".bashrc", "alias ll='ls -l'\n");
    linker::cmd_link(&ctx, &[], false, false).unwrap();
    assert!(fs::symlink_metadata(ctx.home.join(".bashrc")).is_ok());

    linker::cmd_unlink(&ctx, &[]).unwrap();
    assert!(fs::symlink_metadata(ctx.home.join(".bashrc")).is_err());
    assert!(repo_file.is_file());
}

#[test]
fn plan_decision_table() {
    let item = |state: LinkState| linker::LinkItem {
        repo_path: PathBuf::from("/r/home/.x"),
        home_path: PathBuf::from("/h/.x"),
        link_target: PathBuf::from("/r/home/.x"),
        state,
        render: None,
        tag: None,
        shadowed: vec![],
    };
    let states = [
        (LinkState::Ok, Action::Noop, Action::Noop),
        (LinkState::Missing, Action::CreateLink, Action::CreateLink),
        (
            LinkState::StaleManaged(PathBuf::from("/r/home/.old")),
            Action::RelinkStale,
            Action::RelinkStale,
        ),
        (
            LinkState::WrongSymlink(PathBuf::from("/elsewhere")),
            Action::ReportConflict,
            Action::BackupThenLink,
        ),
        (
            LinkState::ConflictFile,
            Action::ReportConflict,
            Action::BackupThenLink,
        ),
        (
            LinkState::ConflictDir,
            Action::ReportConflict,
            Action::BackupThenLink,
        ),
    ];
    for (state, no_force, with_force) in states {
        let p = linker::plan(vec![item(state.clone())], false);
        assert_eq!(p[0].action, no_force, "state {state:?} without force");
        let p = linker::plan(vec![item(state)], true);
        assert_eq!(p[0].action, with_force, "with force");
    }
}
