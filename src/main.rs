//! lsw — read-only list of git worktrees: branch, dirty state, ahead/behind.
//!
//! Modes (KISS):
//! - inside a git repo (any depth, linked worktrees included) → the whole
//!   worktree family of that repo, anchored at its main worktree;
//! - inside a plain folder → scan subdirectories for repos (depth 1 by
//!   default, `-2`/`-3` deeper; nested repos labelled `dir/repo`; worktrees
//!   nested in a listed repo are not duplicated, siblings beside it get
//!   their own groups).
//!
//! Flags:
//!
//! - `-b` block cards, `-p` per-file dirty breakdown (with `-b`)
//! - `--debug` shows per-repo errors (stale/broken repos are skipped silently).

mod git;
mod parse;
mod render;

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use git::LswError;
use parse::WorktreeStatus;

struct ScanArgs {
    target: String,
    blocks: bool,
    print_files: bool,
    symlinks: bool,
    no_icons: bool,
    debug: bool,
    depth: usize,
}

enum Action {
    Help,
    Version,
    Scan(ScanArgs),
}

/// Anything that does not match a known flag acts as if `--help` was given.
fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Action {
    let mut a = ScanArgs {
        target: ".".to_owned(),
        blocks: false,
        print_files: false,
        symlinks: false,
        no_icons: false,
        debug: false,
        depth: 1,
    };
    for arg in args {
        match arg.as_str() {
            "--no-icons" => a.no_icons = true,
            "--debug" => a.debug = true,
            "--version" | "-V" | "-v" => return Action::Version,
            "--help" | "-h" => return Action::Help,
            _ if arg.starts_with('-') => {
                let mut unknown = false;
                for f in arg[1..].chars() {
                    match f {
                        'b' => a.blocks = true,
                        'p' => a.print_files = true,
                        's' => a.symlinks = true,
                        '1' | '2' | '3' => a.depth = f.to_digit(10).unwrap() as usize,
                        _ => {
                            unknown = true;
                            break;
                        }
                    }
                }
                if unknown {
                    return Action::Help;
                }
            }
            _ => a.target = arg,
        }
    }
    Action::Scan(a)
}

fn print_help() {
    println!("lsw {} — ls for git worktrees", env!("CARGO_PKG_VERSION"));
    println!();
    println!("Usage: lsw [flags] [path]");
    println!();
    println!("  -b        block cards with branch, status and remote");
    println!("  -p        with -b: per-file dirty breakdown (+added/−deleted), last commit (+broken symlink list with -s)");
    println!("  -s        report broken top-level symlinks in worktree roots");
    println!("  -1 -2 -3  scan plain folders N levels deep (default 1)");
    println!("  --no-icons  disable Nerd Font glyphs");
    println!("  --debug   show skipped/unreadable directories");
    println!("  -v, -V    print version");
    println!();
    println!("NO_COLOR / NO_ICONS disable colors / glyphs.");
}

fn main() {
    match parse_args(env::args().skip(1)) {
        Action::Help => print_help(),
        Action::Version => println!("lsw {}", env!("CARGO_PKG_VERSION")),
        Action::Scan(a) => {
            if let Err(err) = run(
                Path::new(&a.target),
                a.blocks,
                a.print_files,
                a.symlinks,
                a.no_icons,
                a.depth,
                a.debug,
            ) {
                eprintln!("lsw: {err}");
                std::process::exit(1);
            }
        }
    }
}

