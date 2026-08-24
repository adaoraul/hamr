//! Machine tags and the `home[.tag]/` overlay chain.
//!
//! A tag names one facet of this machine — its OS, distro family, distro,
//! a user-pinned label, or its hostname. Each active tag may have a
//! `<repo>/home.<tag>/` directory whose files override the shared `home/`
//! base. Tags are ordered least → most specific, and that order *is*
//! precedence, so a winner is always well-defined.
//!
//! Nothing here is committed: the tag set is derived from the machine (or
//! pinned in the gitignored `hamr.profile`), because one repo serves many
//! machines.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Result, bail};

/// Where a tag came from. Listed least → most specific.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TagSource {
    Os,
    DistroLike,
    DistroId,
    Custom,
    Hostname,
}

impl TagSource {
    pub fn label(self) -> &'static str {
        match self {
            TagSource::Os => "os",
            TagSource::DistroLike => "distro family",
            TagSource::DistroId => "distro",
            TagSource::Custom => "custom",
            TagSource::Hostname => "hostname",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    /// Precedence; higher wins. Equal ranks are legal only among
    /// `DistroLike` tags, which have no author-chosen order.
    pub rank: usize,
    pub source: TagSource,
}

/// What we could learn about this machine. Kept separate from tag resolution
/// so the resolution logic stays pure and testable on any CI runner.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostFacts {
    pub os: String,
    pub distro_id: Option<String>,
    pub distro_like: Vec<String>,
    pub hostname: Option<String>,
    pub arch: String,
}

/// Everything that feeds tag resolution. `replace` short-circuits detection
/// entirely; the two append channels never discard it.
#[derive(Debug, Clone, Default)]
pub struct TagInputs {
    pub facts: HostFacts,
    /// `--profile` / `$HAMR_PROFILE`: use exactly these instead of detecting.
    pub replace: Option<Vec<String>>,
    /// `hamr.profile`, appended to whatever was detected.
    pub file_tags: Vec<String>,
    /// `--tag`, appended last.
    pub cli_tags: Vec<String>,
}

/// Lowercase and squeeze `raw` into `[a-z0-9_-]`. Returns `None` when nothing
/// usable is left — an empty tag would produce the directory `home.`.
pub fn normalize_tag(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    for c in raw.trim().chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    (!out.is_empty()).then_some(out)
}

/// A hostname is often an FQDN or mDNS name (`box.lan`,
/// `MacBook-Pro-de-Adao.local`). Keep only the first label: the suffix flips
/// with the network, and a literal dot in the tag would both make
/// `hamr.<tag>.vars` ambiguous and, for `.local`, collide with the very common
/// `*.local` gitignore pattern.
pub fn normalize_hostname(raw: &str) -> Option<String> {
    normalize_tag(raw.split('.').next().unwrap_or(""))
}

/// User-supplied tags are validated rather than rewritten, so a typo surfaces
/// instead of silently becoming a different tag.
pub fn validate_user_tag(raw: &str) -> Result<String> {
    let t = raw.trim();
    if t.is_empty() {
        bail!("empty tag");
    }
    if t.contains('.') {
        bail!(
            "invalid tag {t:?}: dots are not allowed (they would make `hamr.<tag>.vars` ambiguous)"
        );
    }
    let lower = t.to_ascii_lowercase();
    if !lower
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        bail!("invalid tag {t:?}: use only letters, digits, '-' and '_'");
    }
    Ok(lower)
}

/// Parse `/etc/os-release` into `(ID, ID_LIKE tokens)`.
///
/// Deliberately tolerant — unparseable lines are skipped rather than fatal,
/// since this file is not ours and varies across distros. Keys are compared
/// exactly: a `starts_with("ID")` test would read `VERSION_ID` as `ID`.
pub fn parse_os_release(content: &str) -> (Option<String>, Vec<String>) {
    let mut id = None;
    let mut like = Vec::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = unquote(v.trim());
        match k.trim() {
            "ID" => id = (!v.is_empty()).then(|| v.to_string()),
            "ID_LIKE" => like = v.split_whitespace().map(str::to_string).collect(),
            _ => {}
        }
    }
    (id, like)
}

