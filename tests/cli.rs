use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn command(program: &str, dir: &Path, args: &[&str]) -> String {
    let output = Command::new(program)
        .args(args)
        .current_dir(dir)
        .env("NO_ICONS", "1")
        .env("COLUMNS", "150")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}
fn git(dir: &Path, args: &[&str]) {
    command("git", dir, args);
}
fn lsw(dir: &Path, args: &[&str]) -> String {
    command(env!("CARGO_BIN_EXE_lsw"), dir, args)
}
/// lsw with extra env vars; returns (stdout, stderr) — for diagnostics and
/// GIT_TRACE2_EVENT based invocation counting.
fn lsw_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> (String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_lsw"));
    cmd.args(args)
        .current_dir(dir)
        .env("NO_ICONS", "1")
        .env("COLUMNS", "150")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}
fn fixture(name: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("lsw-cli-{name}-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let f = Fixture(root);
    git(&f.0, &["init", "-q", "-b", "primary", "repo"]);
    let repo = f.0.join("repo");
    for name in ["a b", "файл", "old"] {
        fs::write(repo.join(name), "first\n").unwrap();
    }
    git(&repo, &["add", "."]);
    git(
        &repo,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "init",
        ],
    );
    f
}

#[test]
fn hides_credentials_in_both_views() {
    let f = fixture("origin");
    let repo = f.0.join("repo");
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://user:dummy@example.invalid/team/app.git?token=hidden",
        ],
    );
    for flags in [&[][..], &["-b"][..]] {
        let out = lsw(&repo, flags);
        assert!(
            out.contains("example.invalid/team/app")
                && !out.contains("dummy")
                && !out.contains("hidden"),
            "{out}"
        );
    }
}
#[test]
fn unavailable_sibling_does_not_hide_healthy_rows() {
    let f = fixture("missing");
    let repo = f.0.join("repo");
    git(&repo, &["worktree", "add", "-qb", "side", "../side"]);
    fs::rename(f.0.join("side"), f.0.join("moved")).unwrap();
    // Diagnostics go to stderr (--debug only); capture both streams here.
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_lsw"))
            .args(args)
            .current_dir(&repo)
            .env("NO_ICONS", "1")
            .env("COLUMNS", "150")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    // Broken sibling: invisible and silent; healthy sibling stays visible.
    let (out, err) = run(&[]);
    assert!(out.contains("primary"), "{out}");
    assert!(!out.contains("side") && !out.contains("moved"), "{out}");
    assert!(err.is_empty(), "{err}");
    // --debug surfaces the diagnostic for the broken worktree only.
    let (dbg, dbg_err) = run(&["--debug"]);
    assert!(dbg.contains("primary"), "{dbg}");
    assert!(!dbg.contains("moved"), "{dbg}");
    assert!(
        dbg_err.contains("lsw:") && dbg_err.contains("side"),
        "{dbg_err}"
    );
}
#[test]
fn marks_only_innermost_worktree() {
    let f = fixture("nested");
    let repo = f.0.join("repo");
    git(&repo, &["worktree", "add", "-qb", "side", ".wt/side"]);
    let sub = repo.join(".wt/side/docs");
    fs::create_dir(&sub).unwrap();
    let out = lsw(&sub, &[]);
    assert!(
        out.contains("primary") && out.contains("* side") && out.matches('*').count() == 1,
        "{out}"
    );
}
#[test]
fn detailed_paths_and_renames() {
    let f = fixture("paths");
    let repo = f.0.join("repo");
    for name in ["a b", "файл"] {
        fs::write(repo.join(name), "first\nsecond\n").unwrap();
    }
    git(&repo, &["mv", "old", "new name"]);
    let out = lsw(&repo, &["-bp"]);
    assert!(
        out.contains("3 dirty")
            && out.contains("old -> new name")
            && out.matches("+1 −0").count() == 2
            && out.contains("файл"),
        "{out}"
    );
}
#[test]
fn folder_scan_and_separate_git_dir() {
    // The repo lives under a dir NAMED `worktrees`, so its gitdir is
    // `/…/worktrees/admin` — a path shape that must not be mistaken for a
    // linked-worktree gitdir; the main row of `worktree list` decides.
    let f = fixture("separate");
    let wt = f.0.join("worktrees");
    fs::create_dir(&wt).unwrap();
    git(
        &wt,
        &[
            "init",
            "-q",
            "-b",
            "independent",
            "--separate-git-dir=admin",
            "separate",
        ],
    );
    let out = lsw(&f.0, &["-2"]);
    assert!(
        out.contains("primary") && out.contains("independent"),
        "{out}"
    );
    assert!(lsw(&wt.join("separate"), &[]).contains("* independent"));
}
#[test]
fn submodule_uses_its_own_repository() {
    let f = fixture("module");
    let repo = f.0.join("repo");
    git(
        &repo,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            "./",
            "module",
        ],
    );
    let sub = repo.join("module");
    git(&sub, &["checkout", "-qb", "inner"]);
    let out = lsw(&sub, &[]);
    assert!(out.contains("* inner") && !out.contains("primary"), "{out}");
}
#[test]
fn empty_git_dir_is_not_a_repository() {
    // The /tmp/.git pathology: an EMPTY `.git` directory (no HEAD) at the
    // scan root must not capture the run as a fake repository — the real
    // repo below it is still found.
    let f = fixture("hostile");
    fs::create_dir(f.0.join(".git")).unwrap();
    let out = lsw(&f.0, &[]);
    assert!(out.contains("primary"), "{out}");
}
#[test]
fn scan_shows_each_group_its_own_worktree_config_origin() {
    // extensions.worktreeConfig: in a folder scan every group IS its own
    // origin holder — the side worktree's --worktree remote.origin.url must
    // surface on its group, not be overwritten by the family main's remote.
    let f = fixture("wtorigin");
    let repo = f.0.join("repo");
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://example.invalid/team/main.git",
        ],
    );
    git(&repo, &["worktree", "add", "-qb", "side", "../side"]);
    let side = f.0.join("side");
    git(&side, &["config", "extensions.worktreeConfig", "true"]);
    git(
        &side,
        &[
            "config",
            "--worktree",
            "remote.origin.url",
            "https://example.invalid/team/side.git",
        ],
    );
    let out = lsw(&f.0, &["-b"]);
    assert!(out.contains("team/main"), "{out}");
    assert!(out.contains("team/side"), "{out}");
}
#[test]
fn anchored_ignores_worktree_config_origin() {
    // Inside a repo the whole family shares one remote: ask the MAIN
    // worktree — a linked worktree's --worktree override must not leak in.
    let f = fixture("wtanchor");
    let repo = f.0.join("repo");
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://example.invalid/team/main.git",
        ],
    );
    git(&repo, &["worktree", "add", "-qb", "side", "../side"]);
    let side = f.0.join("side");
    git(&side, &["config", "extensions.worktreeConfig", "true"]);
    git(
        &side,
        &[
            "config",
            "--worktree",
            "remote.origin.url",
            "https://example.invalid/team/side.git",
        ],
    );
    let out = lsw(&repo, &["-b"]);
    assert!(out.contains("team/main"), "{out}");
    assert!(!out.contains("team/side"), "{out}");
}
#[test]
fn anchored_family_without_origin_shows_none() {
    // Main repo has NO origin; a linked worktree defines one via --worktree
    // config: the anchored family view must not grow a false shared origin.
    let f = fixture("wtorigin2");
    let repo = f.0.join("repo");
    git(&repo, &["worktree", "add", "-qb", "side", "../side"]);
    let side = f.0.join("side");
    git(&side, &["config", "extensions.worktreeConfig", "true"]);
    git(
        &side,
        &[
            "config",
            "--worktree",
            "remote.origin.url",
            "https://example.invalid/team/side.git",
        ],
    );
    let out = lsw(&repo, &["-b"]);
    assert!(!out.contains("example.invalid"), "{out}");
}
#[test]
fn scan_continues_past_broken_group() {
    // One ungit-able group (a `.git` dir with only HEAD — git refuses it)
    // must not kill the folder scan: the healthy group shows normally and
    // silently; --debug surfaces the diagnostic on stderr.
    let f = fixture("brokengroup");
    let broken = f.0.join("broken");
    fs::create_dir_all(broken.join(".git")).unwrap();
    fs::write(broken.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let (out, err) = lsw_env(&f.0, &[], &[]);
    assert!(out.contains("primary"), "{out}");
    assert!(!err.contains("lsw:"), "{err}");
    let (dbg, dbg_err) = lsw_env(&f.0, &["--debug"], &[]);
    assert!(dbg.contains("primary"), "{dbg}");
    assert!(
        dbg_err.contains("lsw:") && dbg_err.contains("broken"),
        "{dbg_err}"
    );
}
#[test]
fn prunable_sibling_path_is_not_substituted() {
    // A linked worktree INSIDE the repo whose `.git` entry was removed
    // (pruned/renamed state): the recorded path must stay — re-pointing it
    // at the repo would resurrect the row and double the `*` marker.
    let f = fixture("prunable");
    let repo = f.0.join("repo");
    git(&repo, &["worktree", "add", "-qb", "inner", "inner"]);
    fs::remove_file(repo.join("inner/.git")).unwrap();
    let out = lsw(&repo, &[]);
    assert!(out.contains("inner"), "{out}");
    assert_eq!(out.matches('*').count(), 1, "{out}");
}
#[test]
fn scan_runs_worktree_list_once_per_family() {
    // GIT_TRACE2_EVENT counts real git invocations: repo + two sibling
    // worktrees = 3 scan groups of ONE family → exactly ONE `worktree list`.
    let f = fixture("trace");
    let repo = f.0.join("repo");
    git(&repo, &["worktree", "add", "-qb", "side-a", "../side-a"]);
    git(&repo, &["worktree", "add", "-qb", "side-b", "../side-b"]);
    let trace = std::env::temp_dir().join(format!("lsw-trace-{}", std::process::id()));
    let _ = fs::remove_file(&trace);
    let _ = lsw_env(&f.0, &[], &[("GIT_TRACE2_EVENT", trace.to_str().unwrap())]);
    let log = fs::read_to_string(&trace).unwrap_or_default();
    let lists = log
        .lines()
        .filter(|l| l.contains("\"event\":\"start\"") && l.contains("\"worktree\",\"list\""))
        .count();
    assert_eq!(lists, 1, "trace:\n{log}");
    let _ = fs::remove_file(&trace);
}
#[cfg(unix)]
#[test]
fn status_does_not_refresh_index() {
    use std::os::unix::fs::MetadataExt;
    let f = fixture("locks");
    let repo = f.0.join("repo");
    let index = repo.join(".git/index");
    let before = fs::metadata(&index).unwrap().ino();
    fs::write(repo.join("old"), "first\n").unwrap();
    assert!(lsw(&repo, &["-bp"]).contains("clean"));
    assert_eq!(before, fs::metadata(index).unwrap().ino());
}
