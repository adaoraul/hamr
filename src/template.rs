//! Template rendering: `*.tmpl` files under home/ carry `{{key}}` placeholders
//! filled from the repo's gitignored `hamr.vars`, rendered into the gitignored
//! `.rendered/` tree that $HOME symlinks point at.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::ctx::Ctx;

pub const TMPL_EXT: &str = "tmpl";

pub fn is_template(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == TMPL_EXT)
}

/// `home/.config/git/config.tmpl` -> `home/.config/git/config`
pub fn strip_tmpl(path: &Path) -> PathBuf {
    path.with_extension("")
}

/// Where a template's rendered output lives: `.rendered/<$HOME-relative path>`.
///
/// Keyed on the destination, not the repo path, so a template in the base and
/// one in an overlay that serve the same $HOME path render to the same file.
/// Only the winning candidate ever becomes a link item, so only the winner
/// writes it — the collision is by construction, not a race.
pub fn rendered_path(ctx: &Ctx, home_path: &Path) -> Result<PathBuf> {
    let rel = home_path.strip_prefix(&ctx.home).with_context(|| {
        format!(
            "{} is not under {}",
            home_path.display(),
            ctx.home.display()
        )
    })?;
    Ok(ctx.rendered_dir().join(rel))
}

fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Substitute `{{key}}` placeholders. Unknown keys are left in place and
/// reported; anything that isn't a well-formed placeholder passes through
/// untouched (so `#{...}`, `${...}` and stray braces in configs are safe).
pub fn render(src: &str, vars: &BTreeMap<String, String>) -> (String, Vec<String>) {
    let mut out = String::with_capacity(src.len());
    let mut missing = BTreeSet::new();
    let mut rest = src;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        if let Some(j) = after.find("}}") {
            let key = after[..j].trim();
            if valid_key(key) {
                match vars.get(key) {
                    Some(v) => out.push_str(v),
                    None => {
                        missing.insert(key.to_string());
                        out.push_str(&rest[i..i + 2 + j + 2]);
                    }
                }
                rest = &after[j + 2..];
                continue;
            }
        }
        out.push_str("{{");
        rest = after;
    }
    out.push_str(rest);
    (out, missing.into_iter().collect())
}

/// Reserved prefix for values hamr supplies itself. `valid_key` forbids dots,
/// so a prefix is the only way to carve out a namespace.
pub const BUILTIN_PREFIX: &str = "hamr_";

/// Parse a vars file: `key = "value"` per line, `#` comments, quotes optional.
/// `src` names the file in error messages.
pub fn parse_vars(content: &str, src: &str) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for (n, raw) in content.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            bail!("{src} line {}: expected `key = \"value\"`", n + 1);
        };
        let k = k.trim();
        if !valid_key(k) {
            bail!("{src} line {}: invalid key {k:?}", n + 1);
        }
        let v = v.trim();
        let v = v
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(v);
        map.insert(k.to_string(), v.to_string());
    }
    Ok(map)
}

/// Same, but refusing the reserved namespace. Rejecting loudly beats letting
/// the built-in silently win at merge time, which would be unexplainable.
pub fn parse_user_vars(content: &str, src: &str) -> Result<BTreeMap<String, String>> {
    let map = parse_vars(content, src)?;
    if let Some(k) = map.keys().find(|k| k.starts_with(BUILTIN_PREFIX)) {
        bail!("{src}: {k:?} is reserved — keys starting with `{BUILTIN_PREFIX}` are set by hamr");
    }
    Ok(map)
}

/// Values hamr always provides. Always present, so they can never show up as
/// a missing var and never reach the interactive prompt.
pub fn builtin_vars(ctx: &Ctx) -> BTreeMap<String, String> {
    let f = &ctx.facts;
    let tags = ctx
        .overlays
        .tags()
        .iter()
        .map(|t| t.name.clone())
        .collect::<Vec<_>>()
        .join(" ");
    [
        ("hamr_os", f.os.clone()),
        // Falls back to the OS so `{{hamr_distro}}` is never empty on a system
        // without /etc/os-release.
        (
            "hamr_distro",
            f.distro_id.clone().unwrap_or_else(|| f.os.clone()),
        ),
        ("hamr_distro_like", f.distro_like.join(" ")),
        ("hamr_hostname", f.hostname.clone().unwrap_or_default()),
        ("hamr_arch", f.arch.clone()),
        ("hamr_home", ctx.home.display().to_string()),
        ("hamr_repo", ctx.repo.display().to_string()),
        ("hamr_tags", tags),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect()
}

/// Which layer supplied a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VarOrigin {
    File(PathBuf),
    Builtin,
}