fn unquote(v: &str) -> &str {
    for q in ['"', '\''] {
        if let Some(inner) = v.strip_prefix(q).and_then(|s| s.strip_suffix(q)) {
            return inner;
        }
    }
    v
}

/// Parse `hamr.profile`: one tag per line, `#` starts a comment.
pub fn parse_tag_list(content: &str, src: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for (n, raw) in content.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let tag = validate_user_tag(line)
            .map_err(|e| anyhow::anyhow!("{}:{}: {e}", src.display(), n + 1))?;
        out.push(tag);
    }
    Ok(out)
}

/// Resolve the ordered tag set. Pure: every input is data, so macOS behavior
/// is testable from a Linux runner.
pub fn resolve_tags(inputs: &TagInputs) -> Result<Vec<Tag>> {
    // (name, source, rank) with ranks assigned before dedup so that grouping
    // survives; ID_LIKE tokens deliberately share one rank.
    let mut raw: Vec<(String, TagSource, usize)> = Vec::new();
    let mut rank = 1usize;

    match &inputs.replace {
        Some(list) => {
            for t in list {
                raw.push((validate_user_tag(t)?, TagSource::Custom, rank));
                rank += 1;
            }
        }
        None => {
            if let Some(os) = normalize_tag(&inputs.facts.os) {
                raw.push((os, TagSource::Os, rank));
            }
            rank += 1;
            for d in &inputs.facts.distro_like {
                if let Some(d) = normalize_tag(d) {
                    raw.push((d, TagSource::DistroLike, rank));
                }
            }
            rank += 1;
            if let Some(id) = inputs.facts.distro_id.as_deref().and_then(normalize_tag) {
                raw.push((id, TagSource::DistroId, rank));
            }
            rank += 1;
        }
    }

    for t in inputs.file_tags.iter().chain(&inputs.cli_tags) {
        raw.push((validate_user_tag(t)?, TagSource::Custom, rank));
        rank += 1;
    }

    // Hostname is the narrowest scope, so it goes last — but only when we are
    // detecting; an explicit profile means "exactly these tags".
    if inputs.replace.is_none()
        && let Some(h) = inputs
            .facts
            .hostname
            .as_deref()
            .and_then(normalize_hostname)
    {
        raw.push((h, TagSource::Hostname, rank));
    }

    // Dedup keeping the *least* specific occurrence. This is what stops a
    // machine named `linux` from hijacking the OS overlay: the name is already
    // claimed at rank 1, so the hostname entry is dropped rather than
    // promoting `home.linux/` to hostname precedence.
    let mut tags: Vec<Tag> = Vec::new();
    for (name, source, rank) in raw {
        if tags.iter().any(|t| t.name == name) {
            continue;
        }
        tags.push(Tag { name, rank, source });
    }
    tags.sort_by_key(|t| t.rank);
    Ok(tags)
}

/// One `home[.tag]/` directory in the repo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    /// `None` for the shared base `home/`.
    pub tag: Option<String>,
    pub root: PathBuf,
    /// Base is 0; higher wins.
    pub rank: usize,
}

impl Layer {
    pub fn label(&self) -> String {
        match &self.tag {
            Some(t) => format!("home.{t}/"),
            None => "home/".to_string(),
        }
    }
}

/// The resolved overlay picture for this machine.
///
/// Deliberately not `Default`: `active` must never be empty, and a silently
/// empty chain would make every command a no-op. Build one with
/// [`Overlays::resolve`] or [`Overlays::base_only`].
#[derive(Debug, Clone)]
pub struct Overlays {
    active: Vec<Layer>,
    all: Vec<Layer>,
    tags: Vec<Tag>,
}

