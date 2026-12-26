//! Persistent worktrees: named, long-lived worktrees of a project that tasks
//! start in (their `home`). Made by reagent or adopted from git; a task's own
//! worktree branches from its home's branch and merges back into it.

use std::path::{Path, PathBuf};

use reagent_machine::Machine;
use reagent_store::{PersistentWorktree, Project, Store, Task};
use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::git::{self, Merged, Strategy};

/// A new persistent worktree: made (`branch`, `base`), or adopted (`path`).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct AddWorktree {
    pub name: String,
    /// Its branch (default: the name): checked out if there is one, else made from `base`.
    #[serde(default)]
    pub branch: Option<String>,
    /// What it merges into (default: the branch the project folder is on).
    #[serde(default)]
    pub base: Option<String>,
    /// A worktree git already has: recorded as it is.
    #[serde(default)]
    pub path: Option<String>,
    /// shared, exclusive, or none: the project's.
    #[serde(default)]
    pub sharing: Option<String>,
}

/// A persistent worktree as shown: its record and how it is now.
#[derive(Debug, Clone, Serialize)]
pub struct WorktreeInfo {
    #[serde(flatten)]
    pub worktree: PersistentWorktree,
    /// What decides: its own sharing, else the project's.
    pub sharing_now: String,
    /// Commits beyond its base (none: it couldn't be read).
    pub ahead: Option<usize>,
    /// Files with uncommitted changes.
    pub changes: Option<usize>,
    /// Top-level tasks working there now.
    pub active: i64,
    /// Its folder is gone.
    pub missing: bool,
    /// Its machine is away: how it is now isn't known.
    pub away: bool,
}

/// A worktree git has that could be adopted.
#[derive(Debug, Clone, Serialize)]
pub struct Adoptable {
    pub path: String,
    pub branch: String,
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && !name.starts_with(['.', '-']) && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

fn check_sharing(s: Option<&str>) -> Result<(), String> {
    match s {
        None | Some("shared" | "exclusive") => Ok(()),
        Some(x) => Err(format!("sharing {x:?}: shared or exclusive")),
    }
}

/// Whether tasks take this worktree one at a time.
pub fn exclusive(p: &Project, w: &PersistentWorktree) -> bool {
    w.sharing.as_deref().unwrap_or(&p.worktree_sharing) == "exclusive"
}

/// The persistent worktrees, over reagent's store and data folder (the CLI has no App).
pub struct Worktrees<'a> {
    pub store: &'a Store,
    /// The machine they're on.
    pub machine: Machine,
}

impl App {
    /// The server's.
    pub fn worktrees(&self) -> Worktrees<'_> {
        self.worktrees_on(reagent_store::SERVER)
    }

    /// A machine's (what's asked of it is an error while it's away).
    pub fn worktrees_on(&self, machine: &str) -> Worktrees<'_> {
        Worktrees { store: &self.store, machine: self.machine_now(machine) }
    }
}