fn run(
    target: &Path,
    blocks: bool,
    print_files: bool,
    symlinks: bool,
    no_icons: bool,
    depth: usize,
    debug: bool,
) -> Result<(), LswError> {
    let dir = git::canonicalize(target)?;
    let (repos, skipped, anchored) = if let Some(anchor) = anchor_root(&dir) {
        let label = anchor
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        (
            vec![Hit {
                path: anchor,
                label,
            }],
            Vec::new(),
            true,
        )
    } else {
        let (repos, skipped) = scan_repos(&dir, depth)?;
        (repos, skipped, false)
    };

    let current_dir = env::current_dir().unwrap_or_else(|_| dir.clone());
    let home = home_dir();
    let scan_mode = repos.len() > 1 || (repos.len() == 1 && repos[0].path != dir);

    let mut rows = Vec::new();
    let mut errors = Vec::new();
    let mut families: FamilyCache = HashMap::new();
    for Hit {
        path: repo,
        label: name,
    } in &repos
    {
        // Origin source differs by mode. Anchored (inside a repo) the whole
        // family shares one remote — with `extensions.worktreeConfig` a
        // linked worktree may carry its own `--worktree remote.origin.url`,
        // so ask the MAIN worktree (see main_worktree), never the hit dir.
        // A scan group stands for its own directory and shows ITS origin:
        // with worktreeConfig that is the per-worktree override, and the
        // family main's remote would be wrong for the group.
        let remote = if anchored {
            let family = family_entries(repo, &mut families)?; // anchored: fatal
            git::remote_of(&main_worktree(&family, repo)).map(|url| git::short_remote(&url))
        } else {
            git::remote_of(repo).map(|url| git::short_remote(&url))
        };
        // Anchored run: the whole worktree family; scan: own subtree only.
        let scope = if anchored { None } else { Some(repo.as_path()) };
        match collect_repo_rows(
            repo,
            scope,
            &current_dir,
            home.as_deref(),
            blocks && print_files,
            symlinks,
            &mut families,
        ) {
            Ok((mut repo_rows, row_errors)) => {
                // Name + origin in BOTH modes: scan mode → group header,
                // single mode → card label (`./name` instead of bare `./`).
                for row in &mut repo_rows {
                    row.repo = Some(name.clone());
                    row.remote = remote.clone();
                }
                rows.append(&mut repo_rows);
                errors.extend(row_errors);
            }
            // One broken group must not kill the whole folder scan: the
            // diagnostic surfaces with --debug and the remaining groups
            // carry on. An anchored run stays fatal — the user aimed at
            // this one repository.
            Err(e) if !anchored => errors.push(format!("{name}: {e}")),
            Err(e) => return Err(e),
        }
    }
    if debug {
        for e in &errors {
            eprintln!("lsw: {e}");
        }
        for note in &skipped {
            eprintln!("lsw: {note}");
        }
    }
    if repos.is_empty() {
        // Friendly empty state: what happened, where, and what to try next.
        let levels = if depth == 1 {
            "1 level".to_owned()
        } else {
            format!("{depth} levels")
        };
        eprintln!(
            "no git repositories found in {} (scanned {levels})",
            dir.display()
        );
        if !skipped.is_empty() {
            let n = skipped.len();
            eprintln!(
                "{n} {} could not be read — re-run with --debug for details",
                if n == 1 { "directory" } else { "directories" }
            );
        }
        return Ok(());
    }
    let color = std::io::stdout().is_terminal() && env::var_os("NO_COLOR").is_none();
    if rows.is_empty() {
        // Repositories were found, but none of them could be read — say so.
        let n = repos.len();
        eprintln!(
            "found {n} repositories but no worktrees could be read — re-run with --debug for details"
        );
        return Ok(());
    }
    let icons = !no_icons && env::var_os("NO_ICONS").is_none();
    // Width budget = terminal minus the 4-space indent shift, so no line wraps.
    let opts = render::RenderOpts {
        width: terminal_width().saturating_sub(4),
        color,
        group_by_repo: scan_mode,
        blocks,
        icons,
        detail: blocks && print_files,
    };
    let out = render::render_tree(&rows, &opts);
    // Whole-output shift: the listing reads as belonging to the program.
    print!("{}", render::indent(&out, 4));
    Ok(())
}

/// Terminal width: `COLUMNS` → `stty size` → 100. No external crates.
fn terminal_width() -> usize {
    if let Some(w) = env::var("COLUMNS").ok().and_then(|v| v.parse().ok()) {
        return w;
    }
    if let Ok(out) = std::process::Command::new("stty")
        .arg("size")
        .stdin(std::process::Stdio::inherit())
        .output()
    {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout);
            if let Some(cols) = s.split_whitespace().nth(1) {
                if let Ok(w) = cols.parse() {
                    return w;
                }
            }
        }
    }
    100
}

#[derive(Debug)]
/// One discovered repository: where it lives and how to label it (the path
/// relative to the scan root — `api` at depth 1, `team/webapp` deeper).
pub struct Hit {
    pub path: PathBuf,
    pub label: String,
}

/// Directories (up to `depth` levels below `root`) that contain a `.git`
/// entry, breadth-first with sorted names. Descends into plain dirs and
/// repos alike (nested repos are listed with their nesting path), but skips
/// hidden entries and heavy junk (`node_modules`, `target`).
///
/// Dedup ("only the top"): a linked worktree NESTED INSIDE an already-listed
/// repository is skipped — its content is already shown by that repo's
/// `git worktree list`. Sibling worktrees sitting beside the repo keep their
/// own groups (layouts like `crm/{main,wt1,wt2}` must work; nothing may
/// vanish regardless of sort order).
///
/// Returns the hits plus human-readable notes about directories that could
/// not be read (permissions): unreadable dirs never abort the scan. An empty
/// result is `Ok` too — the caller turns it into a friendly notice.
fn scan_repos(root: &Path, depth: usize) -> Result<(Vec<Hit>, Vec<String>), LswError> {
    let mut candidates: Vec<(PathBuf, PathBuf)> = Vec::new(); // (dir, real root)
    let mut skipped: Vec<String> = Vec::new();
    let mut frontier = vec![root.to_path_buf()];
    for level in 1..=depth {
        let mut descend = Vec::new();
        for dir in &frontier {
            let children = match fs::read_dir(dir) {
                Ok(c) => c,
                Err(e) if dir == root => {
                    return Err(LswError::Io {
                        path: dir.clone(),
                        source: e,
                    });
                }
                Err(e) => {
                    skipped.push(format!("{}: {e}", dir.display()));
                    continue;
                }
            };
            let mut paths: Vec<PathBuf> = children
                .flatten()
                .map(|c| c.path())
                .filter(|p| p.is_dir())
                .collect();
            paths.sort();
            for p in paths {
                // real_root doubles as the repository check: an empty `.git`
                // (no HEAD) or a stale worktree (vanished gitdir) yields
                // None — silently skipped, no group, no per-dir error.
                if let Some(real) = real_root(&p) {
                    candidates.push((p.clone(), real));
                }
                if level < depth && descend_ok(&p) {
                    descend.push(p);
                }
            }
        }
        frontier = descend;
    }

    let mut hits: Vec<Hit> = Vec::new();
    let mut emitted: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut listed_roots: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    for (path, real) in candidates {
        let key = path.canonicalize().unwrap_or_else(|_| path.clone());
        if !emitted.insert(key.clone()) {
            continue;
        }
        if real.starts_with(root) {
            if real == key {
                // The repository root itself, now listed: deeper worktree
                // dirs resolving to it become duplicates.
                listed_roots.insert(real);
            } else if listed_roots.contains(&real) && key.starts_with(&real) {
                continue; // nested worktree of an already-listed repo
            }
        }
        let label = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        hits.push(Hit { path, label });
    }
    Ok((hits, skipped))
}

