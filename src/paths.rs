use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::ctx::Ctx;

/// Resolve a user-supplied path (possibly relative to the cwd) to an absolute one.
/// Does not touch the filesystem, so it works for paths that don't exist yet.
pub fn absolutize(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path).with_context(|| format!("cannot resolve path {}", path.display()))
}

/// Map an absolute $HOME path to its location under the repo's home/ tree.
pub fn home_to_repo(ctx: &Ctx, abs: &Path) -> Result<PathBuf> {
    if abs.starts_with(&ctx.repo) {
        bail!("{} is inside the dotfiles repo", abs.display());
    }
    let Ok(rel) = abs.strip_prefix(&ctx.home) else {
        bail!("{} is not under {}", abs.display(), ctx.home.display());
    };
    if rel.as_os_str().is_empty() {
        bail!("refusing to manage $HOME itself");
    }
    Ok(ctx.repo_home().join(rel))
}

/// Map a path inside the repo's home/ tree back to its $HOME location.
pub fn repo_to_home(ctx: &Ctx, repo_path: &Path) -> Result<PathBuf> {
    let Ok(rel) = repo_path.strip_prefix(ctx.repo_home()) else {
        bail!(
            "{} is not under {}",
            repo_path.display(),
            ctx.repo_home().display()
        );
    };
    if rel.as_os_str().is_empty() {
        bail!(
            "expected a path inside {}, got the directory itself",
            ctx.repo_home().display()
        );
    }
    Ok(ctx.home.join(rel))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Ctx {
        Ctx {
            home: "/h".into(),
            repo: "/h/.dotfiles".into(),
            dry_run: false,
            assume_yes: true,
        }
    }

    #[test]
    fn maps_home_path_into_repo() {
        let c = ctx();
        assert_eq!(
            home_to_repo(&c, Path::new("/h/.config/fish/config.fish")).unwrap(),
            PathBuf::from("/h/.dotfiles/home/.config/fish/config.fish")
        );
        assert_eq!(
            home_to_repo(&c, Path::new("/h/.zshrc")).unwrap(),
            PathBuf::from("/h/.dotfiles/home/.zshrc")
        );
    }

    #[test]
    fn maps_repo_path_back_home() {
        let c = ctx();
        assert_eq!(
            repo_to_home(&c, Path::new("/h/.dotfiles/home/.config/nvim/init.lua")).unwrap(),
            PathBuf::from("/h/.config/nvim/init.lua")
        );
    }

    #[test]
    fn round_trips() {
        let c = ctx();
        let orig = Path::new("/h/.config/kitty/kitty.conf");
        let repo = home_to_repo(&c, orig).unwrap();
        assert_eq!(repo_to_home(&c, &repo).unwrap(), orig);
    }

    #[test]
    fn rejects_paths_outside_home() {
        assert!(home_to_repo(&ctx(), Path::new("/etc/passwd")).is_err());
    }

    #[test]
    fn rejects_paths_inside_the_repo() {
        assert!(home_to_repo(&ctx(), Path::new("/h/.dotfiles/home/.zshrc")).is_err());
        assert!(home_to_repo(&ctx(), Path::new("/h/.dotfiles")).is_err());
    }

    #[test]
    fn rejects_home_itself() {
        assert!(home_to_repo(&ctx(), Path::new("/h")).is_err());
    }

    #[test]
    fn rejects_repo_home_root() {
        assert!(repo_to_home(&ctx(), Path::new("/h/.dotfiles/home")).is_err());
        assert!(repo_to_home(&ctx(), Path::new("/h/.zshrc")).is_err());
    }
}
