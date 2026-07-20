//! add / restore round-trips against a fake $HOME (no git repo — both commands
//! degrade gracefully when the repo isn't git-initialized).

use std::fs;
use std::path::Path;

use hamr::ctx::Ctx;
use hamr::linker;

fn test_ctx(tmp: &Path) -> Ctx {
    let home = tmp.join("home");
    let repo = tmp.join("dotfiles");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(repo.join("home")).unwrap();
    Ctx {
        home,
        repo,
        dry_run: false,
        assume_yes: true,
    }
}

#[test]
fn add_moves_file_into_repo_and_links_back() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = test_ctx(tmp.path());
    let orig = ctx.home.join(".config/kitty/kitty.conf");
    fs::create_dir_all(orig.parent().unwrap()).unwrap();
    fs::write(&orig, "font_size 12\n").unwrap();

    linker::cmd_add(&ctx, std::slice::from_ref(&orig)).unwrap();

    let repo_file = ctx.repo_home().join(".config/kitty/kitty.conf");
    assert!(repo_file.is_file());
    assert!(
        fs::symlink_metadata(&orig)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_link(&orig).unwrap(), repo_file);
    assert_eq!(fs::read_to_string(&orig).unwrap(), "font_size 12\n");
}

#[test]
fn add_directory_links_each_file() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = test_ctx(tmp.path());
    let dir = ctx.home.join(".config/fish");
    fs::create_dir_all(dir.join("functions")).unwrap();
    fs::write(dir.join("config.fish"), "a\n").unwrap();
    fs::write(dir.join("functions/greet.fish"), "b\n").unwrap();

    linker::cmd_add(&ctx, std::slice::from_ref(&dir)).unwrap();

    // The home dir is a real directory containing file-level links.
    assert!(!fs::symlink_metadata(&dir).unwrap().file_type().is_symlink());
    assert!(
        fs::symlink_metadata(dir.join("config.fish"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::symlink_metadata(dir.join("functions/greet.fish"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn add_is_idempotent_and_rejects_foreign_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = test_ctx(tmp.path());
    let orig = ctx.home.join(".npmrc");
    fs::write(&orig, "x\n").unwrap();
    linker::cmd_add(&ctx, std::slice::from_ref(&orig)).unwrap();
    // Adding again is a no-op, not an error.
    linker::cmd_add(&ctx, std::slice::from_ref(&orig)).unwrap();

    let foreign = ctx.home.join(".foreign");
    std::os::unix::fs::symlink(tmp.path().join("elsewhere"), &foreign).unwrap();
    assert!(linker::cmd_add(&ctx, &[foreign]).is_err());
}

#[test]
fn restore_round_trips_a_managed_file() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = test_ctx(tmp.path());
    let orig = ctx.home.join(".config/nvim/init.lua");
    fs::create_dir_all(orig.parent().unwrap()).unwrap();
    fs::write(&orig, "vim.o.number = true\n").unwrap();

    linker::cmd_add(&ctx, std::slice::from_ref(&orig)).unwrap();
    linker::cmd_restore(&ctx, std::slice::from_ref(&orig)).unwrap();

    // Back to a regular file with the same content; gone from the repo.
    let meta = fs::symlink_metadata(&orig).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!(fs::read_to_string(&orig).unwrap(), "vim.o.number = true\n");
    assert!(!ctx.repo_home().join(".config/nvim/init.lua").exists());
    // Emptied directories inside the repo are pruned.
    assert!(!ctx.repo_home().join(".config/nvim").exists());
}

#[test]
fn restore_accepts_repo_side_paths_too() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = test_ctx(tmp.path());
    let orig = ctx.home.join(".wgetrc");
    fs::write(&orig, "quota = 10m\n").unwrap();
    linker::cmd_add(&ctx, std::slice::from_ref(&orig)).unwrap();

    let repo_side = ctx.repo_home().join(".wgetrc");
    linker::cmd_restore(&ctx, std::slice::from_ref(&repo_side)).unwrap();
    assert!(fs::symlink_metadata(&orig).unwrap().file_type().is_file());
    assert!(!repo_side.exists());
}