/// May the scan descend into this directory (deeper levels only)?
fn descend_ok(p: &Path) -> bool {
    match p.file_name().and_then(|n| n.to_str()) {
        Some(name) => !name.starts_with('.') && name != "node_modules" && name != "target",
        None => false,
    }
}

/// Real repository root behind a `.git` entry. `.git` directory → the dir
/// itself, but only with a `HEAD` inside: an empty `.git` (a stale leftover
/// like `/tmp/.git`) is NOT a repository. `.git` file (`gitdir: <target>`)
/// is classified by the gitdir's shape — the gitdir's own `HEAD` must exist
/// in every case (a vanished gitdir means a stale worktree):
/// - the gitdir carries a `commondir` file → it is a linked-worktree gitdir;
///   git's authoritative family anchor resolves to the common gitdir, whose
///   shape names the root: `<main>/.git` → the main worktree is its parent,
///   anything else (a bare repo like `<x>/proj.git`) IS the root itself;
/// - anything else → submodule (`/.git/modules/`) or separate-git-dir
///   (`gitdir: <path>`): the dir holding this `.git` file is its own
///   repository root, its storage just lives elsewhere.
///
/// Canonicalized; `None` when no repository lives here — the dir then is
/// neither an anchor nor a scan candidate.
fn real_root(dir: &Path) -> Option<PathBuf> {
    let dot = dir.join(".git");
    if fs::metadata(&dot).ok()?.is_dir() {
        if !dot.join("HEAD").exists() {
            return None;
        }
        return dir.canonicalize().ok();
    }
    let content = fs::read_to_string(&dot).ok()?;
    let target = content.strip_prefix("gitdir:")?.trim();
    let gitdir = if Path::new(target).is_absolute() {
        PathBuf::from(target)
    } else {
        dir.join(target)
    };
    if !gitdir.join("HEAD").exists() {
        return None;
    }
    // commondir is git's own family link — path shapes cannot be trusted
    // (`/home/u/worktrees/proj.git/worktrees/wt1` nests under an unrelated
    // `worktrees` dir; only commondir knows the family anchor).
    if let Ok(rel) = fs::read_to_string(gitdir.join("commondir")) {
        let rel = rel.trim();
        let common = if Path::new(rel).is_absolute() {
            PathBuf::from(rel)
        } else {
            gitdir.join(rel)
        };
        let Ok(common) = common.canonicalize() else {
            return dir.canonicalize().ok();
        };
        // `<main>/.git` → the main worktree is the parent dir; a bare repo
        // (`proj.git`, HEAD+objects+refs directly inside) is the root itself.
        let root = if common.file_name() == Some(std::ffi::OsStr::new(".git")) {
            common.parent()?.to_path_buf()
        } else {
            common
        };
        return Some(root);
    }
    // Submodule or separate-git-dir: the dir itself.
    dir.canonicalize().ok()
}

/// Anchor for inside-repo mode: the root of the repository containing
/// `dir` — climbing up from any subdirectory; a linked worktree resolves
/// to its main repo (`real_root`). A bare repository has no `.git` entry —
/// the dir itself IS the gitdir (`HEAD` + `objects` + `refs`), so standing
/// inside it anchors the bare root and shows the whole bare+linked family.
/// `None` → not inside a repo → the caller falls back to scanning. Mirrors
/// `git worktree list`, which works from anywhere inside the repository.
fn anchor_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find_map(real_root)
        .or_else(|| bare_gitdir(dir).then(|| dir.canonicalize().ok()).flatten())
}

/// Bare-repo gitdir layout check: a directory that directly carries
/// `HEAD`, `objects` and `refs` (only reached for dirs WITHOUT a `.git`
/// entry — a normal repo's `.git` dir is handled by `real_root` first).
fn bare_gitdir(dir: &Path) -> bool {
    dir.join("HEAD").is_file() && dir.join("objects").is_dir() && dir.join("refs").is_dir()
}

/// Detached-gitdir layouts where `git worktree list` reports the GITDIR
/// path as the MAIN worktree row instead of the working dir: plain
/// `--separate-git-dir` repos AND submodules (`<super>/.git/modules/<name>`
/// reports the module gitdir). Common shape: the `.git` FILE's gitdir has
/// `HEAD`, carries no `commondir` link, and matches what git itself listed
/// as the main row (`entries[0]`) — trusting git's answer, not the path
/// shape: a gitdir under a dir coincidentally named `worktrees` (or any
/// other layout) must not be classified by string heuristics.
fn main_row_reports_gitdir(repo: &Path, entries: &[parse::WorktreeEntry]) -> bool {
    let Ok(content) = fs::read_to_string(repo.join(".git")) else {
        return false;
    };
    let Some(target) = content.strip_prefix("gitdir:").map(str::trim) else {
        return false;
    };
    let gitdir = if Path::new(target).is_absolute() {
        PathBuf::from(target)
    } else {
        repo.join(target)
    };
    if !gitdir.join("HEAD").exists() || gitdir.join("commondir").exists() {
        return false;
    }
    let Ok(gitdir) = gitdir.canonicalize() else {
        return false;
    };
    entries
        .first()
        .is_some_and(|e| e.path.canonicalize().map(|p| p == gitdir).unwrap_or(false))
}

