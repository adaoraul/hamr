# hamr

[![CI](https://github.com/adaoraul/hamr/actions/workflows/ci.yml/badge.svg)](https://github.com/adaoraul/hamr/actions/workflows/ci.yml)

A simple stow-style dotfiles manager in Rust. Your dotfiles live in a git
repository whose `home/` directory mirrors `$HOME`; hamr symlinks them into
place. Because your live configs *are* the repo checkout, syncing is just
commit → pull → push → relink. It can also install your packages from a plain
text list (Arch/CachyOS first: paru → yay → pacman, then Homebrew: brew). On
NixOS it reports which packages the system lacks instead.

One repo can serve several machines. hamr detects what the current machine
*is* — Linux or macOS, its distro, its hostname — and layers `home.<tag>/`
directories over the shared `home/` base, so Hyprland configs land only on
Linux and `macos-option-as-alt` only on the Mac. See
[Profiles and overlays](#profiles-and-overlays).

## Install

```sh
cargo install --path .
```

Installs to `~/.cargo/bin/hamr`. To install somewhere else, e.g.
`~/.local/bin`, use cargo's `--root` flag (it installs into `<root>/bin`):

```sh
cargo install --path . --root ~/.local
```

Or grab a prebuilt Linux x86_64 binary from the [latest release](https://github.com/adaoraul/hamr/releases/latest).

## Quick start

```sh
hamr init                        # creates ~/.dotfiles (git repo)
hamr add ~/.config/fish          # move into the repo, symlink back
hamr add ~/.gitconfig
hamr status                      # link states + git state
git -C ~/.dotfiles remote add origin git@github.com:you/dotfiles.git
hamr sync                        # commit, pull --rebase, push, relink
```

On a new machine:

```sh
hamr init --remote git@github.com:you/dotfiles.git
hamr install                     # install packages from packages.txt
```

## Commands

| Command | What it does |
|---|---|
| `init [--remote <url>]` | Create a fresh repo, or clone one and link it |
| `add <path>... [--for <tag>]` | Move a file/dir from `$HOME` into the repo, symlink it back, `git add` |
| `restore <path>...` | The inverse: real file back in `$HOME`, removed from the repo |
| `link [paths] [--force] [--prune]` | Create/fix all symlinks; `--force` backs up conflicting files first, `--prune` removes orphaned ones |
| `unlink [paths]` | Remove managed symlinks (repo untouched) |
| `status [--fetch]` | Per-file link state + git branch/dirty/ahead/behind |
| `sync [--no-commit] [--no-push] [--packages]` | Commit → pull --rebase → push → relink (→ install) |
| `install` | Install missing packages from `packages.txt` (+ per-tag lists) |
| `profile [--add <tag>] [--rm <tag>]` | Show this machine's tags, overlays, var files and package lists |

Global flags: `--repo <path>` (or `$HAMR_REPO`; default `~/.dotfiles`),
`-n/--dry-run` (print what would happen, touch nothing), `-y/--yes` (skip
confirmation prompts), `--profile <tags>` (or `$HAMR_PROFILE`; use exactly
these tags instead of detecting), `--tag <tag>` (add one for this run).

Exit codes: `0` clean, `1` error, `2` completed but something needs attention
(link conflicts, dirty/unpushed git state).

## Repo layout

```
~/.dotfiles/
├── home/              # mirrors $HOME — the shared base, applied everywhere
│   └── .config/...
├── home.linux/        # applied when the "linux" tag is active
├── home.arch/         # ... "arch", and so on for any tag
├── packages.txt       # one package per line, '#' comments
├── packages.arch.txt  # unioned with the above when "arch" is active
├── vars/
│   ├── defaults.vars  # committed template values, all machines
│   └── linux.vars     # committed, applied when "linux" is active
├── backups/           # files displaced by --force land here (gitignored)
├── .rendered/         # rendered templates, links point here (gitignored)
├── hamr.vars          # secret/local template values (gitignored)
├── hamr.profile       # extra tags for this machine only (gitignored)
└── README.md
```

## Profiles and overlays

One repo, many machines. hamr works out which **tags** describe the current
machine, and every active tag can have a `home.<tag>/` directory whose files
override the shared `home/` base:

| Tag | Where it comes from | Example |
|---|---|---|
| os | the build target | `linux`, `macos` |
| distro family | `ID_LIKE` in `/etc/os-release` | `arch` |
| distro | `ID` in `/etc/os-release` | `cachyos` |
| custom | `hamr profile --add` | `work` |
| hostname | the `hostname` command | `framework13` |

They are listed least → most specific, and that order **is** precedence: with
both `home.arch/.conf` and `home.cachyos/.conf`, CachyOS wins. A hostname is
the narrowest scope, so it has the last word. Two files claiming one
destination at equal precedence (`x` beside `x.tmpl`) is an error rather than a
coin flip.

```sh
hamr profile                     # tags, overlays, var files, package lists
hamr profile --add work          # pin an extra tag on this machine
hamr add ~/.config/hypr --for linux   # add straight into an overlay
```

**The active profile is never committed.** The repo is shared; the selection is
per-machine, so it is detected fresh or read from the gitignored
`hamr.profile`. Set `$HAMR_PROFILE` (or `--profile`) to override detection
entirely — that is also how the test suite pretends to be a Mac while running
on Linux.

A file mostly shared but differing in a few lines has two idiomatic answers,
and neither needs conditional syntax:

```sh
# a value differs -> a template plus per-tag vars
#   home/.config/tmux/tmux.conf.tmpl:  copy-pipe-and-cancel "{{clipboard_copy}}"
#   vars/linux.vars:                   clipboard_copy = "wl-copy"
#   vars/macos.vars:                   clipboard_copy = "pbcopy"

# a whole block differs -> the base sources an overlay fragment
#   home/.zshrc:            [[ -r ~/.zsh/os.zsh ]] && source ~/.zsh/os.zsh
#   home.linux/.zsh/os.zsh, home.macos/.zsh/os.zsh
```

### Orphaned links

Because every overlay ships to every machine, a link into `home.linux/` keeps
working after you stop being on Linux. hamr reports such links and exits 2;
`hamr link --prune` removes them after confirming. It only ever unlinks
symlinks it can prove it created — a real file at the same path is left alone.

## Templates (public repo, private values)

Any file under `home/` ending in `.tmpl` is a template: `{{key}}`
placeholders are filled from `hamr.vars` (a gitignored `key = "value"`
file at the repo root, tfvars-style), the result is written to the
gitignored `.rendered/` tree, and $HOME symlinks point at the rendered
copy. The repo stays public-safe; the values never touch git.

```
# home/.config/git/config.tmpl
[user]
	name = {{git_name}}
	email = {{git_email}}

# hamr.vars (gitignored)
git_name = "Ada Lovelace"
git_email = "ada@example.org"
```

`hamr link` prompts for any missing vars and saves the answers; with
`-y` (or no TTY) it fails listing what's needed instead. `hamr status`
reports templates whose rendered copy is out of date ("stale render"),
and `link` re-renders them. Anything that isn't a well-formed
`{{identifier}}` — tmux `#{...}`, shell `${...}`, stray braces — passes
through untouched. Commit a `hamr.vars.example` so others know what to
fill in.

Values come from several files, later winning: `vars/defaults.vars`, then
`vars/<tag>.vars` per active tag, then `hamr.vars`. The first two are
committed and meant for things that merely differ per machine; only
`hamr.vars` is gitignored, and it wins last because that is where `hamr link`
saves the answers you type at its prompts. `hamr profile` prints which file
supplied what, and flags any local value shadowing a committed one.

hamr also supplies `{{hamr_os}}`, `{{hamr_distro}}`, `{{hamr_distro_like}}`,
`{{hamr_hostname}}`, `{{hamr_arch}}`, `{{hamr_home}}`, `{{hamr_repo}}` and
`{{hamr_tags}}`. The `hamr_` prefix is reserved: a vars file defining one is
rejected rather than silently ignored.

## Design notes

- **File-level symlinks, real parent directories.** Programs that write state
  into `~/.config` subdirectories write next to your links, not into the git
  repo, so `git status` stays clean. Every file's managed/unmanaged state is
  explicit.
- **Conflicts are never overwritten silently.** Plain `link`/`sync` reports
  them and exits 2; `link --force` moves them into `backups/<timestamp>/`
  after showing you the list. The same applies to orphaned links: reported by
  default, removed only under `--prune`.
- **One destination, one owner.** Overlay resolution is keyed on the `$HOME`
  path a file will occupy, so `home/x.tmpl` and `home.macos/x` are recognized
  as competing for `~/x` rather than both trying to own it.
- **The profile is derived, not stored.** Nothing about which machine you are
  on is committed, so a `sync` can never hand another machine your tags.
- **Package installs are interactive.** hamr shows what's missing (via
  `pacman -T`, or `brew list --formula/--cask` on macOS), asks once, then
  hands over to paru/yay/pacman/brew with normal stdio — no `--noconfirm`.
- **On NixOS, `install` only reports.** With the `nixos` tag active, packages
  belong to the system configuration, so hamr compares the list against the
  system, user and `nix profile` packages (by package name, or a program of that
  name on `PATH`) and prints what is missing. It installs nothing and exits 2, so
  `sync --packages` flags it too. Names that differ between nixpkgs and the
  other platforms' lists (`python`, `tree-sitter-cli`, ...) show up as missing:
  keep those out of the shared `packages.txt`, as with any per-platform name.
- Git is driven through the `git` CLI, so your existing config, SSH agent,
  and credential helpers just work.