impl Overlays {
    /// Exactly today's single-tree behavior. Used by tests and as the fallback
    /// for a repo with no overlay directories.
    pub fn base_only(repo: &Path) -> Self {
        let base = Layer {
            tag: None,
            root: repo.join("home"),
            rank: 0,
        };
        Overlays {
            active: vec![base.clone()],
            all: vec![base],
            tags: Vec::new(),
        }
    }

    /// Base plus one active layer per tag, without touching the filesystem.
    /// Lets tests exercise precedence over paths that need not exist.
    pub fn for_test(repo: &Path, tags: &[&str]) -> Self {
        let tags: Vec<Tag> = tags
            .iter()
            .enumerate()
            .map(|(i, t)| Tag {
                name: (*t).to_string(),
                rank: i + 1,
                source: TagSource::Custom,
            })
            .collect();
        let mut layers = vec![Layer {
            tag: None,
            root: repo.join("home"),
            rank: 0,
        }];
        layers.extend(tags.iter().map(|t| Layer {
            tag: Some(t.name.clone()),
            root: repo.join(format!("home.{}", t.name)),
            rank: t.rank,
        }));
        Overlays {
            active: layers.clone(),
            all: layers,
            tags,
        }
    }

    /// Pair `tags` with `home[.tag]/` directories in `repo`.
    pub fn resolve(repo: &Path, tags: Vec<Tag>) -> Self {
        // One active layer per tag whether or not its directory exists yet:
        // `hamr add --for <tag>` has to be able to create the first file in a
        // new overlay, and a tag with no directory simply contributes nothing.
        let mut active = vec![Layer {
            tag: None,
            root: repo.join("home"),
            rank: 0,
        }];
        active.extend(tags.iter().map(|t| Layer {
            tag: Some(t.name.clone()),
            root: repo.join(format!("home.{}", t.name)),
            rank: t.rank,
        }));
        active.sort_by_key(|l| l.rank);

        // Plus every overlay directory actually on disk whose tag is *not*
        // active, so `hamr profile` can surface a `home.darwin/` typo instead
        // of letting it sit unused forever.
        let mut all = active.clone();
        if let Ok(rd) = fs::read_dir(repo) {
            let mut extra = Vec::new();
            for entry in rd.flatten() {
                // `is_dir` follows symlinks on purpose: a symlinked overlay
                // directory is still a directory worth honoring.
                if !entry.path().is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                // "home" is the base; "homework" is not an overlay at all.
                let Some(tag) = name.strip_prefix("home.").and_then(normalize_tag) else {
                    continue;
                };
                if active.iter().any(|l| l.tag.as_deref() == Some(&tag)) {
                    continue;
                }
                extra.push(Layer {
                    tag: Some(tag),
                    root: entry.path(),
                    rank: 0,
                });
            }
            extra.sort_by(|a, b| a.root.cmp(&b.root));
            all.extend(extra);
        }

        Overlays { active, all, tags }
    }

    /// Active layers, least → most specific. Never empty: element 0 is the
    /// base, present even when `home/` does not exist yet, so the
    /// "run `hamr init`" error still fires from the scan.
    pub fn active(&self) -> &[Layer] {
        &self.active
    }

    /// Every `home[.tag]/` directory in the repo, active or not.
    pub fn all(&self) -> &[Layer] {
        &self.all
    }

    pub fn tags(&self) -> &[Tag] {
        &self.tags
    }

    pub fn base(&self) -> &Layer {
        &self.active[0]
    }

    /// Overlay directories that exist but whose tag is not active here.
    /// Surfaced in reports so a typo like `home.darwin/` cannot sit unused
    /// and unnoticed forever.
    pub fn inactive(&self) -> Vec<&Layer> {
        self.all
            .iter()
            .filter(|l| l.tag.is_some() && !self.active.iter().any(|a| a.root == l.root))
            .collect()
    }

