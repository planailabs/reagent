//! What a task does to its checkout, on the machine the checkout is on.
//! Each operation is a whole one (a search, not its file reads) and plain
//! data, so it can be asked of another machine.

pub mod commands;
pub mod context;
pub mod devshell;
pub mod edit;
pub mod elsewhere;
pub mod files;
pub mod git;
pub mod host;
pub mod limits;
pub mod remote;
pub mod rules;
pub mod skills;

use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use context::{Context, ContextQuery};
pub use files::{FileCall, FileOp, Refused};
use git::{Found, GitOp, Merged, WorkState};
pub use host::{Exec, Host, Lines, Terminal};
pub use remote::Remote;
pub use elsewhere::{Elsewhere, Reach};
use remote::Ask;
pub use remote::{Folder, Put, PutFile};
use reagent_supervisor::{self as sup, JobMeta, PtyMeta};

/// The machine reagent itself runs on, where a machine is named.
pub const SERVER: &str = "server";

/// Checks a name for another machine (it goes in front of its jobs' ids: `laptop:j12`).
pub fn check_name(name: &str) -> Result<(), String> {
    if name == SERVER {
        return Err(format!("{SERVER:?} is the machine reagent runs on"));
    }
    if name.is_empty() || name.len() > 40 || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
        return Err(format!("{name:?}: a machine's name is lowercase letters, digits and - (at most 40)"));
    }
    Ok(())
}

/// A job's or terminal's id on its own machine (`j12` of `laptop:j12`).
fn bare(id: &str) -> &str {
    machine_of(id).map_or(id, |m| &id[m.len() + 1..])
}

/// The machine an id names (none: the server's).
pub fn machine_of(id: &str) -> Option<&str> {
    id.split_once(':').map(|(m, _)| m)
}

/// Where a checkout is.
#[derive(Clone)]
pub enum Machine {
    /// This process's.
    Here(Arc<Host>),
    /// One served by its reagent-local.
    Elsewhere(Arc<Elsewhere>),
}

impl Machine {
    /// This process's machine, with reagent's data folder `data` (the supervisor's socket is in it).
    pub fn here(data: &Path) -> Machine {
        Machine::Here(Arc::new(Host::new(data, &std::env::temp_dir().join("reagent-scratch"), sup::Client::new(&data.join("supervisor.sock")))))
    }

    /// A connected machine, as long as this connection lasts.
    pub fn elsewhere(r: Arc<Remote>) -> Machine {
        Machine::Elsewhere(Elsewhere::new(&r.name.clone(), Box::new(r)))
    }

    /// Its name: `server`, or the other machine's.
    pub fn name(&self) -> &str {
        match self {
            Machine::Here(_) => SERVER,
            Machine::Elsewhere(e) => &e.name,
        }
    }

    /// Where worktrees go there.
    pub async fn worktrees_dir(&self) -> Result<PathBuf, String> {
        match self {
            Machine::Here(h) => Ok(h.worktrees()),
            Machine::Elsewhere(e) => Ok(e.remote().await?.hello.worktrees.clone()),
        }
    }

    /// Files for a task, into its scratchpad: where they are.
    pub async fn put(&self, p: Put) -> Result<PathBuf, String> {
        match self {
            Machine::Here(h) => h.put(&p),
            Machine::Elsewhere(e) => e.ask(Ask::Put(p)).await,
        }
    }

    /// The supervisor its commands and terminals are on.
    pub fn sup(&self) -> &Arc<sup::Client> {
        match self {
            Machine::Here(h) => &h.sup,
            Machine::Elsewhere(r) => r.sup(),
        }
    }

    /// Starts a task's command.
    pub async fn exec(&self, e: Exec) -> Result<JobMeta, String> {
        match self {
            Machine::Here(h) => h.exec(e).await,
            Machine::Elsewhere(r) => r.ask::<JobMeta>(Ask::Exec(e)).await.map(|j| JobMeta { id: format!("{}:{}", r.name, j.id), ..j }),
        }
    }

    pub async fn terminal(&self, t: Terminal) -> Result<PtyMeta, String> {
        match self {
            Machine::Here(h) => h.terminal(t).await,
            Machine::Elsewhere(r) => r.ask::<PtyMeta>(Ask::Terminal(t)).await.map(|p| PtyMeta { id: format!("{}:{}", r.name, p.id), ..p }),
        }
    }

    /// Some lines of a job's output, numbered (`reagent_supervisor::output`).
    pub async fn output(&self, job: &str, l: Lines) -> Result<serde_json::Value, String> {
        match self {
            Machine::Here(h) => h.output(job, &l),
            Machine::Elsewhere(r) => r.ask(Ask::Output { job: bare(job).into(), lines: l }).await,
        }
    }

    /// The last `n` lines of a job's output, as one text.
    pub async fn tail(&self, job: &str, n: usize) -> String {
        match self {
            Machine::Here(h) => sup::tail(&h.data, job, n),
            Machine::Elsewhere(r) => r.ask(Ask::Tail { job: bare(job).into(), n }).await.unwrap_or_else(|e| format!("({e})")),
        }
    }

    /// A task's scratchpad there, made if it isn't.
    pub async fn scratchpad(&self, task: &str) -> Result<PathBuf, String> {
        match self {
            Machine::Here(h) => Ok(h.scratchpad(task)),
            Machine::Elsewhere(r) => r.ask(Ask::Scratchpad(task.into())).await,
        }
    }

    pub async fn file(&self, call: FileCall) -> Result<String, Refused> {
        match self {
            // Disk work: off the async threads.
            Machine::Here(h) => {
                let limits = h.limits();
                tokio::task::spawn_blocking(move || files::run(&call, &limits)).await.map_err(|e| Refused::Failed(e.to_string()))?
            }
            Machine::Elsewhere(r) => r.ask::<Result<String, Refused>>(Ask::File(call)).await.map_err(Refused::Failed)?,
        }
    }

    /// The checkout's AGENTS.md files, rules and skills.
    pub async fn context(&self, q: ContextQuery) -> Result<Context, String> {
        match self {
            Machine::Here(_) => tokio::task::spawn_blocking(move || context::read(&q)).await.map_err(|e| e.to_string()),
            Machine::Elsewhere(r) => r.ask(Ask::Context(q)).await,
        }
    }

    /// The instructions of the skill in `dir` and its other files.
    pub async fn skill(&self, dir: &Path) -> Result<(String, Vec<String>), String> {
        let dir = dir.to_path_buf();
        match self {
            Machine::Here(_) => tokio::task::spawn_blocking(move || skills::load(&dir)).await.map_err(|e| e.to_string())?,
            Machine::Elsewhere(r) => r.ask(Ask::Skill(dir)).await,
        }
    }

    async fn git<T: serde::de::DeserializeOwned>(&self, op: GitOp) -> Result<T, String> {
        let v = match self {
            Machine::Here(_) => tokio::task::spawn_blocking(move || git::run(&op)).await.map_err(|e| e.to_string())??,
            Machine::Elsewhere(r) => return r.ask(Ask::Git(op)).await,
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
    pub async fn worktrees(&self, project: &Path, known: Vec<PathBuf>) -> Result<Vec<Found>, String> {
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

#[cfg(test)]
mod tests {
    #[test]
    fn machine_names() {
        assert!(super::check_name("laptop-2").is_ok());
        for bad in ["", "server", "Laptop", "a:b", "a b", &"x".repeat(41)] {
            assert!(super::check_name(bad).is_err(), "{bad}");
        }
    }
}