/// `git worktree list` results per canonical family root: a folder scan can
/// reach one family through several hit dirs (a repo AND its worktrees), so
/// the whole run must ask git for the family listing only ONCE.
type FamilyCache = HashMap<PathBuf, std::sync::Arc<Vec<parse::WorktreeEntry>>>;

/// Cache key for a family's `worktree list`: the canonical FAMILY root —
/// the resolved main repo for classic layouts, the bare root for bare
/// families — NOT the hit dir itself: a folder scan reaches one family
/// through several hit dirs (`./repo`, `./side-a`, `./side-b`), and only a
/// shared key collapses them into one git invocation.
fn family_root(dir: &Path) -> PathBuf {
    real_root(dir)
        .or_else(|| bare_gitdir(dir).then(|| dir.canonicalize().ok()).flatten())
        .unwrap_or_else(|| dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf()))
}

/// The family's worktree listing for `repo`, loading through `families` on
/// first touch and serving later hits from the cache (keyed by the family
/// root, so `./repo` and `./sibling-wt` of one family share the entry).
fn family_entries(
    repo: &Path,
    families: &mut FamilyCache,
) -> Result<std::sync::Arc<Vec<parse::WorktreeEntry>>, LswError> {
    let key = family_root(repo);
    if let Some(entries) = families.get(&key) {
        return Ok(entries.clone());
    }
    let entries = std::sync::Arc::new(git::list_worktrees(repo)?);
    families.insert(key, entries.clone());
    Ok(entries)
}

/// The path to run family-wide queries against: the main worktree (first
/// `worktree list` entry). Used in the ANCHORED mode only — a folder scan
/// asks each group's own dir for its origin (see run). Falls back to the
/// hit dir when the main entry is unusable (e.g. its dir vanished).
fn main_worktree(family: &[parse::WorktreeEntry], repo: &Path) -> PathBuf {
    family
        .first()
        .filter(|e| e.bare || git::has_git(&e.path))
        .map(|e| e.path.clone())
        .unwrap_or_else(|| repo.to_path_buf())
}

/// All worktree rows of one repository. `scope` bounds the listing to the
/// repository's own subtree — scan mode (`Some(repo)`): sibling worktrees
/// outside the folder are the other groups' business, otherwise every group
/// would repeat the whole family. `None` = anchored run from inside a repo:
/// the whole `git worktree list` family shows, wherever it lives — that is
/// what git itself answers from anywhere inside the repository.
/// `detail` (`-bp`) fills `last` and the per-file dirty breakdown;
/// `symlinks` (`-s`) counts broken top-level symlinks per non-bare entry.
/// Returns the rows plus per-worktree diagnostics: a worktree whose status
/// fails (vanished gitdir, unreadable dir) emits a diagnostic and shows NO
/// row — a default status would lie ("clean") about an unreadable worktree.
/// Whole-repo failures (the `git worktree list` call itself) stay fatal via
/// `Err`.
fn collect_repo_rows(
    repo: &Path,
    scope: Option<&Path>,
    current_dir: &Path,
    home: Option<&Path>,
    detail: bool,
    symlinks: bool,
    families: &mut FamilyCache,
) -> Result<(Vec<render::Row>, Vec<String>), LswError> {
    let cached = family_entries(repo, families)?;
    // `git worktree list` for a `--separate-git-dir` repo reports the GITDIR
    // path (a bare gitdir — no `.git` entry inside) as its MAIN worktree row.
    // Re-point that one row at this group's dir so it survives the scan
    // subtree filter and the `*` marker lands where the user stands — and
    // ONLY that row, ONLY for the confirmed separate-git-dir shape: sibling
    // rows without a `.git` entry (pruned / moved worktrees) must keep their
    // recorded path, so a failed status keeps the row hidden instead of
    // being resurrected at the repo's place.
    let mut entries: Vec<parse::WorktreeEntry> = cached.iter().cloned().collect();
    if main_row_reports_gitdir(repo, &entries) {
        if let Some(main) = entries.first_mut() {
            if !main.bare && !git::has_git(&main.path) {
                main.path = repo.to_path_buf();
            }
        }
    }
    // The `*` marker goes to the INNERMOST worktree containing the current
    // directory: plain equality leaves every subdirectory unmarked, and
    // among nested candidates (repo ⊃ worktree) the deepest path wins.
    let current_wt: Option<PathBuf> = entries
        .iter()
        .filter_map(|e| e.path.canonicalize().ok())
        .filter(|p| current_dir.starts_with(p))
        .max_by_key(|p| p.as_os_str().len());
    let mut rows = Vec::with_capacity(entries.len());
    let mut errors = Vec::new();
    for entry in &entries {
        if let Some(scope) = scope {
            if entry.path != scope && !entry.path.starts_with(scope) {
                continue;
            }
        }
        // ONE `git status -b -z` per worktree: dirty count + upstream for
        // every mode, the per-file list only when `detail` (parse skips it
        // otherwise). Bare entries have no status of their own. A failing
        // worktree (vanished gitdir, unreadable dir) shows NO row — a
        // default status would lie ("clean"); the diagnostic reaches the
        // user via `--debug`.
        let probed = if entry.bare {
            Ok((WorktreeStatus::default(), Vec::new()))
        } else {
            git::status_of(&entry.path, detail)
        };
        let (status, files) = match probed {
            Ok(pair) => pair,
            Err(e) => {
                errors.push(format!("{}: {e}", entry.path.display()));
                continue;
            }
        };
        let current = entry
            .path
            .canonicalize()
            .map(|p| current_wt.as_deref() == Some(p.as_path()))
            .unwrap_or(false);
        // `-s`: top-level broken-symlink scan, only for real worktrees —
        // bare entries have no root to scan; empty keeps default runs
        // unchanged. One call feeds both the count and the name list.
        let broken_list = if symlinks && !entry.bare {
            git::broken_symlinks_of(&entry.path)
        } else {
            Vec::new()
        };
        let mut row = render::build_row(entry, &status, current, repo, home, None, broken_list);
        if detail && !entry.bare {
            row.last = git::last_commit(&entry.path).map(|(ts, subject)| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(ts);
                render::Last {
                    age: render::format_age(now.saturating_sub(ts)),
                    subject,
                }
            });
            if status.dirty_files > 0 {
                // numstat keys match the parsed status paths verbatim —
                // renames arrive as `old -> new` in both (-z, no quoting).
                let numstat: std::collections::HashMap<_, _> = git::numstat_of(&entry.path)
                    .into_iter()
                    .map(|(p, a, d)| (p, (a, d)))
                    .collect();
                row.files = files
                    .into_iter()
                    .map(|c| {
                        let letters: String = [c.x, c.y].iter().collect::<String>();
                        let letters = letters.trim_end().to_owned();
                        let (added, deleted) =
                            numstat.get(&c.path).copied().unwrap_or((None, None));
                        render::FileLine {
                            letters,
                            path: c.path,
                            added,
                            deleted,
                        }
                    })
                    .collect();
            }
        }
        rows.push(row);
    }
    Ok((rows, errors))
}