    /// Whether this machine carries `tag` — independent of any directory
    /// existing for it, since the directory is created on demand.
    pub fn is_active(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t.name == tag)
    }

    /// Roots sorted longest-first, for reverse path mapping: `home.macos`
    /// must be tried before `home` so the more specific prefix wins.
    pub fn roots_longest_first(&self) -> Vec<&Layer> {
        let mut v: Vec<&Layer> = self.all.iter().collect();
        v.sort_by_key(|l| std::cmp::Reverse(l.root.as_os_str().len()));
        v
    }

    /// The layer owning `p`, searched over every known root.
    pub fn layer_of(&self, p: &Path) -> Option<&Layer> {
        self.roots_longest_first()
            .into_iter()
            .find(|l| p.starts_with(&l.root))
    }
}

/// What we know without touching the filesystem or forking. Used when the tag
/// list is being replaced outright, so tests stay independent of their host
/// while `{{hamr_os}}` and `{{hamr_arch}}` still mean something.
pub fn base_facts() -> HostFacts {
    HostFacts {
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        ..Default::default()
    }
}

/// Read what we can about this machine.
pub fn detect_facts() -> HostFacts {
    let (distro_id, distro_like) = os_release()
        .map(|s| parse_os_release(&s))
        .unwrap_or((None, Vec::new()));
    HostFacts {
        distro_id,
        distro_like,
        hostname: hostname(),
        ..base_facts()
    }
}

fn os_release() -> Option<String> {
    fs::read_to_string("/etc/os-release")
        .or_else(|_| fs::read_to_string("/usr/lib/os-release"))
        .ok()
}

