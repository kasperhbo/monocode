//! Working-copy operations used by the native composer. Git protects dirty files;
//! these operations never force a checkout, stash, or discard changes.
pub mod naming;
mod remote;
pub mod report;
use serde::Deserialize;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{LazyLock, Mutex, PoisonError, RwLock},
};

#[derive(Clone, Debug, Deserialize)]
pub struct Branch {
    pub name: String,
    pub remote: Option<String>,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    pub path: String,
    pub branch: Option<String>,
    pub head: String,
    #[serde(alias = "isMain")]
    pub main: bool,
    pub missing: bool,
}
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub current: Option<String>,
    pub detached: bool,
    pub linked: bool,
    pub branches: Vec<Branch>,
    pub worktrees: Vec<Worktree>,
}
pub(crate) fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    if crate::files::remote::is_remote(cwd) {
        return Err("This isn’t available for projects on another machine yet.".into());
    }
    let mut command = Command::new("git");
    command
        .current_dir(cwd)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
    crate::process::configure_child(&mut command);
    let out = command
        .output()
        .map_err(|e| format!("Could not run Git: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}
/// Where a session's own paths stand against `HEAD`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionChanges {
    /// Some of the changes are in the index.
    pub staged: bool,
    /// Some of the changes, or untracked files, are only in the working tree.
    pub unstaged: bool,
}
impl SessionChanges {
    pub fn uncommitted(self) -> bool {
        self.staged || self.unstaged
    }
}
/// Whether any of `paths` has uncommitted changes, staged or not. Paths
/// outside the checkout count as clean. Never takes Git's index lock.
pub fn uncommitted(cwd: &Path, paths: &[String]) -> bool {
    session_changes(cwd, paths).uncommitted()
}
/// Which of `paths`' uncommitted changes are staged, as `uncommitted` reads them.
pub fn session_changes(cwd: &Path, paths: &[String]) -> SessionChanges {
    let mut changes = SessionChanges::default();
    if paths.is_empty() {
        return changes;
    }
    let Ok(root) = git(cwd, &["rev-parse", "--show-toplevel"]) else {
        return changes;
    };
    let root = Path::new(root.trim());
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_owned());
    let inside: Vec<String> = paths
        .iter()
        .filter(|path| !path.is_empty())
        .map(|path| crate::files::document::resolve_path(Path::new(path), cwd))
        // Resolve directory aliases even for deleted files, without following
        // a final symlink that Git tracks as a file in its own right.
        .map(|path| {
            path.parent()
                .and_then(|parent| std::fs::canonicalize(parent).ok())
                .zip(path.file_name())
                .map_or_else(|| path.clone(), |(parent, name)| parent.join(name))
        })
        .filter(|path| path.starts_with(&root) && path != &root)
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    if inside.is_empty() {
        return changes;
    }
    let mut args = vec![
        "--no-optional-locks",
        "--literal-pathspecs",
        "status",
        "--porcelain",
        "--untracked-files=all",
        "--",
    ];
    args.extend(inside.iter().map(String::as_str));
    let Ok(out) = git(&root, &args) else {
        return changes;
    };
    for line in out.lines() {
        let mut status = line.chars();
        let (Some(index), Some(tree)) = (status.next(), status.next()) else {
            continue;
        };
        changes.staged |= !matches!(index, ' ' | '?');
        changes.unstaged |= tree != ' ';
    }
    changes
}
/// `commit` is on the current branch but on no remote-tracking branch yet.
pub fn unpushed(cwd: &Path, commit: &str) -> bool {
    if commit.is_empty() || commit.starts_with('-') {
        return false;
    }
    let on_branch = git(cwd, &["symbolic-ref", "-q", "HEAD"]).is_ok()
        && git(cwd, &["merge-base", "--is-ancestor", commit, "HEAD"]).is_ok();
    on_branch
        && git(
            cwd,
            &["--no-optional-locks", "branch", "-r", "--contains", commit],
        )
        .is_ok_and(|out| out.trim().is_empty())
}
/// One file of a commit, as `git show --numstat` counts it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitFile {
    pub path: String,
    /// `None` for binary files.
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
}
/// The files `commit` changed against its first parent.
pub fn commit_files(cwd: &Path, commit: &str) -> Result<Vec<CommitFile>, String> {
    if commit.is_empty() || commit.starts_with('-') {
        return Err("Not a commit".into());
    }
    let out = git(
        cwd,
        &[
            "-c",
            "core.quotepath=false",
            "--no-optional-locks",
            "show",
            "--no-renames",
            "--numstat",
            "--format=",
            commit,
            "--",
        ],
    )?;
    Ok(out
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let additions = parts.next()?.parse().ok();
            let deletions = parts.next()?.parse().ok();
            let path = parts.next()?.to_owned();
            Some(CommitFile {
                path,
                additions,
                deletions,
            })
        })
        .collect())
}
pub fn snapshot(cwd: &Path) -> Result<Snapshot, String> {
    if crate::files::remote::is_remote(cwd) {
        return remote::snapshot(cwd);
    }
    let root = git(cwd, &["rev-parse", "--show-toplevel"])?;
    let current = git(cwd, &["symbolic-ref", "--short", "HEAD"])
        .ok()
        .map(|s| s.trim().to_owned());
    let detached = current.is_none();
    let current = current.or_else(|| {
        git(cwd, &["rev-parse", "--short", "HEAD"])
            .ok()
            .map(|s| s.trim().to_owned())
    });
    let trees = worktrees(cwd)?;
    let canonical = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
    let root = std::fs::canonicalize(root.trim()).unwrap_or(canonical);
    let linked = trees
        .iter()
        .any(|t| !t.main && std::fs::canonicalize(&t.path).ok().as_ref() == Some(&root));
    let branches = git(
        cwd,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)",
            "refs/heads/",
            "refs/remotes/",
        ],
    )?
    .lines()
    .filter_map(|line| {
        if let Some(name) = line.strip_prefix("refs/heads/") {
            Some(Branch {
                name: name.into(),
                remote: None,
            })
        } else {
            let (remote, name) = line.strip_prefix("refs/remotes/")?.split_once('/')?;
            (name != "HEAD").then(|| Branch {
                name: name.into(),
                remote: Some(remote.into()),
            })
        }
    })
    .collect();
    Ok(Snapshot {
        current,
        detached,
        linked,
        branches,
        worktrees: trees,
    })
}