impl Worktrees<'_> {
    async fn project(&self, slug: &str) -> Result<Project, String> {
        self.store.project_on(slug, self.machine.name()).await.map_err(|e| e.to_string())?.ok_or_else(|| format!("no project {slug:?}"))
    }

    /// Where reagent makes a project's persistent worktree.
    pub async fn dir(&self, p: &Project, name: &str) -> Result<PathBuf, String> {
        Ok(match p.worktrees.as_str() {
            "repo" => PathBuf::from(&p.path).join(".worktrees/persistent").join(name),
            _ => self.machine.worktrees_dir().await?.join(&p.slug).join("persistent").join(name),
        })
    }

    pub async fn get(&self, project: &str, name: &str) -> Result<PersistentWorktree, String> {
        self.store.persistent_worktree(project, self.machine.name(), name).await.map_err(|e| e.to_string())?.ok_or_else(|| format!("{project} has no persistent worktree {name:?}"))
    }

    async fn info(&self, p: &Project, w: PersistentWorktree) -> WorktreeInfo {
        let state = self.machine.work_state(&w.path, &w.base).await;
        let away = state.is_err();
        let git::WorkState { missing, ahead, changes, .. } = state.unwrap_or_default();
        let active = self.store.tasks_in_home(&p.slug, &w.machine, &w.name).await.unwrap_or(0);
        WorktreeInfo { sharing_now: w.sharing.clone().unwrap_or_else(|| p.worktree_sharing.clone()), ahead, changes, active, missing, away, worktree: w }
    }

    /// A project's persistent worktrees, and the worktrees git has that could be adopted
    /// (not the project folder, not a task's own, on a branch).
    pub async fn list(&self, project: &str) -> Result<(Vec<WorktreeInfo>, Vec<Adoptable>), String> {
        let p = self.project(project).await?;
        let kept = self.store.persistent_worktrees(&p.slug, self.machine.name()).await.map_err(|e| e.to_string())?;
        let mut adoptable = vec![];
        let tasks = self.store.tasks(Some(&p.slug), None, false, 100_000).await.map_err(|e| e.to_string())?;
        let known = kept.iter().map(|w| PathBuf::from(&w.path)).chain(tasks.iter().filter_map(|t| t.worktree.as_ref().map(|w| PathBuf::from(&w.0.path)))).collect();
        // Not a repository: none.
        for f in self.machine.worktrees(Path::new(&p.path), known).await.unwrap_or_default() {
            if let (Some(branch), false) = (f.branch, f.known) {
                adoptable.push(Adoptable { path: f.path.display().to_string(), branch });
            }
        }
        let mut out = vec![];
        for w in kept {
            out.push(self.info(&p, w).await);
        }
        Ok((out, adoptable))
    }

    pub async fn info_of(&self, project: &str, name: &str) -> Result<WorktreeInfo, String> {
        let p = self.project(project).await?;
        let w = self.get(project, name).await?;
        Ok(self.info(&p, w).await)
    }

    /// Makes a persistent worktree, or adopts one git has.
    pub async fn add(&self, project: &str, a: AddWorktree) -> Result<WorktreeInfo, String> {
        let p = self.project(project).await?;
        let name = a.name.trim().to_string();
        if !valid_name(&name) {
            return Err(format!("{name:?} can't be a worktree's name (letters, digits, . _ -)"));
        }
        check_sharing(a.sharing.as_deref())?;
        if self.store.persistent_worktree(&p.slug, self.machine.name(), &name).await.map_err(|e| e.to_string())?.is_some() {
            return Err(format!("{} has a persistent worktree {name} already", p.slug));
        }
        let base = match a.base.filter(|b| !b.trim().is_empty()) {
            Some(b) => b,
            None => self.machine.branch(Path::new(&p.path)).await?,
        };
        let (path, branch, adopted) = match a.path.filter(|x| !x.trim().is_empty()) {
            Some(path) => {
                let found = self.machine.worktrees(Path::new(&p.path), vec![PathBuf::from(&path)]).await?.into_iter().find(|f| f.known);
                let Some(git::Found { path: w, branch, .. }) = found else { return Err(format!("{path} isn't a worktree of {}", p.path)) };
                let branch = branch.ok_or_else(|| format!("{path} isn't on a branch (detached)"))?;
                (w, branch, true)
            }
            None => {
                let branch = a.branch.filter(|b| !b.trim().is_empty()).unwrap_or_else(|| name.clone());
                let path = self.dir(&p, &name).await?;
                self.machine.add_worktree(git::Add { project: (&p.path).into(), path: path.clone(), branch: branch.clone(), base: base.clone(), reuse: true, in_repo: p.worktrees == "repo" }).await?;
                (path, branch, false)
            }
        };
        if branch == base {
            return Err(format!("its branch and its base are both {base}: give another base"));
        }
        let w = PersistentWorktree { project: p.slug.clone(), machine: self.machine.name().into(), name, path: path.display().to_string(), branch, base, sharing: a.sharing, adopted, created: 0 };
        self.store.add_persistent_worktree(&w).await.map_err(|e| e.to_string())?;
        tracing::info!(project = %p.slug, worktree = %w.name, branch = %w.branch, adopted, "persistent worktree added");
        self.info_of(&p.slug, &w.name).await
    }

    /// Its sharing (none: the project's).
    pub async fn set_sharing(&self, project: &str, name: &str, sharing: Option<&str>) -> Result<WorktreeInfo, String> {
        check_sharing(sharing)?;
        self.get(project, name).await?;
        self.store.set_worktree_sharing(project, self.machine.name(), name, sharing).await.map_err(|e| e.to_string())?;
        self.info_of(project, name).await
    }

    /// Its branch's changes against its base (committed and not), or only the files.
    pub async fn diff(&self, project: &str, name: &str, stat: bool) -> Result<String, String> {
        let w = self.get(project, name).await?;
        self.machine.diff(&w.path, &w.base, stat).await
    }

    pub async fn status(&self, project: &str, name: &str) -> Result<String, String> {
        let w = self.get(project, name).await?;
        self.machine.status(&w.path).await
    }

    pub async fn tasks(&self, project: &str, name: &str) -> Result<Vec<Task>, String> {
        self.store.home_tasks(project, self.machine.name(), name).await.map_err(|e| e.to_string())
    }

    /// Merges the worktree's branch into its base (the person's doing: no approval).
    pub async fn merge(&self, project: &str, name: &str, strategy: Strategy, message: Option<String>) -> Result<String, String> {
        let p = self.project(project).await?;
        let w = self.get(project, name).await?;
        let message = message.filter(|m| !m.trim().is_empty()).unwrap_or_else(|| format!("Merge {} ({name})", w.branch));
        let r = self.machine.merge(git::Merge { project: (&p.path).into(), dir: (&w.path).into(), branch: w.branch.clone(), base: w.base.clone(), strategy, message }).await?;
        Ok(match r {
            Merged::Done { commit } => format!("merged {} into {} ({commit})", w.branch, w.base),
            Merged::Nothing => format!("nothing to merge: {} has no commits beyond {}", w.branch, w.base),
            Merged::Conflicts { files } => return Err(format!("conflicts in: {}. Nothing was changed in {}; resolve them in the worktree (merge {} into it there), then merge again", files.join(", "), w.base, w.base)),
        })
    }

    /// Removes a persistent worktree: refused while a task works there, and
    /// while it has work not in its base (unmerged commits, uncommitted files)
    /// unless `force` (the person discards it). An adopted one is only
    /// forgotten unless `delete`.
    pub async fn remove(&self, project: &str, name: &str, force: bool, delete: bool) -> Result<String, String> {
        let p = self.project(project).await?;
        let w = self.get(project, name).await?;
        let busy: Vec<String> = self.store.home_tasks(project, self.machine.name(), name).await.map_err(|e| e.to_string())?.into_iter().filter(|t| t.is_active()).map(|t| t.name().to_string()).collect();
        if !busy.is_empty() {
            return Err(format!("tasks work in {name}: {} (cancel them or wait)", busy.join(", ")));
        }
        let gone = if w.adopted && !delete {
            format!("forgot {name} (its folder {} and branch {} stay)", w.path, w.branch)
        } else if self.machine.work_state(&w.path, &w.base).await?.missing {
            format!("forgot {name} (its folder was gone already)")
        } else {
            self.machine.remove_worktree(git::Remove { project: (&p.path).into(), dir: (&w.path).into(), branch: w.branch.clone(), base: w.base.clone(), discard: force }).await?;
            format!("removed {name}: {} and its branch {}", w.path, w.branch)
        };
        self.store.remove_persistent_worktree(project, self.machine.name(), name).await.map_err(|e| e.to_string())?;
        // (Synced on the server only.)
        if self.machine.name() == reagent_store::SERVER {
            self.store.remove_git_sync(project, name).await.map_err(|e| e.to_string())?;
        }
        tracing::info!(project, worktree = name, "persistent worktree removed");
        Ok(gone)
    }
}