/// The machine's hostname, or `None` if we genuinely cannot tell.
///
/// `/etc/hostname` does not exist on macOS, and `$HOSTNAME` is not exported by
/// zsh (macOS's default shell) — so those two alone always fail there. The
/// `hostname` binary is present on both, and shelling out matches how the rest
/// of hamr talks to the system. Returning `None` rather than a sentinel is
/// deliberate: a sentinel would become a tag, and every machine that failed
/// detection would silently share one overlay.
pub fn hostname() -> Option<String> {
    let trimmed = |s: String| {
        let s = s.trim().to_string();
        (!s.is_empty()).then_some(s)
    };
    Command::new("hostname")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(trimmed)
        .or_else(|| fs::read_to_string("/etc/hostname").ok().and_then(trimmed))
        .or_else(|| std::env::var("HOSTNAME").ok().and_then(trimmed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(os: &str, id: Option<&str>, like: &[&str], host: Option<&str>) -> HostFacts {
        HostFacts {
            os: os.to_string(),
            distro_id: id.map(str::to_string),
            distro_like: like.iter().map(|s| s.to_string()).collect(),
            hostname: host.map(str::to_string),
            arch: "x86_64".to_string(),
        }
    }

    fn names(tags: &[Tag]) -> Vec<&str> {
        tags.iter().map(|t| t.name.as_str()).collect()
    }

    fn resolve(facts: HostFacts) -> Vec<Tag> {
        resolve_tags(&TagInputs {
            facts,
            ..Default::default()
        })
        .unwrap()
    }

    #[test]
    fn os_release_reads_id_and_id_like() {
        let (id, like) = parse_os_release("NAME=\"CachyOS\"\nID=cachyos\nID_LIKE=\"arch\"\n");
        assert_eq!(id.as_deref(), Some("cachyos"));
        assert_eq!(like, vec!["arch"]);
    }

    #[test]
    fn os_release_splits_multi_value_id_like() {
        let (id, like) = parse_os_release("ID=ubuntu\nID_LIKE=debian gnu-linux\n");
        assert_eq!(id.as_deref(), Some("ubuntu"));
        assert_eq!(like, vec!["debian", "gnu-linux"]);
    }

    /// The classic bug: a prefix match would read VERSION_ID as ID.
    #[test]
    fn os_release_matches_keys_exactly() {
        let (id, like) = parse_os_release("VERSION_ID=\"39\"\nID_LIKE_SOMETHING=x\nID=fedora\n");
        assert_eq!(id.as_deref(), Some("fedora"));
        assert!(like.is_empty());
    }

    #[test]
    fn os_release_tolerates_junk_quotes_and_crlf() {
        let (id, like) = parse_os_release("# c\r\ngarbage\r\nID='arch'\r\n\r\nID_LIKE=\r\n");
        assert_eq!(id.as_deref(), Some("arch"));
        assert!(like.is_empty());
    }

    #[test]
    fn hostname_keeps_only_the_first_label() {
        assert_eq!(
            normalize_hostname("MacBook-Pro-de-Adao.local").as_deref(),
            Some("macbook-pro-de-adao")
        );
        assert_eq!(
            normalize_hostname("box.corp.example.com").as_deref(),
            Some("box")
        );
        assert_eq!(
            normalize_hostname("  Framework13  ").as_deref(),
            Some("framework13")
        );
    }

    #[test]
    fn empty_tags_are_rejected() {
        assert_eq!(normalize_tag(""), None);
        assert_eq!(normalize_tag("   "), None);
        assert_eq!(normalize_tag("..."), None);
        assert_eq!(normalize_hostname(".local"), None);
    }

    #[test]
    fn user_tags_reject_dots_and_junk() {
        assert_eq!(validate_user_tag("Work").unwrap(), "work");
        assert!(validate_user_tag("my.tag").is_err());
        assert!(validate_user_tag("a b").is_err());
        assert!(validate_user_tag("").is_err());
    }

    #[test]
    fn cachyos_ranks_os_then_family_then_id_then_host() {
        let tags = resolve(facts("linux", Some("cachyos"), &["arch"], Some("fw13.lan")));
        assert_eq!(names(&tags), vec!["linux", "arch", "cachyos", "fw13"]);
        assert!(tags[0].rank < tags[1].rank);
        assert!(tags[1].rank < tags[2].rank);
        assert!(tags[2].rank < tags[3].rank);
    }

    /// macOS resolution is a pure function of HostFacts, so it is fully
    /// testable from a Linux CI runner.
    #[test]
    fn macos_has_no_distro_tags() {
        let tags = resolve(facts("macos", None, &[], Some("MacBook-Pro-de-Adao.local")));
        assert_eq!(names(&tags), vec!["macos", "macbook-pro-de-adao"]);
        assert_eq!(tags[1].source, TagSource::Hostname);
    }

    #[test]
    fn id_like_tokens_share_one_rank() {
        let tags = resolve(facts("linux", Some("ubuntu"), &["debian", "gnu"], None));
        assert_eq!(names(&tags), vec!["linux", "debian", "gnu", "ubuntu"]);
        assert_eq!(tags[1].rank, tags[2].rank);
        assert!(tags[3].rank > tags[1].rank);
    }

    /// A machine named `linux` must not promote `home.linux/` to hostname
    /// precedence — the name is already claimed at OS rank.
    #[test]
    fn hostname_cannot_hijack_an_os_tag() {
        let tags = resolve(facts("linux", None, &[], Some("linux")));
        assert_eq!(names(&tags), vec!["linux"]);
        assert_eq!(tags[0].source, TagSource::Os);
    }

    #[test]
    fn custom_tags_append_and_sit_below_the_hostname() {
        let tags = resolve_tags(&TagInputs {
            facts: facts("linux", Some("arch"), &[], Some("box")),
            file_tags: vec!["work".into()],
            cli_tags: vec!["nvidia".into()],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(names(&tags), vec!["linux", "arch", "work", "nvidia", "box"]);
    }

    #[test]
    fn profile_replaces_detection_including_the_hostname() {
        let tags = resolve_tags(&TagInputs {
            facts: facts("linux", Some("cachyos"), &["arch"], Some("fw13")),
            replace: Some(vec!["macos".into()]),
            cli_tags: vec!["work".into()],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(names(&tags), vec!["macos", "work"]);
    }

    #[test]
    fn tag_list_skips_comments_and_blanks() {
        let got = parse_tag_list("# local\nwork\n\n  nvidia # gpu box\n", Path::new("p")).unwrap();
        assert_eq!(got, vec!["work", "nvidia"]);
        assert!(parse_tag_list("bad.tag\n", Path::new("p")).is_err());
    }
}