/// Listing working copies does not require reading every local/remote branch.
pub fn worktrees(cwd: &Path) -> Result<Vec<Worktree>, String> {
    if crate::files::remote::is_remote(cwd) {
        return remote::worktrees(cwd);
    }
    let mut trees = Vec::new();
    let mut tree = Worktree::default();
    for field in git(cwd, &["worktree", "list", "--porcelain", "-z"])?.split('\0') {
        if field.is_empty() {
            if !tree.path.is_empty() {
                tree.main = trees.is_empty();
                tree.missing = !Path::new(&tree.path).is_dir();
                trees.push(std::mem::take(&mut tree));
            }
        } else if let Some(path) = field.strip_prefix("worktree ") {
            tree.path = path.into();
        } else if let Some(branch) = field.strip_prefix("branch refs/heads/") {
            tree.branch = Some(branch.into());
        } else if let Some(head) = field.strip_prefix("HEAD ") {
            tree.head = head.into();
        }
    }
    Ok(trees)
}
fn valid_branch(cwd: &Path, name: &str) -> Result<(), String> {
    if name.is_empty() || name.starts_with(['-', '@']) {
        return Err("Enter a valid branch name".into());
    }
    git(cwd, &["check-ref-format", "--branch", name]).map(|_| ())
}
pub fn checkout(cwd: &Path, branch: &Branch) -> Result<(), String> {
    if crate::files::remote::is_remote(cwd) {
        return remote::checkout(cwd, branch);
    }
    valid_branch(cwd, &branch.name)?;
    if let Some(remote) = &branch.remote {
        let reference = format!("{remote}/{}", branch.name);
        git(
            cwd,
            &["switch", "--track", "-c", &branch.name, "--", &reference],
        )?;
    } else {
        git(cwd, &["switch", "--", &branch.name])?;
    }
    Ok(())
}
pub fn create_branch(cwd: &Path, name: &str) -> Result<(), String> {
    if crate::files::remote::is_remote(cwd) {
        return remote::create_branch(cwd, name);
    }
    valid_branch(cwd, name)?;
    git(cwd, &["switch", "-c", name])?;
    Ok(())
}
pub fn create_worktree(cwd: &Path, base: &str, session: i64) -> Result<PathBuf, String> {
    if crate::files::remote::is_remote(cwd) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        return remote::create_worktree(
            cwd,
            &format!("mc/native-{session}-{stamp}"),
            Some(base),
            false,
        )
        .map(|tree| PathBuf::from(tree.path));
    }
    let state = snapshot(cwd)?;
    let main = state.worktrees.first().ok_or("No working copies found")?;
    let main = Path::new(&main.path);
    let parent = main.with_file_name(format!(
        "{}-worktrees",
        main.file_name().unwrap_or_default().to_string_lossy()
    ));
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let name = format!("mc/native-{session}-{stamp}");
    let path = parent.join(name.replace('/', "-"));
    let commit = git(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ],
    )?;
    std::fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
    git(
        cwd,
        &[
            "worktree",
            "add",
            "--no-track",
            "-b",
            &name,
            "--",
            &path.to_string_lossy(),
            commit.trim(),
        ],
    )?;
    Ok(path)
}

