//! What a task does to its checkout, on the machine the checkout is on.
//! Each operation is a whole one (a search, not its file reads) and plain
//! data, so it can be asked of another machine.

pub mod context;
pub mod edit;
pub mod files;
pub mod git;
pub mod rules;
pub mod skills;

use std::path::Path;

pub use context::{Context, ContextQuery};
pub use files::{FileCall, FileOp, Refused};
use git::{Found, GitOp, Merged, WorkState};

/// Where a checkout is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    /// This process's.
    Here,
}

impl Machine {
    pub async fn file(&self, call: FileCall) -> Result<String, Refused> {
        match self {
            // Disk work: off the async threads.
            Machine::Here => tokio::task::spawn_blocking(move || files::run(&call)).await.map_err(|e| Refused::Failed(e.to_string()))?,
        }
    }

    /// The checkout's AGENTS.md files, rules and skills.
    pub async fn context(&self, q: ContextQuery) -> Result<Context, String> {
        match self {
            Machine::Here => tokio::task::spawn_blocking(move || context::read(&q)).await.map_err(|e| e.to_string()),
        }
    }

    /// The instructions of the skill in `dir` and its other files.
    pub async fn skill(&self, dir: &Path) -> Result<(String, Vec<String>), String> {
        let dir = dir.to_path_buf();
        match self {
            Machine::Here => tokio::task::spawn_blocking(move || skills::load(&dir)).await.map_err(|e| e.to_string())?,
        }
    }

    async fn git<T: serde::de::DeserializeOwned>(&self, op: GitOp) -> Result<T, String> {
        let v = match self {
            Machine::Here => tokio::task::spawn_blocking(move || git::run(&op)).await.map_err(|e| e.to_string())??,
        };
        serde_json::from_value(v).map_err(|e| e.to_string())
    }

    /// The branch the project folder is on.
    pub async fn branch(&self, project: &Path) -> Result<String, String> {
        self.git(GitOp::Branch { project: project.into() }).await
    }

    pub async fn add_worktree(&self, a: git::Add) -> Result<(), String> {
        self.git(GitOp::Add(a)).await
    }

    /// The worktrees git has besides the project folder; `known` marks those among these paths.
    pub async fn worktrees(&self, project: &Path, known: Vec<std::path::PathBuf>) -> Result<Vec<Found>, String> {
        self.git(GitOp::Worktrees { project: project.into(), known }).await
    }

    pub async fn work_state(&self, dir: &str, base: &str) -> Result<WorkState, String> {
        self.git(GitOp::State { dir: dir.into(), base: base.into() }).await
    }

    pub async fn status(&self, dir: &str) -> Result<String, String> {
        self.git(GitOp::Status { dir: dir.into() }).await
    }

    pub async fn diff(&self, dir: &str, base: &str, stat: bool) -> Result<String, String> {
        self.git(GitOp::Diff { dir: dir.into(), base: base.into(), stat }).await
    }

    /// The commits `base` hasn't, a line each.
    pub async fn log(&self, dir: &str, base: &str) -> Result<String, String> {
        self.git(GitOp::Log { dir: dir.into(), base: base.into() }).await
    }

    pub async fn merge(&self, m: git::Merge) -> Result<Merged, String> {
        self.git(GitOp::Merge(m)).await
    }

    pub async fn remove_worktree(&self, r: git::Remove) -> Result<(), String> {
        self.git(GitOp::Remove(r)).await
    }
}