/// The merged variables plus enough provenance to explain them.
#[derive(Debug, Clone, Default)]
pub struct VarSet {
    pub vars: BTreeMap<String, String>,
    pub origin: BTreeMap<String, VarOrigin>,
    /// Files that existed, in load order, with how many keys each defined.
    pub loaded: Vec<(PathBuf, usize)>,
}

/// Load and merge every var layer, least specific first. A missing file is
/// fine — most repos have only some of them.
pub fn load_var_set(ctx: &Ctx) -> Result<VarSet> {
    let mut set = VarSet::default();
    for path in ctx.var_files() {
        let content = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let label = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let map = parse_user_vars(&content, &label)?;
        set.loaded.push((path.clone(), map.len()));
        for (k, v) in map {
            set.origin.insert(k.clone(), VarOrigin::File(path.clone()));
            set.vars.insert(k, v);
        }
    }
    // Built-ins land last and cannot be shadowed; `parse_user_vars` already
    // refused any file that tried.
    for (k, v) in builtin_vars(ctx) {
        set.origin.insert(k.clone(), VarOrigin::Builtin);
        set.vars.insert(k, v);
    }
    Ok(set)
}

/// The merged values alone. Keeping this signature means the scan needs no
/// changes for layered vars; only the reporting commands want the provenance.
pub fn load_vars(ctx: &Ctx) -> Result<BTreeMap<String, String>> {
    Ok(load_var_set(ctx)?.vars)
}

/// Append newly-collected values, creating the file (with a header) if needed.
pub fn append_vars(ctx: &Ctx, new: &BTreeMap<String, String>) -> Result<()> {
    let path = ctx.vars_file();
    let mut content = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            "# values for {{placeholders}} in *.tmpl files — keep out of git\n".into()
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    for (k, v) in new {
        content.push_str(&format!("{k} = \"{v}\"\n"));
    }
    fs::write(&path, content).with_context(|| format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn substitutes_known_keys() {
        let (out, missing) = render(
            "name = {{name}}, mail = {{ email }}",
            &vars(&[("name", "Ada"), ("email", "a@b.c")]),
        );
        assert_eq!(out, "name = Ada, mail = a@b.c");
        assert!(missing.is_empty());
    }

    #[test]
    fn reports_missing_keys_and_keeps_placeholder() {
        let (out, missing) = render("hi {{who}}", &vars(&[]));
        assert_eq!(out, "hi {{who}}");
        assert_eq!(missing, vec!["who".to_string()]);
    }

    #[test]
    fn leaves_non_placeholder_braces_alone() {
        let src = "fg=#{@ctp_accent} ${HOME} {{not a key}} {{";
        let (out, missing) = render(src, &vars(&[]));
        assert_eq!(out, src);
        assert!(missing.is_empty());
    }

    #[test]
    fn parses_vars_with_and_without_quotes() {
        let m = parse_vars("# comment\nname = \"Ada L\"\ncity = turin\n\n", "hamr.vars").unwrap();
        assert_eq!(m["name"], "Ada L");
        assert_eq!(m["city"], "turin");
    }

    #[test]
    fn rejects_malformed_vars() {
        assert!(parse_vars("no equals sign", "hamr.vars").is_err());
        assert!(parse_vars("bad key = \"x\"", "hamr.vars").is_err());
    }

    /// Errors have to name the file they came from now that several are read.
    #[test]
    fn parse_errors_name_their_source() {
        let err = parse_vars("oops", "vars/macos.vars")
            .unwrap_err()
            .to_string();
        assert!(err.contains("vars/macos.vars line 1"), "got {err:?}");
    }

    #[test]
    fn user_files_cannot_define_builtin_keys() {
        let err = parse_user_vars("hamr_os = \"plan9\"\n", "hamr.vars")
            .unwrap_err()
            .to_string();
        assert!(err.contains("reserved"), "got {err:?}");
        assert!(parse_user_vars("normal = \"x\"\n", "hamr.vars").is_ok());
    }

    #[test]
    fn template_detection_and_stripping() {
        assert!(is_template(Path::new("/r/home/.config/git/config.tmpl")));
        assert!(!is_template(Path::new("/r/home/.zshrc")));
        assert_eq!(
            strip_tmpl(Path::new("/r/home/.gitconfig.tmpl")),
            PathBuf::from("/r/home/.gitconfig")
        );
    }
}
