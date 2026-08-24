use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::ctx::Ctx;
use crate::template;

/// Resolve a user-supplied path (possibly relative to the cwd) to an absolute one.
/// Does not touch the filesystem, so it works for paths that don't exist yet.
pub fn absolutize(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path).with_context(|| format!("cannot resolve path {}", path.display()))
}

/// Map an absolute $HOME path into a specific layer root.
///
/// The root is explicit rather than defaulting to `home/`, so every caller has
/// to say which layer it means — the discipline `hamr add --for <tag>` needs.
pub fn home_to_repo(ctx: &Ctx, root: &Path, abs: &Path) -> Result<PathBuf> {
    if abs.starts_with(&ctx.repo) {
        bail!("{} is inside the dotfiles repo", abs.display());
    }
    let Ok(rel) = abs.strip_prefix(&ctx.home) else {
        bail!("{} is not under {}", abs.display(), ctx.home.display());
    };
    if rel.as_os_str().is_empty() {
        bail!("refusing to manage $HOME itself");
    }
    Ok(root.join(rel))
}

/// Map a path inside any layer root back to its $HOME location.
///
/// Roots are tried longest-first so `home.macos/` wins over `home/`. Note that
/// `Path::strip_prefix` compares whole components, so `home.macos` never
/// strips against `home` in the first place — the ordering only matters if a
/// tag name ever makes one root a true component-wise prefix of another.
pub fn repo_to_home(ctx: &Ctx, repo_path: &Path) -> Result<PathBuf> {
    for layer in ctx.overlays.roots_longest_first() {
        let Ok(rel) = repo_path.strip_prefix(&layer.root) else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            bail!(
                "expected a path inside {}, got the directory itself",
                layer.root.display()
            );
        }
        return Ok(ctx.home.join(rel));
    }
    let roots = ctx
        .overlays
        .all()
        .iter()
        .map(|l| l.root.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    bail!("{} is not under {}", repo_path.display(), roots);
}

/// The $HOME path a repo file will actually occupy, with any `.tmpl` suffix
/// removed. This is the key overlay resolution merges on: `home/x.tmpl` and
/// `home.macos/x` have different repo-relative names but compete for the same
/// destination, and keying on anything else lets both of them win.
pub fn repo_to_home_target(ctx: &Ctx, repo_path: &Path) -> Result<PathBuf> {
    let home = repo_to_home(ctx, repo_path)?;
    Ok(if template::is_template(repo_path) {
        template::strip_tmpl(&home)
    } else {
        home
    })
}

