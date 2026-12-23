# lsw

<p align="center"><img src="assets/tree.png" alt="lsw — tree view" width="720"></p>

**`ls` for git worktrees.** One command to see every worktree you have — which
branch it holds, whether it is dirty, and how far it drifted from the remote.

Built for the "each task gets its own worktree" workflow: instead of
`cd`-ing around and running `git status` five times, run `lsw` once in your
projects folder — or anywhere inside a repo, a subdirectory or a linked
worktree is enough.

## Why

- **Read-only.** No state, no config, no daemon. It changes no files and no
  branches; every `git` invocation runs with `GIT_OPTIONAL_LOCKS=0`, so git
  does not refresh the index while `lsw` reads.
- **Zero dependencies.** One small binary: Rust std + the `git` you already
  have. No libgit2, no OpenSSL, nothing to audit.
- **Fast.** One `git worktree list` per repository family (cached across a
  scan) and one `git status` per worktree. `-bp` additionally runs a
  last-commit query per worktree and a numstat for dirty worktrees only;
  `-s` adds one top-level symlink scan per worktree.
- **Single purpose.** It lists. Creation, pruning and branch management are
  deliberately out of scope — `git worktree` itself does that well.

Fits the [Omarchy](https://omarchy.org) philosophy: small sharp tools that
compose.

## Install

```sh
# install script (latest prebuilt binary, x86_64-linux or aarch64-linux)
curl -fsSL https://raw.githubusercontent.com/apilot/lsw/main/install.sh | sh

# or from crates.io (package name `ls-worktrees`, the command is `lsw`)
cargo install ls-worktrees

# or build from source (any platform with Rust + git)
cargo install --git https://github.com/apilot/lsw
```

or build from a local checkout:

```sh
cargo install --path .
```

Requires: any OS with `git` in `PATH` — specifically a `git` that supports
`worktree list --porcelain -z`. Rust 1.70+ to build. The install script
checks OS and architecture first (Linux x86_64/aarch64 only — anything else
is refused before any network access, with a `cargo install` hint), then
downloads a release tarball, verifies its sha256, smoke-tests the binary
with `--version` in a temp directory and only then installs it into
`~/.local/bin` (override with `LSW_PREFIX`) — a failed check never touches
an existing installation.

## Usage

Run inside a repository — from its root, any subdirectory or a linked
worktree — to list **its** worktrees, or inside any folder to
scan repositories one level deep (`-2` / `-3` to look deeper):

```sh
lsw            # tree view
lsw -b         # blocks: full-width cards with more fields
lsw -bp        # + breakdown of what exactly is dirty
lsw -s         # + broken symlink check in worktree roots
lsw -2         # tree view, scanning subdirectories two levels deep
```

`-b` switches to block cards with the remote tracking branch;
`-bp` spells out the dirty state file by file, with +added/−deleted counts,
and adds the last commit:

<p align="center"><img src="assets/blocks.png" alt="lsw -b — block view" width="720"></p>
<p align="center"><img src="assets/detail.png" alt="lsw -bp — per-file dirty breakdown" width="720"></p>

`-s` checks the top level of each worktree root for symlinks whose target is
gone — a dropped mount, a moved external library, a missing secrets file.
`git status` says nothing about those; `lsw -s` marks them with a red
`N broken links` token. With `-bps` every broken link is listed with the
target it points to:

<p align="center"><img src="assets/symlinks.png" alt="lsw -s — broken symlink tokens in tree view" width="720"></p>
<p align="center"><img src="assets/links.png" alt="lsw -bps — broken symlink list in block cards" width="720"></p>

### Reading the output

| Token | Meaning |
|---|---|
| `./repo · host/user/repo` | group/card header: folder path and the origin remote in compact form — userinfo, query string and fragment are stripped, so credentials embedded in the URL never appear (shown when the repository has an `origin`) |
| `· .wt/name`, `· ../name` | linked worktree directory — nested inside the repository folder / sitting beside it |
| `*` (green) | the worktree containing your current directory; when worktrees nest, the closest one. The marker appears only when the current directory is inside the listed family — scanning a parent folder shows none |
| `N dirty` | uncommitted changes (yellow) |
| `clean` | no changes (green) |
| `↑N` | ahead of upstream by N commits (cyan) |
| `↓N` | behind upstream by N commits (red) |
| `no upstream` | branch has no remote tracking |
| `upstream gone` | remote branch was deleted |
| `N broken links` | symlink(s) in the worktree root whose target is gone (red, with `-s`) |
| `links   N broken` | block card field carrying the same broken-symlink count (with `-s`); `-bps` lists each below as `name -> target` |
| `bare` | bare repository entry |

### Flags

When nothing is found, `lsw` prints a short notice — where it looked, how deep,
how many directories were unreadable — and exits 0. `--debug` lists skipped
locations and per-repo errors. Any argument that is not a known flag prints
the help text and exits 0 — as if `--help` was given.

| Flag | Effect |
|---|---|
| `-b` | block/card layout with branch, status and remote |
| `-p` | with `-b`: per-file dirty breakdown with +/− counts, plus the last commit and the broken symlink list (with `-s`) |
| `-s` | report broken symlinks in worktree roots (top-level entries only) |
| `-2`, `-3` | scan subdirectories deeper (default depth 1). Repos found deeper are labelled by their nesting path (`team/webapp`); worktrees of an already-listed repo are not duplicated |
| `--debug` | show per-repo errors on stderr; stale/broken repos are skipped silently otherwise |
| `--no-icons` | disable Nerd Font glyphs |
| `-v`, `-V`, `--version` | print version |
| `-h`, `--help` | list all flags |

Environment: `NO_COLOR` and `NO_ICONS` force plain output. Output is
ANSI-colored only in a TTY — safe to pipe into `grep`/`fzf`.

## Notes

- Inside a repository the output anchors to its main worktree: from any
  subdirectory or linked worktree you get the same family
  `git worktree list` shows from there.
- Linked worktrees are recognized: ones nested inside their repository fold
  under its header and are not listed twice; sibling worktrees sitting
  beside the repository get their own groups — nothing disappears.
- Repository layouts handled: regular repositories, submodules (listed as
  their own repository, not folded into the parent), `separate-git-dir`
  checkouts, and bare repositories with their linked-worktree families.
- Errors are quiet by default. In scan mode a broken or unreadable
  repository is simply invisible — its diagnostic goes to stderr only with
  `--debug`, and one bad group never stops the scan. A failed `git status`
  on an individual worktree is never fatal, even inside a repository: the
  remaining worktree rows are still listed. The only fatal error in
  anchored mode is a failed `git worktree list` itself: `lsw: ...` on
  stderr, exit 1 — you aimed at that one repository.
- Deep scans (`-2`/`-3`) don't descend into hidden directories,
  `node_modules` or `target`; stale worktrees (their `.git` points to a
  vanished repository) are skipped too.
- Nerd Font glyphs degrade gracefully without one; use `--no-icons` if you
  prefer plain ASCII.

## License

[MIT](LICENSE)