/// `$HOME` (unix) or `%USERPROFILE%` (windows).
fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = env::temp_dir().join(format!("lsw-scan-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn mkrepo(p: &Path) {
        // HEAD is what makes a `.git` directory a repository — an empty one
        // is a stale leftover (see real_root) and must never be an anchor.
        fs::create_dir_all(p.join(".git")).unwrap();
        fs::write(p.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    }

    fn mkworktree(p: &Path, real_root: &Path) {
        // Realistic worktree: the gitdir target must exist WITH its HEAD,
        // else real_root rejects the directory (stale or fake); commondir
        // is the authoritative family link git writes for linked worktrees.
        fs::create_dir_all(real_root.join(".git/worktrees/x")).unwrap();
        fs::write(
            real_root.join(".git/worktrees/x/HEAD"),
            "ref: refs/heads/main\n",
        )
        .unwrap();
        fs::write(real_root.join(".git/worktrees/x/commondir"), "../..\n").unwrap();
        fs::create_dir_all(p).unwrap();
        fs::write(
            p.join(".git"),
            format!("gitdir: {}\n", real_root.join(".git/worktrees/x").display()),
        )
        .unwrap();
    }

    /// Minimal bare-repo layout (no real git): a directory carrying
    /// `HEAD` + `objects` + `refs` IS a gitdir for anchor purposes.
    fn mkbare(p: &Path) {
        fs::create_dir_all(p.join("objects")).unwrap();
        fs::create_dir_all(p.join("refs")).unwrap();
        fs::write(p.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    }

    /// Linked worktree of a bare repo: `.git` file → `<bare>/worktrees/x`.
    fn mkbare_worktree(p: &Path, bare: &Path) {
        fs::create_dir_all(bare.join("worktrees/x")).unwrap();
        fs::write(bare.join("worktrees/x/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(bare.join("worktrees/x/commondir"), "../..\n").unwrap();
        fs::create_dir_all(p).unwrap();
        fs::write(
            p.join(".git"),
            format!("gitdir: {}\n", bare.join("worktrees/x").display()),
        )
        .unwrap();
    }

    fn labels(root: &Path, depth: usize) -> Vec<String> {
        scan_repos(root, depth)
            .unwrap()
            .0
            .into_iter()
            .map(|h| h.label)
            .collect()
    }

    fn args_of(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn unknown_long_flag_behaves_like_help() {
        assert!(matches!(parse_args(args_of(&["--foo"])), Action::Help));
    }

    #[test]
    fn unknown_short_flag_behaves_like_help() {
        assert!(matches!(parse_args(args_of(&["-x"])), Action::Help));
    }

    #[test]
    fn unknown_flag_inside_cluster_behaves_like_help() {
        assert!(matches!(parse_args(args_of(&["-bx"])), Action::Help));
    }

    #[test]
    fn unsupported_depth_behaves_like_help() {
        assert!(matches!(parse_args(args_of(&["-5"])), Action::Help));
    }

    #[test]
    fn help_flags_yield_help() {
        for a in ["--help", "-h"] {
            assert!(matches!(parse_args(args_of(&[a])), Action::Help));
        }
    }

    #[test]
    fn version_flags_yield_version() {
        for a in ["--version", "-V", "-v"] {
            assert!(matches!(parse_args(args_of(&[a])), Action::Version));
        }
    }

    #[test]
    fn known_flags_and_path_parse_unchanged() {
        let Action::Scan(a) = parse_args(args_of(&["-bp", "-2", "some/path"])) else {
            panic!("expected Scan");
        };
        assert!(a.blocks && a.print_files && !a.symlinks && !a.no_icons && !a.debug);
        assert_eq!(a.depth, 2);
        assert_eq!(a.target, "some/path");
    }

    #[test]
    fn scan_empty_result_is_ok_not_error() {
        let root = tmpdir("empty");
        fs::create_dir_all(root.join("plain/nested")).unwrap();
        let (hits, skipped) = scan_repos(&root, 3).unwrap();
        assert!(hits.is_empty() && skipped.is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    // Permission-based skip relies on unix mode bits; the read_dir guard
    // below makes it a no-op as root, so unix-only is safe and portable.
    #[cfg(unix)]
    #[test]
    fn scan_unreadable_dir_is_skipped_not_fatal() {
        let root = tmpdir("perm");
        mkrepo(&root.join("real"));
        let locked = root.join("locked");
        fs::create_dir_all(&locked).unwrap();
        fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
        // Running as root would defeat the permission model — then read_dir
        // succeeds and there is nothing to assert about skipping.
        if fs::read_dir(&locked).is_err() {
            let (hits, skipped) = scan_repos(&root, 3).unwrap();
            assert_eq!(hits.len(), 1, "repo still found");
            assert_eq!(skipped.len(), 1, "locked dir reported as skipped");
        }
        let _ = fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o755));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scan_depth1_finds_only_top_level_repos() {
        let root = tmpdir("d1");
        mkrepo(&root.join("api"));
        fs::create_dir_all(root.join("team")).unwrap();
        mkrepo(&root.join("team/webapp"));
        assert_eq!(labels(&root, 1), vec!["api"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scan_depth2_labels_nested_path() {
        let root = tmpdir("d2");
        mkrepo(&root.join("team/webapp"));
        assert_eq!(labels(&root, 2), vec!["team/webapp"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scan_dedups_worktree_of_listed_repo() {
        // api is listed; api/nested-wt is a linked worktree of api → skipped.
        let root = tmpdir("dup");
        mkrepo(&root.join("api"));
        mkworktree(&root.join("api/nested-wt"), &root.join("api"));
        assert_eq!(labels(&root, 2), vec!["api"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scan_shows_sibling_worktrees_beside_listed_repo() {
        // Main clone beside its linked worktrees, all in one folder (the
        // owner's real layout): nothing may vanish — each sibling gets its
        // own group, the repo root its own.
        let root = tmpdir("sib-beside");
        mkrepo(&root.join("main"));
        mkworktree(&root.join("wt-a"), &root.join("main"));
        mkworktree(&root.join("wt-b"), &root.join("main"));
        assert_eq!(labels(&root, 1), vec!["main", "wt-a", "wt-b"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scan_sibling_groups_are_order_independent() {
        // "another_tasks" sorts before the real root "crm": a worktree that
        // escapes the dedup by luck must not change what survives. Repro of
        // supports/support_tasks disappearing.
        let root = tmpdir("sib-order");
        mkrepo(&root.join("crm"));
        mkworktree(&root.join("another_tasks"), &root.join("crm"));
        mkworktree(&root.join("supports"), &root.join("crm"));
        mkworktree(&root.join("support_tasks"), &root.join("crm"));
        // Byte-sort order: '_' (0x5F) < 's', so support_tasks precedes supports.
        assert_eq!(
            labels(&root, 1),
            vec!["another_tasks", "crm", "support_tasks", "supports"]
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scan_keeps_sibling_worktrees_of_outside_repo() {
        // crm layout: worktree siblings whose real root is outside the scan.
        let outside = tmpdir("outside");
        mkrepo(&outside.join("real"));
        let root = tmpdir("sib");
        mkworktree(&root.join("wta"), &outside.join("real"));
        mkworktree(&root.join("wtb"), &outside.join("real"));
        assert_eq!(labels(&root, 1), vec!["wta", "wtb"]);
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&outside).unwrap();
    }

    #[test]
    fn scan_finds_nested_repo_inside_repo_and_skips_junk() {
        let root = tmpdir("nest");
        mkrepo(&root.join("outer"));
        mkrepo(&root.join("outer/inner"));
        mkrepo(&root.join("outer/node_modules/junk"));
        mkrepo(&root.join("outer/.cache/hidden-junk"));
        assert_eq!(labels(&root, 3), vec!["outer", "outer/inner"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scan_skips_stale_worktrees() {
        // .git file pointing to a vanished gitdir (repo moved/deleted):
        // silently skipped — no group, no error spam.
        let root = tmpdir("stale");
        mkrepo(&root.join("gone"));
        mkworktree(&root.join("wt"), &root.join("gone"));
        fs::remove_dir_all(root.join("gone")).unwrap();
        // Only a stale worktree left → empty result, not an error.
        let (hits, _skipped) = scan_repos(&root, 2).unwrap();
        assert!(hits.is_empty(), "stale worktree must be skipped");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn real_root_resolves_worktree_gitdir_file() {
        let root = tmpdir("rr");
        mkrepo(&root.join("real"));
        let wt = root.join("wt");
        mkworktree(&wt, &root.join("real"));
        assert_eq!(
            real_root(&wt),
            Some(root.join("real").canonicalize().unwrap())
        );
        assert_eq!(
            real_root(&root.join("real")),
            Some(root.join("real").canonicalize().unwrap())
        );
        fs::write(wt.join(".git"), "gitdir: ../real/.git/worktrees/x\n").unwrap();
        assert_eq!(
            real_root(&wt),
            Some(root.join("real").canonicalize().unwrap())
        );
        fs::write(wt.join(".git"), "gitdir: /somewhere/.git/modules/sub\n").unwrap();
        assert_eq!(real_root(&wt), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn anchor_root_climbs_from_subdirectory() {
        // Inside a repo, any depth: anchor = the repo root (git's semantics).
        let root = tmpdir("anchor-sub");
        mkrepo(&root.join("crm"));
        let sub = root.join("crm/docs/tasks");
        fs::create_dir_all(&sub).unwrap();
        assert_eq!(
            anchor_root(&sub),
            Some(root.join("crm").canonicalize().unwrap())
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn anchor_root_of_linked_worktree_is_main_repo() {
        // `.wt/fix-1` inside `crm`: the family anchor is `crm`, not the wt.
        let root = tmpdir("anchor-wt");
        mkrepo(&root.join("crm"));
        let wt = root.join("crm/.wt/fix-1");
        mkworktree(&wt, &root.join("crm"));
        assert_eq!(
            anchor_root(&wt),
            Some(root.join("crm").canonicalize().unwrap())
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn anchor_root_none_outside_repo() {
        let root = tmpdir("anchor-out");
        assert_eq!(anchor_root(&root.join("plain/deep")), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn real_root_rejects_empty_git_dir() {
        // The /tmp/.git pathology: an EMPTY `.git` directory (no HEAD) is a
        // leftover, not a repository — neither anchor nor scan candidate.
        let root = tmpdir("empty-git");
        fs::create_dir(root.join(".git")).unwrap();
        assert_eq!(real_root(&root), None);
        assert_eq!(anchor_root(&root), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn anchor_skips_ancestor_with_empty_git_dir() {
        // A plain dir with a hostile empty `.git` above the cwd must not
        // capture the anchor: the climb simply passes through.
        let root = tmpdir("hostile-anc");
        fs::create_dir(root.join(".git")).unwrap();
        let deep = root.join("plain/deep");
        fs::create_dir_all(&deep).unwrap();
        assert_eq!(anchor_root(&deep), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn real_root_submodule_gitdir_is_own_root() {
        // Submodule: `.git` file → `<super>/.git/modules/<name>`; the dir
        // holding the `.git` file is its OWN repository root.
        let root = tmpdir("submod");
        let parent = root.join("super");
        fs::create_dir_all(parent.join(".git/modules/module")).unwrap();
        fs::write(parent.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            parent.join(".git/modules/module/HEAD"),
            "ref: refs/heads/main\n",
        )
        .unwrap();
        let module = parent.join("module");
        fs::create_dir(&module).unwrap();
        fs::write(module.join(".git"), "gitdir: ../.git/modules/module\n").unwrap();
        let module = module.canonicalize().unwrap();
        assert_eq!(real_root(&module), Some(module.clone()));
        assert_eq!(anchor_root(&module), Some(module.clone()));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn real_root_separate_git_dir_is_own_root() {
        // `git init --separate-git-dir=admin dir`: the `.git` file points to
        // a gitdir with no worktree/modules pattern — the dir itself is the
        // repository root.
        let root = tmpdir("sep");
        let admin = root.join("admin");
        fs::create_dir_all(&admin).unwrap();
        fs::write(admin.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let dir = root.join("separate");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        let dir = dir.canonicalize().unwrap();
        assert_eq!(real_root(&dir), Some(dir.clone()));
        assert_eq!(anchor_root(&dir), Some(dir.clone()));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn real_root_bare_worktree_resolves_to_bare_root() {
        // Linked worktree of a BARE repo: gitdir `<bare>/worktrees/<name>`
        // has no `/.git/` segment — the root is the bare repo itself, and
        // standing inside the bare dir anchors the bare repo too.
        let root = tmpdir("bare-rr");
        mkbare(&root.join("real.git"));
        let bare = root.join("real.git").canonicalize().unwrap();
        let wta = root.join("wta");
        mkbare_worktree(&wta, &bare);
        assert_eq!(real_root(&wta), Some(bare.clone()));
        assert_eq!(anchor_root(&wta), Some(bare.clone()));
        assert_eq!(anchor_root(&bare), Some(bare.clone()));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn real_root_resolves_family_via_commondir_not_string_match() {
        // A bare repo STORED under a dir named `worktrees`
        // (`<root>/worktrees/proj.git`): the linked worktree's gitdir then
        // contains TWO `/worktrees/` segments. Cutting at the first one
        // yields the unrelated parent — the authoritative `commondir` file
        // must decide the family root instead.
        let root = tmpdir("commondir-bare");
        let bare = root.join("worktrees/proj.git");
        mkbare(&bare);
        let wta = root.join("wta");
        mkbare_worktree(&wta, &bare);
        let bare = bare.canonicalize().unwrap();
        assert_eq!(real_root(&wta), Some(bare.clone()));
        assert_eq!(anchor_root(&wta), Some(bare.clone()));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scan_keeps_linked_worktree_of_outside_bare_repo() {
        // Bare variant of scan_keeps_sibling_worktrees_of_outside_repo: the
        // linked worktrees of a bare repo outside the scan get their own
        // groups — the bare root outside the scan must not swallow them.
        let outside = tmpdir("bare-outside");
        mkbare(&outside.join("real.git"));
        let bare = outside.join("real.git").canonicalize().unwrap();
        let root = tmpdir("bare-sib");
        let wta = root.join("wta");
        mkbare_worktree(&wta, &bare);
        assert_eq!(labels(&root, 1), vec!["wta"]);
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&outside).unwrap();
    }

    // --- Real-git helpers: the family view depends on actual
    // `git worktree list` output, which the fs-only fakes can't express.

    /// Serializes real-git tests: `git::git_calls` is a process-global
    /// counter — parallel tests would pollute each other's deltas.
    static GIT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn rgit(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// The 0.1.7 report layout: `proj/` (one commit) + `../wt-a` + `../wt-b`
    /// — linked worktrees OUTSIDE the repo folder.
    fn real_repo_with_siblings(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = tmpdir(name);
        let proj = root.join("proj");
        fs::create_dir_all(&proj).unwrap();
        rgit(&proj, &["init", "-q"]);
        fs::write(proj.join("f.txt"), "x").unwrap();
        rgit(&proj, &["add", "."]);
        rgit(
            &proj,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "init",
            ],
        );
        for b in ["a", "b"] {
            let wt = root.join(format!("wt-{b}"));
            rgit(
                &proj,
                &["worktree", "add", "-q", "-b", b, wt.to_str().unwrap()],
            );
        }
        (proj, root.join("wt-a"), root.join("wt-b"))
    }

    #[test]
    fn anchored_run_shows_sibling_worktrees_outside_repo_folder() {
        // The 0.1.7 report: anchored run sees only ./proj — wt-a/wt-b are
        // dropped by the subtree filter, the current worktree is invisible.
        let (proj, wta, _wtb) = real_repo_with_siblings("anchor-family");
        let _guard = GIT_LOCK.lock().unwrap();
        let (proj, wta) = (proj.canonicalize().unwrap(), wta.canonicalize().unwrap());
        let (rows, errors) =
            collect_repo_rows(&proj, None, &wta, None, false, false, &mut HashMap::new()).unwrap();
        assert!(errors.is_empty(), "healthy family: no diagnostics");
        assert_eq!(rows.len(), 3, "anchored run must list the whole family");
        let a = rows
            .iter()
            .find(|r| r.branch == "a")
            .expect("branch a listed");
        assert!(a.current, "current worktree must carry the * marker");
    }

    #[test]
    fn scan_group_keeps_only_its_own_subtree() {
        // Scan guard: a group shows its own folder only — siblings outside
        // it are the other groups' business (v0.1.4 semantics, no dup rows).
        let (proj, _wta, _wtb) = real_repo_with_siblings("scan-family");
        let _guard = GIT_LOCK.lock().unwrap();
        let proj = proj.canonicalize().unwrap();
        let (rows, errors) = collect_repo_rows(
            &proj,
            Some(&proj),
            &proj,
            None,
            false,
            false,
            &mut HashMap::new(),
        )
        .unwrap();
        assert!(errors.is_empty());
        assert_eq!(rows.len(), 1, "scan group = the repo folder itself");
    }

    #[test]
    fn bare_family_lists_bare_and_linked_from_inside_bare() {
        // Inside a bare repo: the whole bare+linked family, anchored at the
        // bare root; a linked worktree resolves to the bare root as well.
        let root = tmpdir("bare-family");
        let _guard = GIT_LOCK.lock().unwrap();
        let seed = root.join("seed");
        fs::create_dir_all(&seed).unwrap();
        rgit(&seed, &["init", "-q", "-b", "main"]);
        fs::write(seed.join("f.txt"), "x").unwrap();
        rgit(&seed, &["add", "."]);
        rgit(
            &seed,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "init",
            ],
        );
        let bare = root.join("bare.git");
        rgit(
            &seed,
            &["clone", "-q", "--bare", ".", bare.to_str().unwrap()],
        );
        let wta = root.join("wta");
        rgit(
            &bare,
            &["worktree", "add", "-q", "-b", "a", wta.to_str().unwrap()],
        );
        let (bare, wta) = (bare.canonicalize().unwrap(), wta.canonicalize().unwrap());
        assert_eq!(
            anchor_root(&bare),
            Some(bare.clone()),
            "inside bare: anchor = bare root"
        );
        assert_eq!(
            anchor_root(&wta),
            Some(bare.clone()),
            "linked wt anchors at bare root"
        );
        let (rows, errors) =
            collect_repo_rows(&bare, None, &bare, None, false, false, &mut HashMap::new()).unwrap();
        assert!(errors.is_empty(), "healthy family: no diagnostics");
        assert_eq!(rows.len(), 2, "bare entry + linked worktree");
        assert!(
            rows.iter().any(|r| r.branch == "a"),
            "linked worktree listed"
        );
        assert!(
            rows.iter()
                .any(|r| r.state.iter().any(|s| matches!(s, render::StateSeg::Bare))),
            "bare entry listed"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn worktree_list_runs_once_per_family() {
        // One family = ONE `git worktree list` even across repeated collects
        // (cache keyed by canonical root); statuses still run per worktree.
        let (proj, wta, _wtb) = real_repo_with_siblings("cache-family");
        let _guard = GIT_LOCK.lock().unwrap();
        let (proj, wta) = (proj.canonicalize().unwrap(), wta.canonicalize().unwrap());
        let mut families = HashMap::new();
        let before = git::git_calls();
        collect_repo_rows(&proj, None, &wta, None, false, false, &mut families).unwrap();
        let after_first = git::git_calls();
        collect_repo_rows(&proj, None, &wta, None, false, false, &mut families).unwrap();
        let after_second = git::git_calls();
        assert_eq!(after_first - before, 4, "1 worktree list + 3 statuses");
        assert_eq!(
            after_second - after_first,
            3,
            "statuses only — list came from cache"
        );
    }
}
