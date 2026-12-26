//! Worktrees: a task's own checkout on its own branch, and merging it back.
//! Run as the `git` CLI: worktrees, merges and rebases aren't covered by a
//! library (gitoxide), and git is the tool here.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0").output().map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let msg = if err.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_string() } else { err };
        return Err(format!("git {}: {msg}", args.first().unwrap_or(&"")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// `git` for the commits reagent makes itself (merges, squashes, rebases):
/// as reagent when git has no identity there (a fresh machine's user), so a
/// merge doesn't fail on "Please tell me who you are".
pub fn git_commit(dir: &Path, args: &[&str]) -> Result<String, String> {
    if git(dir, &["config", "user.email"]).is_ok_and(|e| !e.trim().is_empty()) {
        return git(dir, args);
    }
    tracing::info!(dir = %dir.display(), "git has no user.email here: committing as reagent <reagent@localhost>");
    let mut all = vec!["-c", "user.name=reagent", "-c", "user.email=reagent@localhost"];
    all.extend_from_slice(args);
    git(dir, &all)
}

pub fn is_repo(dir: &Path) -> bool {
    git(dir, &["rev-parse", "--git-dir"]).is_ok()
}

/// The repository's top folder.
pub fn top(dir: &Path) -> Result<PathBuf, String> {
    Ok(PathBuf::from(git(dir, &["rev-parse", "--show-toplevel"])?.trim()))
}

pub fn current_branch(dir: &Path) -> Result<String, String> {
    let b = git(dir, &["symbolic-ref", "--short", "-q", "HEAD"]).map(|s| s.trim().to_string()).unwrap_or_default();
    if b.is_empty() { Err("HEAD isn't on a branch (detached): give a base".into()) } else { Ok(b) }
}

/// A branch name made from a title: `reagent/fix-the-login`.
pub fn branch_for(title: &str, id: &str) -> String {
    let mut s: String = title.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    while s.contains("--") {
        s = s.replace("--", "-");
    }
    let s = s.trim_matches('-');
    let s: String = s.chars().take(40).collect();
    let short = &id[..id.len().min(6)];
    format!("reagent/{}{}{short}", s.trim_end_matches('-'), if s.is_empty() { "" } else { "-" })
}

/// Makes a worktree at `path` on a new `branch` from `base`.
pub fn add(repo: &Path, path: &Path, branch: &str, base: &str) -> Result<(), String> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    git(repo, &["worktree", "add", "-b", branch, &path.display().to_string(), base]).map(|_| ())
}

/// Makes a worktree at `path` on `branch`: the branch if there is one, else a new one from `base`.
pub fn add_on(repo: &Path, path: &Path, branch: &str, base: &str) -> Result<(), String> {
    if git(repo, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_err() {
        return add(repo, path, branch, base);
    }
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    git(repo, &["worktree", "add", &path.display().to_string(), branch]).map(|_| ())
}

/// The repository's worktrees (the main one first): their folder and branch (none: detached).
pub fn worktrees(repo: &Path) -> Result<Vec<(PathBuf, Option<String>)>, String> {
    let mut out: Vec<(PathBuf, Option<String>)> = vec![];
    for l in git(repo, &["worktree", "list", "--porcelain"])?.lines() {
        if let Some(p) = l.strip_prefix("worktree ") {
            out.push((PathBuf::from(p), None));
        } else if let (Some(b), Some(last)) = (l.strip_prefix("branch refs/heads/"), out.last_mut()) {
            last.1 = Some(b.to_string());
        }
    }
    Ok(out)
}

/// Keeps `.worktrees/` out of the repository's status (worktrees in the repo).
pub fn exclude_worktrees(repo: &Path) {
    let Ok(dir) = std::process::Command::new("git").arg("-C").arg(repo).args(["rev-parse", "--git-common-dir"]).output() else { return };
    let gd = PathBuf::from(String::from_utf8_lossy(&dir.stdout).trim());
    let gd = if gd.is_absolute() { gd } else { repo.join(gd) };
    let f = gd.join("info/exclude");
    let text = std::fs::read_to_string(&f).unwrap_or_default();
    if !text.lines().any(|l| l.trim() == "/.worktrees/") {
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        let _ = std::fs::write(&f, format!("{text}{}/.worktrees/\n", if text.is_empty() || text.ends_with('\n') { "" } else { "\n" }));
    }
}

/// `git status --short` in a worktree.
pub fn status(dir: &Path) -> Result<String, String> {
    git(dir, &["status", "--short", "--branch"])
}

/// What the worktree's branch (and its uncommitted changes) changed against `base`.
pub fn diff(dir: &Path, base: &str, stat: bool) -> Result<String, String> {
    let fork = git(dir, &["merge-base", base, "HEAD"])?.trim().to_string();
    let mut args = vec!["diff", "--no-color"];
    if stat {
        args.push("--stat");
    }
    args.push(&fork);
    git(dir, &args)
}

/// Commits the worktree's branch has that `base` hasn't.
pub fn ahead(dir: &Path, base: &str) -> Result<usize, String> {
    Ok(git(dir, &["rev-list", "--count", &format!("{base}..HEAD")])?.trim().parse().unwrap_or(0))
}

pub fn clean(dir: &Path) -> Result<bool, String> {
    Ok(git(dir, &["status", "--porcelain"])?.trim().is_empty())
}

/// Where `branch` is checked out, if anywhere.
pub fn checkout_of(repo: &Path, branch: &str) -> Result<Option<PathBuf>, String> {
    let list = git(repo, &["worktree", "list", "--porcelain"])?;
    let mut path = None;
    for l in list.lines() {
        if let Some(p) = l.strip_prefix("worktree ") {
            path = Some(PathBuf::from(p));
        } else if l.strip_prefix("branch refs/heads/") == Some(branch) {
            return Ok(path);
        }
    }
    Ok(None)
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    Merge,
    Squash,
    Rebase,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Merged {
    Done { commit: String },
    /// Nothing to merge.
    Nothing,
    Conflicts { files: Vec<String> },
}

fn conflicted(dir: &Path) -> Vec<String> {
    git(dir, &["diff", "--name-only", "--diff-filter=U"]).map(|s| s.lines().map(String::from).collect()).unwrap_or_default()
}

/// Merges the worktree `wt`'s branch into `base`. The worktree must be clean
/// (commit first). Conflicts are aborted and reported: they're resolved in
/// the worktree (merge `base` into it there) and merged again.
pub fn merge(repo: &Path, wt: &Path, branch: &str, base: &str, strategy: Strategy, message: &str) -> Result<Merged, String> {
    if !clean(wt)? {
        return Err("the worktree has uncommitted changes: commit them (or drop them) first".into());
    }
    if ahead(wt, base)? == 0 {
        return Ok(Merged::Nothing);
    }
    if strategy == Strategy::Rebase && let Err(e) = git_commit(wt, &["rebase", base]) {
        let files = conflicted(wt);
        let _ = git(wt, &["rebase", "--abort"]);
        return if files.is_empty() { Err(e) } else { Ok(Merged::Conflicts { files }) };
    }
    // Into a checkout of the base: the one there is, else a temporary one.
    let (target, temp) = match checkout_of(repo, base)? {
        Some(p) => (p, false),
        None => {
            let t = std::env::temp_dir().join(format!("reagent-merge-{}", uuid::Uuid::new_v4().simple()));
            git(repo, &["worktree", "add", &t.display().to_string(), base])?;
            (t, true)
        }
    };
    let result = (|| {
        // Untracked files don't stop a merge (git refuses itself if one would be overwritten).
        if !git(&target, &["status", "--porcelain", "--untracked-files=no"])?.trim().is_empty() {
            return Err(format!("{} (where {base} is checked out) has uncommitted changes: it can't take a merge now", target.display()));
        }
        let r = match strategy {
            Strategy::Merge => git_commit(&target, &["merge", "--no-ff", "-m", message, branch]),
            Strategy::Rebase => git(&target, &["merge", "--ff-only", branch]),
            Strategy::Squash => git(&target, &["merge", "--squash", branch]).and_then(|_| git_commit(&target, &["commit", "-m", message])),
        };
        if let Err(e) = r {
            let files = conflicted(&target);
            let _ = git(&target, &["merge", "--abort"]);
            let _ = git(&target, &["reset", "--merge"]);
            return if files.is_empty() { Err(e) } else { Ok(Merged::Conflicts { files }) };
        }
        Ok(Merged::Done { commit: git(&target, &["rev-parse", "--short", "HEAD"])?.trim().to_string() })
    })();
    if temp {
        let _ = git(repo, &["worktree", "remove", "--force", &target.display().to_string()]);
    }
    result
}

/// Removes a worktree and its branch. Refused while it has work not in
/// `base` (unmerged commits, uncommitted or untracked files) unless
/// `discard`: that work goes for good.
pub fn remove(repo: &Path, wt: &Path, branch: &str, base: &str, discard: bool) -> Result<(), String> {
    if !discard {
        let unmerged: usize = git(repo, &["rev-list", "--count", &format!("{base}..{branch}")])?.trim().parse().map_err(|e| format!("commits of {branch} not in {base}: {e}"))?;
        if unmerged > 0 {
            return Err(format!("{branch} has {unmerged} commit(s) not in {base}: merge them first, or discard them explicitly"));
        }
        if wt.is_dir() {
            let changed = git(wt, &["status", "--porcelain"])?.lines().count();
            if changed > 0 {
                return Err(format!("{} has {changed} uncommitted or untracked file(s): commit and merge them first, or discard them explicitly", wt.display()));
            }
        }
    }
    git(repo, &["worktree", "remove", "--force", &wt.display().to_string()])?;
    git(repo, &["branch", "-D", branch]).map(|_| ())
}

/// Something asked of a repository, where the checkout is. `project` is the project's folder.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitOp {
    /// The branch the project folder is on.
    Branch { project: PathBuf },
    Add(Add),
    /// The worktrees git has besides the project folder; `known` marks those among these paths.
    Worktrees { project: PathBuf, known: Vec<PathBuf> },
    State { dir: PathBuf, base: String },
    Status { dir: PathBuf },
    Diff { dir: PathBuf, base: String, stat: bool },
    /// The commits `base` hasn't, a line each.
    Log { dir: PathBuf, base: String },
    Merge(Merge),
    Remove(Remove),
}

impl GitOp {
    /// The folders it works in.
    pub fn places(&self) -> Vec<&Path> {
        match self {
            GitOp::Branch { project } | GitOp::Worktrees { project, .. } => vec![project],
            GitOp::Add(a) => vec![&a.project, &a.path],
            GitOp::State { dir, .. } | GitOp::Status { dir } | GitOp::Diff { dir, .. } | GitOp::Log { dir, .. } => vec![dir],
            GitOp::Merge(m) => vec![&m.project, &m.dir],
            GitOp::Remove(r) => vec![&r.project, &r.dir],
        }
    }
}

/// A worktree to make.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Add {
    pub project: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    pub base: String,
    /// The branch may be there already (checked out nowhere); else it must be new.
    pub reuse: bool,
    /// It goes into the repository's `.worktrees/`, which git's status should leave out.
    pub in_repo: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Merge {
    pub project: PathBuf,
    pub dir: PathBuf,
    pub branch: String,
    pub base: String,
    pub strategy: Strategy,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Remove {
    pub project: PathBuf,
    pub dir: PathBuf,
    pub branch: String,
    pub base: String,
    pub discard: bool,
}

/// A worktree git has.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Found {
    pub path: PathBuf,
    /// None: detached.
    pub branch: Option<String>,
    pub known: bool,
}

/// What's in a worktree and not in its base.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkState {
    /// Its folder is gone.
    pub missing: bool,
    /// Commits the base hasn't (none: git couldn't say, see `error`).
    pub ahead: Option<usize>,
    /// Uncommitted and untracked files.
    pub changes: Option<usize>,
    pub head: Option<String>,
    pub error: Option<String>,
}

impl WorkState {
    /// Uncommitted files and commits ahead, or why they aren't known.
    pub fn work(&self) -> Result<(usize, usize), String> {
        match (self.changes, self.ahead) {
            (Some(c), Some(a)) => Ok((c, a)),
            _ if self.missing => Err("the worktree's folder is gone".into()),
            _ => Err(self.error.clone().unwrap_or_else(|| "git couldn't read the worktree".into())),
        }
    }
}

fn work_state(dir: &Path, base: &str) -> WorkState {
    if !dir.is_dir() {
        return WorkState { missing: true, ..Default::default() };
    }
    let mut error = None;
    let mut keep = |e: String| error = Some(e);
    let changes = git(dir, &["status", "--porcelain"]).map(|s| s.lines().count()).map_err(&mut keep).ok();
    let ahead = ahead(dir, base).map_err(&mut keep).ok();
    let head = git(dir, &["rev-parse", "HEAD"]).map(|h| h.trim().to_string()).map_err(&mut keep).ok();
    WorkState { missing: false, ahead, changes, head, error }
}

fn same(a: &Path, b: &Path) -> bool {
    a == b || matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

fn repo(project: &Path) -> Result<PathBuf, String> {
    top(project).map_err(|_| format!("{} isn't a git repository", project.display()))
}

/// Does it, here.
pub fn run(op: &GitOp) -> Result<Value, String> {
    Ok(match op {
        GitOp::Branch { project } => json!(current_branch(&repo(project)?)?),
        GitOp::Add(a) => {
            let repo = repo(&a.project)?;
            if a.reuse && checkout_of(&repo, &a.branch)?.is_some() {
                return Err(format!("{} is checked out already: adopt that worktree instead", a.branch));
            }
            if a.in_repo {
                exclude_worktrees(&repo);
            }
            if a.reuse { add_on(&repo, &a.path, &a.branch, &a.base)? } else { add(&repo, &a.path, &a.branch, &a.base)? }
            json!(null)
        }
        GitOp::Worktrees { project, known } => {
            let all = worktrees(&repo(project)?)?.into_iter().skip(1).filter(|(path, _)| path.is_dir());
            json!(all.map(|(path, branch)| Found { known: known.iter().any(|k| same(k, &path)), path, branch }).collect::<Vec<_>>())
        }
        GitOp::State { dir, base } => json!(work_state(dir, base)),
        GitOp::Status { dir } => json!(status(dir)?),
        GitOp::Diff { dir, base, stat } => json!(diff(dir, base, *stat)?),
        GitOp::Log { dir, base } => json!(git(dir, &["log", "--format=%h %s", &format!("{base}..HEAD")])?),
        GitOp::Merge(m) => json!(merge(&repo(&m.project)?, &m.dir, &m.branch, &m.base, m.strategy, &m.message)?),
        GitOp::Remove(r) => json!(remove(&repo(&r.project)?, &r.dir, &r.branch, &r.base, r.discard)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As another machine would get it, and answer: through JSON.
    fn ask(op: GitOp) -> Result<Value, String> {
        run(&serde_json::from_value(json!(op)).unwrap())
    }

    #[test]
    fn a_worktree_s_life_as_operations() {
        let r = repo_with_a_commit();
        let project = r.path().to_path_buf();
        let dir = project.join(".worktrees/fix");
        let base: String = serde_json::from_value(ask(GitOp::Branch { project: project.clone() }).unwrap()).unwrap();
        let new = Add { project: project.clone(), path: dir.clone(), branch: "fix".into(), base: base.clone(), reuse: false, in_repo: true };
        ask(GitOp::Add(new.clone())).unwrap();
        assert!(clean(&project).unwrap(), ".worktrees is left out of the status");
        assert!(ask(GitOp::Add(Add { reuse: true, path: project.join("x"), ..new })).unwrap_err().contains("adopt that worktree"));
        commit(&dir, "b.txt", "new\n");
        std::fs::write(dir.join("stray"), "").unwrap();
        let state = |dir: &Path, base: &str| serde_json::from_value::<WorkState>(ask(GitOp::State { dir: dir.into(), base: base.into() }).unwrap()).unwrap();
        assert_eq!(state(&dir, &base).work(), Ok((1, 1)));
        assert!(state(&dir, "gone").work().unwrap_err().contains("gone"), "why it isn't known");
        assert!(state(&project.join("nowhere"), &base).missing);
        std::fs::remove_file(dir.join("stray")).unwrap();
        let found = ask(GitOp::Worktrees { project: project.clone(), known: vec![dir.join("../fix")] }).unwrap();
        assert_eq!((found[0]["branch"].as_str(), found[0]["known"].as_bool(), found.as_array().unwrap().len()), (Some("fix"), Some(true), 1));
        let m = Merge { project: project.clone(), dir: dir.clone(), branch: "fix".into(), base: base.clone(), strategy: Strategy::Merge, message: "m".into() };
        assert!(matches!(serde_json::from_value(ask(GitOp::Merge(m.clone())).unwrap()).unwrap(), Merged::Done { .. }));
        assert_eq!(serde_json::from_value::<Merged>(ask(GitOp::Merge(m)).unwrap()).unwrap(), Merged::Nothing);
        ask(GitOp::Remove(Remove { project: project.clone(), dir: dir.clone(), branch: "fix".into(), base, discard: false })).unwrap();
        assert!(!dir.exists());
        assert!(ask(GitOp::Branch { project: std::env::temp_dir() }).unwrap_err().contains("isn't a git repository"));
    }

    fn repo_with_a_commit() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        git(r, &["init", "-q", "-b", "main"]).unwrap();
        git(r, &["config", "user.email", "t@t"]).unwrap();
        git(r, &["config", "user.name", "t"]).unwrap();
        // Not the developer's: signing needs their key, and gpg fails when many ask at once.
        git(r, &["config", "commit.gpgsign", "false"]).unwrap();
        std::fs::write(r.join("a.txt"), "one\n").unwrap();
        git(r, &["add", "."]).unwrap();
        git(r, &["commit", "-q", "-m", "init"]).unwrap();
        d
    }

    fn commit(dir: &Path, file: &str, text: &str) {
        std::fs::write(dir.join(file), text).unwrap();
        git(dir, &["add", "."]).unwrap();
        git(dir, &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", file]).unwrap();
    }

    #[test]
    fn a_worktree_is_made_merged_and_dropped() {
        let r = repo_with_a_commit();
        let wt = r.path().join("wt/fix");
        let branch = branch_for("Fix the Login!", "abcdef123");
        assert_eq!(branch, "reagent/fix-the-login-abcdef");
        add(r.path(), &wt, &branch, "main").unwrap();
        assert_eq!(current_branch(&wt).unwrap(), branch);
        assert_eq!(merge(r.path(), &wt, &branch, "main", Strategy::Merge, "m").unwrap(), Merged::Nothing);
        std::fs::write(wt.join("b.txt"), "new\n").unwrap();
        assert!(merge(r.path(), &wt, &branch, "main", Strategy::Merge, "m").unwrap_err().contains("uncommitted"));
        git(&wt, &["add", "."]).unwrap();
        git(&wt, &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", "b"]).unwrap();
        assert!(diff(&wt, "main", true).unwrap().contains("b.txt"));
        assert_eq!(ahead(&wt, "main").unwrap(), 1);
        assert!(remove(r.path(), &wt, &branch, "main", false).unwrap_err().contains("not in main"));
        let Merged::Done { .. } = merge(r.path(), &wt, &branch, "main", Strategy::Merge, "merge fix").unwrap() else { panic!() };
        assert_eq!(std::fs::read_to_string(r.path().join("b.txt")).unwrap(), "new\n", "merged into the main checkout");
        std::fs::write(wt.join("scratch.txt"), "not committed\n").unwrap();
        assert!(remove(r.path(), &wt, &branch, "main", false).unwrap_err().contains("uncommitted or untracked"), "uncommitted work stays");
        assert!(remove(r.path(), &wt, &branch, "gone", false).is_err(), "an unknown base isn't taken as merged");
        std::fs::remove_file(wt.join("scratch.txt")).unwrap();
        remove(r.path(), &wt, &branch, "main", false).unwrap();
        assert!(!wt.exists() && checkout_of(r.path(), &branch).unwrap().is_none());
    }

    #[test]
    fn a_branch_off_a_persistent_worktree_merges_into_it() {
        let r = repo_with_a_commit();
        git(r.path(), &["branch", "next"]).unwrap();
        let home = r.path().join("wt/next");
        add_on(r.path(), &home, "next", "main").unwrap();
        add_on(r.path(), &r.path().join("wt/fresh"), "fresh", "main").unwrap();
        let list = worktrees(r.path()).unwrap();
        assert_eq!(list.iter().map(|(_, b)| b.clone().unwrap()).collect::<Vec<_>>(), ["main", "fresh", "next"]);
        let wt = r.path().join("wt/fix");
        add(r.path(), &wt, "reagent/fix", "next").unwrap();
        commit(&wt, "b.txt", "fix\n");
        let Merged::Done { .. } = merge(r.path(), &wt, "reagent/fix", "next", Strategy::Merge, "m").unwrap() else { panic!() };
        assert_eq!(std::fs::read_to_string(home.join("b.txt")).unwrap(), "fix\n", "into the persistent worktree's checkout");
        assert!(!r.path().join("b.txt").exists(), "not into main");
    }

    #[test]
    fn conflicts_are_aborted_and_named() {
        let r = repo_with_a_commit();
        let wt = r.path().join("wt/c");
        add(r.path(), &wt, "reagent/c", "main").unwrap();
        commit(&wt, "a.txt", "theirs\n");
        commit(r.path(), "a.txt", "ours\n");
        assert_eq!(merge(r.path(), &wt, "reagent/c", "main", Strategy::Merge, "m").unwrap(), Merged::Conflicts { files: vec!["a.txt".into()] });
        assert!(clean(r.path()).unwrap(), "the main checkout is left as it was");
        assert_eq!(merge(r.path(), &wt, "reagent/c", "main", Strategy::Rebase, "m").unwrap(), Merged::Conflicts { files: vec!["a.txt".into()] });
        assert!(clean(&wt).unwrap());
    }

    #[test]
    fn squash_and_a_base_checked_out_nowhere() {
        let r = repo_with_a_commit();
        git(r.path(), &["branch", "dev"]).unwrap();
        let wt = r.path().join("wt/s");
        add(r.path(), &wt, "reagent/s", "dev").unwrap();
        commit(&wt, "x.txt", "1\n");
        commit(&wt, "y.txt", "2\n");
        let Merged::Done { .. } = merge(r.path(), &wt, "reagent/s", "dev", Strategy::Squash, "both").unwrap() else { panic!() };
        let log = git(r.path(), &["log", "--format=%s", "dev"]).unwrap();
        assert_eq!(log.lines().collect::<Vec<_>>(), ["both", "init"], "one commit, into dev (checked out nowhere)");
        assert_eq!(current_branch(r.path()).unwrap(), "main");
    }
}