/// SidebarWorktreeSwitcher: create a named copy from the selected checkout's
/// HEAD, alongside the main project's other worktrees. Existing files and
/// branches are never replaced.
pub fn create_named_worktree(cwd: &Path, branch: &str) -> Result<Worktree, String> {
    create_project_worktree(cwd, branch, None, false)
}
pub fn create_project_worktree(
    cwd: &Path,
    branch: &str,
    base: Option<&str>,
    existing: bool,
) -> Result<Worktree, String> {
    if crate::files::remote::is_remote(cwd) {
        return remote::create_worktree(cwd, branch.trim(), base, existing);
    }
    let branch = branch.trim();
    valid_branch(cwd, branch)?;
    let state = snapshot(cwd)?;
    if state
        .worktrees
        .iter()
        .any(|tree| tree.branch.as_deref() == Some(branch))
    {
        return Err("This branch already has a working copy. Select it from the picker.".into());
    }
    let main = Path::new(
        &state
            .worktrees
            .first()
            .ok_or("No working copies found")?
            .path,
    );
    let parent = main.with_file_name(format!(
        "{}-worktrees",
        main.file_name().unwrap_or_default().to_string_lossy()
    ));
    let slug: String = branch
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let path = parent.join(slug);
    if path.exists() {
        return Err(format!(
            "{} already exists. Choose another branch name.",
            path.display()
        ));
    }
    let reference = if existing {
        format!("refs/heads/{branch}")
    } else {
        base.unwrap_or("HEAD").into()
    };
    let commit = git(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ],
    )?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    if existing {
        git(
            cwd,
            &["worktree", "add", "--", &path.to_string_lossy(), branch],
        )?;
    } else {
        git(
            cwd,
            &[
                "worktree",
                "add",
                "--no-track",
                "-b",
                branch,
                "--",
                &path.to_string_lossy(),
                commit.trim(),
            ],
        )?;
    }
    snapshot(cwd)?
        .worktrees
        .into_iter()
        .find(|tree| Path::new(&tree.path) == path)
        .ok_or_else(|| {
            "Worktree created, but could not be found. Refresh the working copies.".into()
        })
}
/// Fetch a pull request's commits, which are `source` on `remote`. Returns the
/// ref that has them, whether the local `branch` exists, and whether it is
/// behind them. A branch that has diverged from them is refused.
fn fetch_pull_request(
    cwd: &Path,
    remote: &str,
    source: &str,
    branch: &str,
) -> Result<(String, bool, bool), String> {
    valid_branch(cwd, branch)?;
    let local = format!("refs/heads/{branch}");
    let fetched = if source == local {
        format!("refs/remotes/{remote}/{branch}")
    } else {
        // Outside refs/remotes, where it would be listed as a branch.
        format!("refs/monocode/pull-requests/{branch}")
    };
    let refspec = format!("+{source}:{fetched}");
    crate::scm::git_checked(cwd, &["fetch", "--no-tags", "--", remote, &refspec])
        .map_err(|error| format!("Could not fetch the pull request's branch: {error}"))?;
    let contains = |branch: &str, commit: &str| {
        git(cwd, &["merge-base", "--is-ancestor", commit, branch]).is_ok()
    };
    let exists = git(cwd, &["show-ref", "--verify", "--quiet", &local]).is_ok();
    let behind = exists && !contains(&local, &fetched);
    if behind && !contains(&fetched, &local) {
        return Err(format!(
            "Your local branch {branch} has diverged from the pull request. Merge or rebase it, then try again."
        ));
    }
    Ok((fetched, exists, behind))
}
/// Only so a new branch can be pulled. A single-branch clone cannot track it,
/// and a fork's has no upstream: its commits are not on a remote branch here.
fn track_pull_request(cwd: &Path, branch: &str, fetched: &str) {
    let upstream = format!("--set-upstream-to={fetched}");
    let _ = git(cwd, &["branch", &upstream, "--", branch]);
}
/// The top folder of the working copy that has `path`, with aliases resolved.
pub fn checkout_root(path: &Path) -> PathBuf {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    path.ancestors()
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(&path)
        .to_owned()
}
/// The lock of the working copy that has `path`. Turns share it while they run,
/// and switching to another branch needs it alone.
pub fn checkout_lock(path: &Path) -> &'static RwLock<()> {
    static LOCKS: LazyLock<Mutex<HashMap<PathBuf, &'static RwLock<()>>>> =
        LazyLock::new(Default::default);
    LOCKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(checkout_root(path))
        // Never freed: there is one for each working copy used since the start.
        .or_insert_with(|| Box::leak(Box::default()))
}
/// Bring the checked out branch up to a pull request's commits, only ever
/// forward. Uncommitted changes and ignored files in the way refuse it.
fn fast_forward(cwd: &Path, fetched: &str) -> Result<(), String> {
    git(
        cwd,
        &[
            "merge",
            "--ff-only",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--quiet",
            fetched,
        ],
    )
    .map(drop)
}
/// Check out `branch` in `cwd` itself, with at least a pull request's commits.
/// Git refuses when this would overwrite uncommitted changes or ignored files.
pub fn switch_to_pull_request(
    cwd: &Path,
    remote: &str,
    source: &str,
    branch: &str,
) -> Result<(), String> {
    let (fetched, exists, _) = fetch_pull_request(cwd, remote, source, branch)?;
    let _alone = checkout_lock(cwd).try_write().map_err(|_| {
        "A session is working in this project folder. Stop it or let it finish, then switch the branch."
    })?;
    let local = format!("refs/heads/{branch}");
    let is_current = || git(cwd, &["symbolic-ref", "HEAD"]).is_ok_and(|head| head.trim() == local);
    // A failing post-checkout hook fails the command after the switch is done,
    // so the rest still has to happen before that is reported.
    let switch = |args: &[&str]| {
        let args = [&["switch", "--no-overwrite-ignore"], args].concat();
        match git(cwd, &args) {
            Err(error) if is_current() => Ok(Err(format!(
                "The project is now on {branch}, but Git reported a problem:\n{error}"
            ))),
            result => result.map(|_| Ok(())),
        }
    };
    if !exists {
        let switched = switch(&["--no-track", "-c", branch, "--", &fetched])?;
        track_pull_request(cwd, branch, &fetched);
        return switched;
    }
    let stay = is_current();
    let switched = if stay {
        Ok(())
    } else {
        switch(&["--", branch])?
    };
    // Also when it was not behind: it can have changed since it was compared.
    let Err(error) = fast_forward(cwd, &fetched) else {
        return switched;
    };
    if !stay {
        let _ = git(cwd, &["checkout", "--no-overwrite-ignore", "--quiet", "-"]);
        if is_current() {
            return Err(format!(
                "{error}\nThe project is now on {branch}, without the pull request's latest commits."
            ));
        }
    }
    Err(error)
}
/// The path of a working copy of `branch` with at least a pull request's
/// commits, which are `source` on `remote`: the one that has the branch
/// checked out, else a new one. An existing branch is only fast-forwarded.
pub fn pull_request_worktree(
    cwd: &Path,
    remote: &str,
    source: &str,
    branch: &str,
) -> Result<String, String> {
    let (fetched, exists, behind) = fetch_pull_request(cwd, remote, source, branch)?;
    let checked_out = worktrees(cwd)?
        .into_iter()
        .find(|tree| tree.branch.as_deref() == Some(branch));
    let tree = match checked_out {
        Some(tree) if tree.missing => {
            return Err(format!(
                "The working copy of {branch} is missing: {}. Restore it or run `git worktree prune`, then try again.",
                tree.path
            ))
        }
        Some(tree) => tree,
        None => create_project_worktree(cwd, branch, Some(&fetched), exists)?,
    };
    if behind {
        fast_forward(Path::new(&tree.path), &fetched)?;
    }
    if !exists {
        track_pull_request(cwd, branch, &fetched);
    }
    Ok(tree.path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uncommitted_only_checks_the_sessions_paths_staged_or_unstaged() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path().join("project");
        std::fs::create_dir(&cwd).unwrap();
        git(&cwd, &["init"]).unwrap();
        git(&cwd, &["config", "core.autocrlf", "false"]).unwrap();
        git(&cwd, &["config", "user.name", "Native test"]).unwrap();
        git(&cwd, &["config", "user.email", "native@example.invalid"]).unwrap();
        for name in ["a[1].rs", "a1.rs"] {
            std::fs::write(cwd.join(name), "base\n").unwrap();
        }
        assert!(uncommitted(&cwd, &["a[1].rs".into()]), "unborn repository");
        git(&cwd, &["add", "."]).unwrap();
        git(
            &cwd,
            &["-c", "commit.gpgsign=false", "commit", "-m", "Base"],
        )
        .unwrap();
        let own = vec![cwd.join("a[1].rs").to_string_lossy().into_owned()];
        let outside = temp
            .path()
            .join("outside.rs")
            .to_string_lossy()
            .into_owned();
        std::fs::write(&outside, "outside\n").unwrap();
        std::fs::write(cwd.join("a1.rs"), "another session\n").unwrap();
        assert!(!uncommitted(&cwd, &[]));
        assert!(
            !uncommitted(&cwd, &own),
            "pathspec metacharacters are literal"
        );
        assert!(!uncommitted(&cwd, std::slice::from_ref(&outside)));

        std::fs::write(cwd.join("a[1].rs"), "this session\n").unwrap();
        assert!(uncommitted(&cwd, &own));
        assert!(uncommitted(&cwd, &["./a[1].rs".into()]));
        assert!(uncommitted(&cwd, &[outside, own[0].clone()]));
        let nested = cwd.join("nested");
        std::fs::create_dir(&nested).unwrap();
        assert!(uncommitted(&nested, &["../a[1].rs".into()]));
        assert!(uncommitted(&nested, &own));

        git(&cwd, &["--literal-pathspecs", "add", "--", "a[1].rs"]).unwrap();
        assert!(uncommitted(&cwd, &own), "Stage is still uncommitted");
        git(
            &cwd,
            &["-c", "commit.gpgsign=false", "commit", "-m", "Own edits"],
        )
        .unwrap();
        assert!(!uncommitted(&cwd, &own), "other dirty files do not count");

        std::fs::remove_file(cwd.join("a[1].rs")).unwrap();
        assert!(uncommitted(&cwd, &own), "deleted paths still count");
        std::fs::write(cwd.join("a[1].rs"), "this session\n").unwrap();
        assert!(!uncommitted(&cwd, &own), "Undo clears the pill's condition");
        std::fs::write(cwd.join("new file.rs"), "new\n").unwrap();
        assert!(uncommitted(&cwd, &["new file.rs".into()]));
        git(&cwd, &["mv", "--", "a[1].rs", "renamed.rs"]).unwrap();
        assert!(uncommitted(&cwd, &own), "renamed source paths still count");
        assert!(uncommitted(&cwd, &["renamed.rs".into()]));
        assert!(!uncommitted(temp.path(), &own), "not a repository");
    }

    #[test]
    fn session_changes_split_staged_from_unstaged_and_track_pushes() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path().join("project");
        std::fs::create_dir(&cwd).unwrap();
        git(&cwd, &["init", "-b", "main"]).unwrap();
        git(&cwd, &["config", "core.autocrlf", "false"]).unwrap();
        git(&cwd, &["config", "user.name", "Native test"]).unwrap();
        git(&cwd, &["config", "user.email", "native@example.invalid"]).unwrap();
        git(&cwd, &["config", "commit.gpgsign", "false"]).unwrap();
        std::fs::write(cwd.join("a.rs"), "base\n").unwrap();
        git(&cwd, &["add", "."]).unwrap();
        git(&cwd, &["commit", "-m", "Base"]).unwrap();
        let own = vec!["a.rs".to_owned(), "new.rs".to_owned()];
        assert_eq!(session_changes(&cwd, &own), SessionChanges::default());

        std::fs::write(cwd.join("a.rs"), "edited\n").unwrap();
        std::fs::write(cwd.join("new.rs"), "new\n").unwrap();
        let changes = session_changes(&cwd, &own);
        assert!(!changes.staged && changes.unstaged);
        git(&cwd, &["add", "a.rs"]).unwrap();
        let changes = session_changes(&cwd, &own);
        assert!(changes.staged && changes.unstaged, "new.rs is untracked");
        git(&cwd, &["add", "new.rs"]).unwrap();
        let changes = session_changes(&cwd, &own);
        assert!(changes.staged && !changes.unstaged, "everything is staged");

        git(&cwd, &["commit", "-m", "Own edits"]).unwrap();
        let head = git(&cwd, &["rev-parse", "HEAD"]).unwrap().trim().to_owned();
        let files = commit_files(&cwd, &head).unwrap();
        assert_eq!(
            files,
            [
                CommitFile {
                    path: "a.rs".into(),
                    additions: Some(1),
                    deletions: Some(1),
                },
                CommitFile {
                    path: "new.rs".into(),
                    additions: Some(1),
                    deletions: Some(0),
                },
            ]
        );
        assert!(unpushed(&cwd, &head), "no remote has it yet");
        let remote = temp.path().join("remote.git");
        git(temp.path(), &["init", "--bare", remote.to_str().unwrap()]).unwrap();
        git(&cwd, &["remote", "add", "origin", remote.to_str().unwrap()]).unwrap();
        git(&cwd, &["push", "-u", "origin", "main"]).unwrap();
        assert!(!unpushed(&cwd, &head), "pushed");
        assert!(!unpushed(&cwd, "--all"));
    }

    #[test]
    fn sidebar_named_copies_preserve_dirty_files_and_refuse_collisions() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path().join("project");
        std::fs::create_dir(&cwd).unwrap();
        git(&cwd, &["init", "-b", "main"]).unwrap();
        git(&cwd, &["config", "core.autocrlf", "false"]).unwrap();
        std::fs::write(cwd.join("file"), "committed\n").unwrap();
        git(&cwd, &["add", "file"]).unwrap();
        git(
            &cwd,
            &[
                "-c",
                "user.name=Native test",
                "-c",
                "user.email=native@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                "Initial",
            ],
        )
        .unwrap();
        std::fs::write(cwd.join("file"), "unsaved checkout changes\n").unwrap();
        let tree = create_named_worktree(&cwd, "feature/sidebar").unwrap();
        assert_eq!(tree.branch.as_deref(), Some("feature/sidebar"));
        assert_eq!(
            Path::new(&tree.path).file_name().unwrap(),
            "feature-sidebar"
        );
        assert_eq!(
            std::fs::read_to_string(cwd.join("file")).unwrap(),
            "unsaved checkout changes\n"
        );
        assert_eq!(
            std::fs::read_to_string(Path::new(&tree.path).join("file")).unwrap(),
            "committed\n"
        );
        assert!(create_named_worktree(&cwd, "feature/sidebar")
            .unwrap_err()
            .contains("already has a working copy"));
        assert!(create_named_worktree(&cwd, "-invalid").is_err());
        let collision = temp.path().join("project-worktrees/collision");
        std::fs::create_dir(&collision).unwrap();
        std::fs::write(collision.join("keep"), "keep").unwrap();
        assert!(create_named_worktree(&cwd, "collision")
            .unwrap_err()
            .contains("already exists"));
        assert_eq!(
            std::fs::read_to_string(collision.join("keep")).unwrap(),
            "keep"
        );
    }
    #[test]
    fn working_copy_operations_preserve_dirty_files_and_track_remotes() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path().join("project");
        std::fs::create_dir(&cwd).unwrap();
        git(&cwd, &["init", "-b", "main"]).unwrap();
        git(&cwd, &["config", "core.autocrlf", "false"]).unwrap();
        git(&cwd, &["config", "user.name", "Native review"]).unwrap();
        git(&cwd, &["config", "user.email", "native@example.invalid"]).unwrap();
        std::fs::write(cwd.join("file"), "main\n").unwrap();
        git(&cwd, &["add", "file"]).unwrap();
        git(
            &cwd,
            &["-c", "commit.gpgsign=false", "commit", "-m", "Initial"],
        )
        .unwrap();
        create_branch(&cwd, "feature").unwrap();
        std::fs::write(cwd.join("file"), "feature\n").unwrap();
        git(&cwd, &["add", "file"]).unwrap();
        git(
            &cwd,
            &["-c", "commit.gpgsign=false", "commit", "-m", "Feature"],
        )
        .unwrap();
        checkout(
            &cwd,
            &Branch {
                name: "main".into(),
                remote: None,
            },
        )
        .unwrap();
        std::fs::write(cwd.join("file"), "my unsaved work\n").unwrap();
        assert!(checkout(
            &cwd,
            &Branch {
                name: "feature".into(),
                remote: None
            }
        )
        .is_err());
        assert_eq!(
            std::fs::read_to_string(cwd.join("file")).unwrap(),
            "my unsaved work\n"
        );
        assert_eq!(snapshot(&cwd).unwrap().current.as_deref(), Some("main"));
        let tree = create_worktree(&cwd, "feature", 7).unwrap();
        let state = snapshot(&tree).unwrap();
        assert!(state.linked);
        assert_eq!(state.worktrees.len(), 2);
        assert_eq!(
            std::fs::read_to_string(tree.join("file")).unwrap(),
            "feature\n"
        );
        git(&cwd, &["remote", "add", "origin", "/unused"]).unwrap();
        git(
            &cwd,
            &["update-ref", "refs/remotes/origin/remote-feature", "HEAD"],
        )
        .unwrap();
        checkout(
            &cwd,
            &Branch {
                name: "remote-feature".into(),
                remote: Some("origin".into()),
            },
        )
        .unwrap();
        assert_eq!(
            snapshot(&cwd).unwrap().current.as_deref(),
            Some("remote-feature")
        );
        assert_eq!(
            git(&cwd, &["rev-parse", "--abbrev-ref", "@{upstream}"])
                .unwrap()
                .trim(),
            "origin/remote-feature"
        );
        assert!(create_branch(&cwd, "--orphan").is_err());
    }

    /// A clone at `project` whose `origin` has `main` and a newer `feat/x`,
    /// and the author's checkout that can push more to it.
    fn pull_request_repo(root: &Path) -> (PathBuf, PathBuf) {
        let (remote, author, project) = (
            root.join("remote.git"),
            root.join("author"),
            root.join("project"),
        );
        git(root, &["init", "--bare", "-b", "main", "remote.git"]).unwrap();
        for clone in ["author", "project"] {
            git(root, &["clone", remote.to_str().unwrap(), clone]).unwrap();
            let clone = root.join(clone);
            git(&clone, &["config", "user.name", "Native test"]).unwrap();
            git(&clone, &["config", "user.email", "native@example.invalid"]).unwrap();
            git(&clone, &["config", "commit.gpgsign", "false"]).unwrap();
            git(&clone, &["config", "core.autocrlf", "false"]).unwrap();
            // It would report a success with the edits in conflict.
            git(&clone, &["config", "merge.autoStash", "true"]).unwrap();
        }
        git(&author, &["switch", "-C", "main"]).unwrap();
        commit(&author, "base");
        git(&author, &["push", "origin", "main"]).unwrap();
        git(&project, &["pull", "origin", "main"]).unwrap();
        git(&author, &["switch", "-c", "feat/x"]).unwrap();
        commit(&author, "feature");
        git(&author, &["push", "origin", "feat/x"]).unwrap();
        (author, project)
    }
    /// Commits `name` as a file, so a checkout shows which commits it has.
    fn commit(cwd: &Path, name: &str) {
        std::fs::write(cwd.join(name), name).unwrap();
        git(cwd, &["add", "--", name]).unwrap();
        git(cwd, &["commit", "-m", name]).unwrap();
    }
    fn open_feature(cwd: &Path) -> Result<String, String> {
        pull_request_worktree(cwd, "origin", "refs/heads/feat/x", "feat/x")
    }
    fn head(cwd: &Path) -> String {
        git(cwd, &["rev-parse", "HEAD"]).unwrap()
    }

    #[test]
    fn a_pull_request_opens_beside_the_main_checkout_and_follows_new_commits() {
        let temp = tempfile::tempdir().unwrap();
        let (author, project) = pull_request_repo(temp.path());
        std::fs::write(project.join("base"), "unsaved\n").unwrap();

        let path = open_feature(&project).unwrap();
        let tree = Path::new(&path);
        assert!(tree.join("feature").exists());
        assert_eq!(
            git(tree, &["rev-parse", "--abbrev-ref", "feat/x@{upstream}"])
                .unwrap()
                .trim(),
            "origin/feat/x"
        );
        assert_eq!(snapshot(&project).unwrap().current.as_deref(), Some("main"));
        assert_eq!(
            std::fs::read_to_string(project.join("base")).unwrap(),
            "unsaved\n"
        );

        commit(&author, "later");
        git(&author, &["push", "origin", "feat/x"]).unwrap();
        assert_eq!(
            open_feature(&project).unwrap(),
            path,
            "the worktree is reused"
        );
        assert_eq!(head(tree), head(&author));

        commit(tree, "local");
        let local = head(tree);
        assert_eq!(open_feature(&project).unwrap(), path);
        assert_eq!(head(tree), local, "unpushed commits stay");

        commit(&author, "conflicting");
        git(&author, &["push", "origin", "feat/x"]).unwrap();
        assert!(open_feature(&project).unwrap_err().contains("diverged"));
        assert_eq!(head(tree), local);
    }

    #[test]
    fn a_pull_request_uses_the_main_checkout_when_it_has_the_branch() {
        let temp = tempfile::tempdir().unwrap();
        let (author, project) = pull_request_repo(temp.path());
        git(&project, &["fetch", "origin"]).unwrap();
        git(&project, &["switch", "feat/x"]).unwrap();
        std::fs::write(project.join("base"), "unsaved\n").unwrap();

        let path = open_feature(&project).unwrap();
        assert!(Path::new(&path).join("base").exists());
        assert_eq!(worktrees(&project).unwrap().len(), 1);
        assert_eq!(worktrees(&project).unwrap()[0].path, path);

        std::fs::write(author.join("base"), "theirs\n").unwrap();
        git(&author, &["commit", "-a", "-m", "theirs"]).unwrap();
        git(&author, &["push", "origin", "feat/x"]).unwrap();
        let before = head(&project);
        assert!(
            open_feature(&project).is_err(),
            "it would overwrite the edit"
        );
        assert_eq!(head(&project), before);
        assert_eq!(
            std::fs::read_to_string(project.join("base")).unwrap(),
            "unsaved\n"
        );
    }

    #[test]
    fn switching_to_a_pull_request_keeps_edits_and_commits() {
        let temp = tempfile::tempdir().unwrap();
        let (author, project) = pull_request_repo(temp.path());
        let switch = || switch_to_pull_request(&project, "origin", "refs/heads/feat/x", "feat/x");
        let current = || snapshot(&project).unwrap().current.unwrap();
        let publish = |name: &str| {
            commit(&author, name);
            git(&author, &["push", "origin", "feat/x"]).unwrap();
        };
        let edited = || std::fs::read_to_string(project.join("base")).unwrap();
        std::fs::write(project.join("base"), "unsaved\n").unwrap();

        switch().unwrap();
        assert_eq!(
            (current(), head(&project)),
            ("feat/x".into(), head(&author))
        );
        assert_eq!(edited(), "unsaved\n");
        let upstream = ["rev-parse", "--abbrev-ref", "feat/x@{upstream}"];
        assert_eq!(git(&project, &upstream).unwrap().trim(), "origin/feat/x");
        assert_eq!(worktrees(&project).unwrap().len(), 1);

        // Behind, both when it is checked out and when it is not.
        publish("second");
        switch().unwrap();
        assert_eq!(head(&project), head(&author));
        publish("third");
        git(&project, &["switch", "main"]).unwrap();
        switch().unwrap();
        assert_eq!(
            (current(), head(&project)),
            ("feat/x".into(), head(&author))
        );

        commit(&project, "local");
        let local = head(&project);
        git(&project, &["switch", "main"]).unwrap();
        switch().unwrap();
        assert_eq!(head(&project), local, "unpushed commits stay");

        git(&project, &["switch", "main"]).unwrap();
        publish("fourth");
        assert!(switch().unwrap_err().contains("diverged"));
        assert_eq!((current(), edited()), ("main".into(), "unsaved\n".into()));
        assert_eq!(git(&project, &["rev-parse", "feat/x"]).unwrap(), local);
    }

    #[test]
    fn switching_to_a_pull_request_is_refused_as_a_whole() {
        let temp = tempfile::tempdir().unwrap();
        let (author, project) = pull_request_repo(temp.path());
        let switch = || switch_to_pull_request(&project, "origin", "refs/heads/feat/x", "feat/x");
        let before = head(&project);
        git(&project, &["branch", "feat/x", "origin/main"]).unwrap();
        std::fs::write(author.join("base"), "theirs\n").unwrap();
        git(&author, &["commit", "-a", "-m", "theirs"]).unwrap();
        git(&author, &["push", "origin", "feat/x"]).unwrap();
        std::fs::write(project.join("base"), "unsaved\n").unwrap();

        assert!(switch().is_err(), "it would overwrite the edit");
        assert_eq!(snapshot(&project).unwrap().current.as_deref(), Some("main"));
        assert_eq!(git(&project, &["rev-parse", "feat/x"]).unwrap(), before);
        assert_eq!(
            std::fs::read_to_string(project.join("base")).unwrap(),
            "unsaved\n"
        );

        let path = open_feature(&project).unwrap();
        let opened = head(Path::new(&path));
        let error = switch().unwrap_err();
        assert!(
            error.contains(&path),
            "another working copy has it: {error}"
        );
        assert_eq!(head(Path::new(&path)), opened);
        assert_eq!(head(&project), before);

        git(&project, &["checkout", "--", "base"]).unwrap();
        git(&project, &["worktree", "remove", &path]).unwrap();
        std::fs::create_dir(project.join("folder")).unwrap();
        let turn = checkout_lock(&project.join("folder")).read();
        assert!(switch().unwrap_err().contains("A session is working"));
        assert_eq!(snapshot(&project).unwrap().current.as_deref(), Some("main"));
        drop(turn);
        switch().unwrap();
        assert_eq!(head(&project), opened);
    }

    #[test]
    fn a_pull_request_never_replaces_an_ignored_file() {
        let temp = tempfile::tempdir().unwrap();
        let (author, project) = pull_request_repo(temp.path());
        let switch = || switch_to_pull_request(&project, "origin", "refs/heads/feat/x", "feat/x");
        let current = || snapshot(&project).unwrap().current.unwrap();
        let secret = project.join("local.env");
        let kept = || std::fs::read_to_string(&secret).unwrap() == "mine";
        std::fs::write(project.join(".git/info/exclude"), "local.env\n").unwrap();
        std::fs::write(&secret, "mine").unwrap();
        git(&project, &["check-ignore", "local.env"]).unwrap();
        git(&project, &["branch", "old", "origin/main"]).unwrap();
        commit(&author, "local.env");
        git(&author, &["push", "origin", "feat/x"]).unwrap();

        assert!(switch().is_err(), "a new branch");
        assert_eq!((current(), kept()), ("main".into(), true));

        git(&project, &["branch", "feat/x", "origin/feat/x"]).unwrap();
        assert!(switch().is_err(), "a branch that already has the file");
        assert_eq!((current(), kept()), ("main".into(), true));

        git(&project, &["branch", "-f", "feat/x", "old"]).unwrap();
        assert!(switch().is_err(), "a branch that is behind");
        assert_eq!((current(), kept()), ("main".into(), true));

        git(&project, &["switch", "feat/x"]).unwrap();
        assert!(switch().is_err(), "the checked out branch");
        assert!(open_feature(&project).is_err(), "its working copy");
        assert_eq!((current(), kept()), ("feat/x".into(), true));

        std::fs::remove_file(&secret).unwrap();
        switch().unwrap();
        assert_eq!(head(&project), head(&author));
    }

    #[test]
    fn switching_to_a_pull_request_knows_where_it_is() {
        let temp = tempfile::tempdir().unwrap();
        let (author, project) = pull_request_repo(temp.path());
        let switch = || switch_to_pull_request(&project, "origin", "refs/heads/feat/x", "feat/x");
        let hook = project.join(".git/hooks/post-checkout");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        git(&project, &["config", "core.hooksPath", ".git/hooks"]).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(git(&project, &["switch", "-c", "probe"]).is_err());
        assert!(switch().unwrap_err().contains("now on feat/x, but"));
        assert_eq!(head(&project), head(&author));
        let upstream = ["rev-parse", "--abbrev-ref", "feat/x@{upstream}"];
        assert_eq!(git(&project, &upstream).unwrap().trim(), "origin/feat/x");

        // A tag of the same name makes the short name ambiguous. The refused
        // update must not leave the branch it was already on.
        git(&project, &["update-ref", "refs/tags/feat/x", "HEAD"]).unwrap();
        std::fs::write(author.join("base"), "theirs\n").unwrap();
        git(&author, &["commit", "-a", "-m", "theirs"]).unwrap();
        git(&author, &["push", "origin", "feat/x"]).unwrap();
        std::fs::write(project.join("base"), "unsaved\n").unwrap();
        assert!(switch().is_err());
        assert_eq!(
            git(&project, &["symbolic-ref", "HEAD"]).unwrap().trim(),
            "refs/heads/feat/x"
        );
    }

    #[test]
    fn a_working_copy_is_known_from_any_folder_in_it() {
        let temp = tempfile::tempdir().unwrap();
        let (_, project) = pull_request_repo(temp.path());
        let tree = PathBuf::from(open_feature(&project).unwrap());
        for root in [&project, &tree] {
            let nested = root.join("a/b");
            std::fs::create_dir_all(&nested).unwrap();
            assert_eq!(checkout_root(&nested), std::fs::canonicalize(root).unwrap());
        }
        assert_ne!(checkout_root(&project), checkout_root(&tree));
    }

    #[test]
    fn a_diverged_local_branch_is_refused_and_left_alone() {
        let temp = tempfile::tempdir().unwrap();
        let (_, project) = pull_request_repo(temp.path());
        git(&project, &["switch", "-c", "feat/x"]).unwrap();
        commit(&project, "mine");
        let mine = head(&project);
        git(&project, &["switch", "main"]).unwrap();

        assert!(open_feature(&project).unwrap_err().contains("diverged"));
        assert_eq!(
            git(&project, &["rev-parse", "refs/heads/feat/x"]).unwrap(),
            mine
        );
        assert_eq!(worktrees(&project).unwrap().len(), 1);
    }

    #[test]
    fn a_fork_opens_from_the_pull_request_ref_and_never_from_a_branch_of_the_same_name() {
        let temp = tempfile::tempdir().unwrap();
        let (author, project) = pull_request_repo(temp.path());
        git(&author, &["push", "origin", "feat/x:refs/pull/12/head"]).unwrap();
        let main = head(&project);

        let path = pull_request_worktree(&project, "origin", "refs/pull/12/head", "pr-12").unwrap();
        assert_eq!(head(Path::new(&path)), head(&author));
        assert_eq!(head(&project), main);
        assert!(!snapshot(&project)
            .unwrap()
            .branches
            .iter()
            .any(|branch| branch.remote.is_some() && branch.name.contains("pr-12")));
    }

    #[test]
    fn unusable_pull_request_branches_leave_nothing_behind() {
        let temp = tempfile::tempdir().unwrap();
        let (_, project) = pull_request_repo(temp.path());
        for name in [
            "",
            "gone",
            "--upload-pack=touch x",
            "a:refs/heads/main",
            "@{-1}",
            "x*",
        ] {
            let source = format!("refs/heads/{name}");
            assert!(
                pull_request_worktree(&project, "origin", &source, name).is_err(),
                "{name}"
            );
        }
        assert_eq!(worktrees(&project).unwrap().len(), 1);
        assert_eq!(
            git(
                &project,
                &["for-each-ref", "--format=%(refname)", "refs/heads"]
            )
            .unwrap()
            .trim(),
            "refs/heads/main"
        );

        let path = open_feature(&project).unwrap();
        std::fs::remove_dir_all(&path).unwrap();
        assert!(open_feature(&project).unwrap_err().contains("missing"));
    }
}