/// Is `p` a path hamr would ever produce as a link target?
///
/// Judged purely syntactically, and deliberately *not* by consulting the
/// discovered layer roots: a link left behind by an overlay directory that has
/// since been deleted is still provably ours, and downgrading it to "foreign"
/// would turn a self-healing relink into a conflict needing `--force` exactly
/// when the user is cleaning up.
pub fn is_managed_target(ctx: &Ctx, p: &Path) -> bool {
    let Ok(rel) = p.strip_prefix(&ctx.repo) else {
        return false;
    };
    match rel.components().next() {
        Some(Component::Normal(n)) => {
            let n = n.to_string_lossy();
            // `home.` and not `home` as a prefix test, so `homework` and
            // `home-backup` stay foreign.
            n == ".rendered" || n == "home" || n.starts_with("home.")
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::Overlays;

    fn ctx() -> Ctx {
        Ctx::new("/h".into(), "/h/.dotfiles".into())
    }

    fn overlay_ctx() -> Ctx {
        let mut c = ctx();
        c.overlays = Overlays::for_test(&c.repo, &["linux", "macos"]);
        c
    }

    fn base(c: &Ctx) -> PathBuf {
        c.repo_home()
    }

    #[test]
    fn maps_home_path_into_repo() {
        let c = ctx();
        assert_eq!(
            home_to_repo(&c, &base(&c), Path::new("/h/.config/fish/config.fish")).unwrap(),
            PathBuf::from("/h/.dotfiles/home/.config/fish/config.fish")
        );
        assert_eq!(
            home_to_repo(&c, &base(&c), Path::new("/h/.zshrc")).unwrap(),
            PathBuf::from("/h/.dotfiles/home/.zshrc")
        );
    }

    #[test]
    fn maps_home_path_into_an_overlay_root() {
        let c = overlay_ctx();
        let root = c.overlay_dir("macos");
        assert_eq!(
            home_to_repo(&c, &root, Path::new("/h/.zshrc")).unwrap(),
            PathBuf::from("/h/.dotfiles/home.macos/.zshrc")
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
    fn maps_overlay_path_back_home() {
        let c = overlay_ctx();
        assert_eq!(
            repo_to_home(&c, Path::new("/h/.dotfiles/home.linux/.config/hypr/x.conf")).unwrap(),
            PathBuf::from("/h/.config/hypr/x.conf")
        );
    }

    #[test]
    fn rejects_repo_path_under_no_known_root() {
        let c = overlay_ctx();
        assert!(repo_to_home(&c, Path::new("/h/.dotfiles/home.bsd/.zshrc")).is_err());
        assert!(repo_to_home(&c, Path::new("/h/.dotfiles/README.md")).is_err());
    }

    #[test]
    fn round_trips() {
        let c = ctx();
        let orig = Path::new("/h/.config/kitty/kitty.conf");
        let repo = home_to_repo(&c, &base(&c), orig).unwrap();
        assert_eq!(repo_to_home(&c, &repo).unwrap(), orig);
    }

    /// Base and overlay disagree on the repo-relative name but agree on the
    /// destination — the property overlay merging depends on.
    #[test]
    fn home_target_strips_tmpl_so_overlays_collide_correctly() {
        let c = overlay_ctx();
        let from_base =
            repo_to_home_target(&c, Path::new("/h/.dotfiles/home/.zshrc.tmpl")).unwrap();
        let from_overlay =
            repo_to_home_target(&c, Path::new("/h/.dotfiles/home.macos/.zshrc")).unwrap();
        assert_eq!(from_base, PathBuf::from("/h/.zshrc"));
        assert_eq!(from_base, from_overlay);
    }

    #[test]
    fn rejects_paths_outside_home() {
        let c = ctx();
        assert!(home_to_repo(&c, &base(&c), Path::new("/etc/passwd")).is_err());
    }

    #[test]
    fn rejects_paths_inside_the_repo() {
        let c = ctx();
        assert!(home_to_repo(&c, &base(&c), Path::new("/h/.dotfiles/home/.zshrc")).is_err());
        assert!(home_to_repo(&c, &base(&c), Path::new("/h/.dotfiles")).is_err());
    }

    #[test]
    fn rejects_home_itself() {
        let c = ctx();
        assert!(home_to_repo(&c, &base(&c), Path::new("/h")).is_err());
    }

    #[test]
    fn rejects_repo_home_root() {
        let c = ctx();
        assert!(repo_to_home(&c, Path::new("/h/.dotfiles/home")).is_err());
        assert!(repo_to_home(&c, Path::new("/h/.zshrc")).is_err());
    }

    #[test]
    fn ownership_covers_every_overlay_including_unknown_ones() {
        let c = ctx();
        for p in [
            "/h/.dotfiles/home/.zshrc",
            "/h/.dotfiles/home.linux/.zshrc",
            "/h/.dotfiles/home.some-retired-tag/.zshrc",
            "/h/.dotfiles/.rendered/.zshrc",
        ] {
            assert!(is_managed_target(&c, Path::new(p)), "{p} should be ours");
        }
        for p in [
            "/h/.dotfiles/homework/.zshrc",
            "/h/.dotfiles/home-backup/.zshrc",
            "/h/.dotfiles/README.md",
            "/h/.dotfiles",
            "/h/elsewhere/.zshrc",
        ] {
            assert!(
                !is_managed_target(&c, Path::new(p)),
                "{p} should be foreign"
            );
        }
    }

    /// The whole overlay scheme rests on `starts_with` comparing components,
    /// not characters. Rewriting it as a string prefix test would silently
    /// make `home` match `home.linux`, `homework`, and `home-backup`.
    #[test]
    fn path_prefixes_match_whole_components() {
        let base = Path::new("/r/home");
        assert!(Path::new("/r/home/x").starts_with(base));
        assert!(!Path::new("/r/home.linux/x").starts_with(base));
        assert!(!Path::new("/r/homework/x").starts_with(base));
    }
}
