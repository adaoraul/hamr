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

/// Where a template's rendered output lives: `.rendered/<rel path minus .tmpl>`.
pub fn rendered_path(ctx: &Ctx, repo_tmpl: &Path) -> Result<PathBuf> {
    let rel = strip_tmpl(repo_tmpl);
    let rel = rel.strip_prefix(ctx.repo_home()).with_context(|| {
        format!(
            "{} is not under {}",
            repo_tmpl.display(),
            ctx.repo_home().display()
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

/// Parse `hamr.vars`: `key = "value"` per line, `#` comments, quotes optional.
pub fn parse_vars(content: &str) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for (n, raw) in content.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            bail!("hamr.vars line {}: expected `key = \"value\"`", n + 1);
        };
        let k = k.trim();
        if !valid_key(k) {
            bail!("hamr.vars line {}: invalid key {k:?}", n + 1);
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

/// Missing vars file is fine (no templates may be in use, or first run).
pub fn load_vars(ctx: &Ctx) -> Result<BTreeMap<String, String>> {
    match fs::read_to_string(ctx.vars_file()) {
        Ok(s) => parse_vars(&s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", ctx.vars_file().display())),
    }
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
        let m = parse_vars("# comment\nname = \"Ada L\"\ncity = turin\n\n").unwrap();
        assert_eq!(m["name"], "Ada L");
        assert_eq!(m["city"], "turin");
    }

    #[test]
    fn rejects_malformed_vars() {
        assert!(parse_vars("no equals sign").is_err());
        assert!(parse_vars("bad key = \"x\"").is_err());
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
