# hamr

[![CI](https://github.com/adaoraul/hamr/actions/workflows/ci.yml/badge.svg)](https://github.com/adaoraul/hamr/actions/workflows/ci.yml)

A simple stow-style dotfiles manager in Rust. Your dotfiles live in a git
repository whose `home/` directory mirrors `$HOME`; hamr symlinks them into
place. Because your live configs *are* the repo checkout, syncing is just
commit → pull → push → relink. It can also install your packages from a plain
text list (Arch/CachyOS first: paru → yay → pacman, then Homebrew: brew).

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
| `add <path>...` | Move a file/dir from `$HOME` into the repo, symlink it back, `git add` |
| `restore <path>...` | The inverse: real file back in `$HOME`, removed from the repo |
| `link [paths] [--force]` | Create/fix all symlinks; `--force` backs up conflicting files first |
| `unlink [paths]` | Remove managed symlinks (repo untouched) |
| `status [--fetch]` | Per-file link state + git branch/dirty/ahead/behind |
| `sync [--no-commit] [--no-push] [--packages]` | Commit → pull --rebase → push → relink (→ install) |
| `install` | Install missing packages from `packages.txt` |

Global flags: `--repo <path>` (or `$HAMR_REPO`; default `~/.dotfiles`),
`-n/--dry-run` (print what would happen, touch nothing), `-y/--yes` (skip
confirmation prompts).

Exit codes: `0` clean, `1` error, `2` completed but something needs attention
(link conflicts, dirty/unpushed git state).

## Repo layout

```
~/.dotfiles/
├── home/              # mirrors $HOME — whatever is here is managed
│   └── .config/...
├── packages.txt       # one package per line, '#' comments
├── backups/           # files displaced by --force land here (gitignored)
├── .rendered/         # rendered templates, links point here (gitignored)
├── hamr.vars          # values for template placeholders (gitignored)
└── README.md
```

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

## Design notes

- **File-level symlinks, real parent directories.** Programs that write state
  into `~/.config` subdirectories write next to your links, not into the git
  repo, so `git status` stays clean. Every file's managed/unmanaged state is
  explicit.
- **Conflicts are never overwritten silently.** Plain `link`/`sync` reports
  them and exits 2; `link --force` moves them into `backups/<timestamp>/`
  after showing you the list.
- **Package installs are interactive.** hamr shows what's missing (via
  `pacman -T`, or `brew list --formula/--cask` on macOS), asks once, then
  hands over to paru/yay/pacman/brew with normal stdio — no `--noconfirm`.
- Git is driven through the `git` CLI, so your existing config, SSH agent,
  and credential helpers just work.
