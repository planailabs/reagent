//! The machine this process is on: its folders, its supervisor, and the
//! commands and terminals tasks run there.

use std::path::{Path, PathBuf};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, RwLock};

use reagent_supervisor::{self as sup, JobMeta, PtyArgs, PtyMeta, SpawnArgs};
use serde::{Deserialize, Serialize};

use crate::devshell::DevShell;
use crate::limits::{self, Limits};
use crate::remote::{Folder, Put};

pub struct Host {
    /// Where the supervisor keeps jobs' output.
    pub data: PathBuf,
    /// Tasks' scratchpads: a folder per task, never removed by reagent.
    pub scratch: PathBuf,
    pub sup: Arc<sup::Client>,
    /// The PATH commands get (none: this process's).
    pub path: Option<String>,
    /// What the server may do here, when this is another machine than its own.
    limits: RwLock<Arc<Limits>>,
    folders: RwLock<Vec<Folder>>,
    /// This run of this process.
    pub run: String,
    /// The last answers of what mustn't be done twice, by the key it was asked with.
    answers: Mutex<VecDeque<(String, Answer)>>,
}

type Answer = Arc<tokio::sync::OnceCell<Result<serde_json::Value, String>>>;
/// How many answers are kept.
const ANSWERS: usize = 500;
/// How much a skill's files may be, together.
const PUT_MOST: usize = 20 * 1024 * 1024;

/// A task's command. What only the machine knows (its PATH, the task's
/// scratchpad, whether there's a dev shell) is added there.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Exec {
    pub task: String,
    /// Run by `sh -c`.
    pub cmd: String,
    pub cwd: String,
    pub env: Vec<(String, String)>,
    /// None: not in the project's dev shell.
    pub devshell: Option<DevShell>,
    pub name: Option<String>,
    /// Someone waits for it.
    pub fg: bool,
    pub stdin: Option<String>,
    /// Asked again with the same key, it isn't started again.
    pub key: String,
}

/// A task's terminal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Terminal {
    pub task: String,
    /// None: a shell.
    pub cmd: Option<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
    pub devshell: Option<DevShell>,
    pub cols: u16,
    pub rows: u16,
}

/// Which lines of a job's output: `from`..=`to`, the last `tail`, or those matching `pattern`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Lines {
    pub from: Option<usize>,
    pub to: Option<usize>,
    pub tail: Option<usize>,
    pub pattern: Option<String>,
}

impl Host {
    pub fn new(data: &Path, scratch: &Path, sup: Arc<sup::Client>) -> Host {
        Host { data: data.into(), scratch: scratch.into(), sup, path: None, limits: Default::default(), folders: Default::default(), run: uuid::Uuid::new_v4().simple().to_string(), answers: Default::default() }
    }

    pub fn limits(&self) -> Arc<Limits> {
        self.limits.read().unwrap().clone()
    }

    pub fn set_limits(&self, l: Limits) {
        *self.limits.write().unwrap() = Arc::new(l);
    }

    pub fn folders(&self) -> Vec<Folder> {
        self.folders.read().unwrap().clone()
    }

    pub fn set_folders(&self, f: Vec<Folder>) {
        *self.folders.write().unwrap() = f;
    }

    pub fn worktrees(&self) -> PathBuf {
        self.data.join("worktrees")
    }

    /// Where the answer to what was asked with this key is, or will be.
    pub(crate) fn answered(&self, key: &str) -> Answer {
        let mut all = self.answers.lock().unwrap();
        if let Some((_, a)) = all.iter().find(|(k, _)| k == key) {
            return a.clone();
        }
        if all.len() >= ANSWERS {
            all.pop_front();
        }
        let a = Answer::default();
        all.push_back((key.into(), a.clone()));
        a
    }

    /// Writes a folder of files into a task's scratchpad (what was there by that name goes).
    pub fn put(&self, p: &Put) -> Result<PathBuf, String> {
        use base64::Engine;
        limits::id(&p.task)?;
        limits::id(&p.name)?;
        if p.files.iter().map(|f| f.data.len() / 4 * 3).sum::<usize>() > PUT_MOST {
            return Err(format!("{}: more than {} MB", p.name, PUT_MOST / 1024 / 1024));
        }
        let dir = self.scratchpad(&p.task).join(&p.name);
        let e = |e: std::io::Error| format!("{}: {e}", dir.display());
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(e)?;
        }
        std::fs::create_dir_all(&dir).map_err(e)?;
        for f in &p.files {
            if f.path.is_empty() || !Path::new(&f.path).components().all(|c| matches!(c, std::path::Component::Normal(_))) {
                return Err(format!("{:?} leads out of {}", f.path, p.name));
            }
            let to = dir.join(&f.path);
            std::fs::create_dir_all(to.parent().unwrap()).map_err(e)?;
            std::fs::write(&to, base64::engine::general_purpose::STANDARD.decode(&f.data).map_err(|e| e.to_string())?).map_err(e)?;
            if f.executable {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o755)).map_err(e)?;
            }
        }
        Ok(dir)
    }

    /// A task's scratchpad, made if it isn't there (the OS may have cleaned its temp folder).
    pub fn scratchpad(&self, task: &str) -> PathBuf {
        let d = self.scratch.join(task);
        if let Err(e) = std::fs::create_dir_all(&d) {
            tracing::warn!(task, dir = %d.display(), error = %e, "the scratchpad can't be made");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700));
        }
        d
    }

    /// `env` with the machine's own: its PATH and the task's scratchpad (also as TMPDIR, TMP, TEMP).
    fn env(&self, mut env: Vec<(String, String)>, task: &str) -> Vec<(String, String)> {
        // This process's PATH as it is now: the supervisor may be older (it
        // outlives restarts) and its own PATH stale.
        if let Some(path) = self.path.clone().or_else(|| std::env::var("PATH").ok()) {
            env.push(("PATH".into(), path));
        }
        // Temp files land there too (in a flake project nix develop makes a folder of its own inside it).
        let scratch = self.scratchpad(task).display().to_string();
        for k in ["REAGENT_SCRATCHPAD", "TMPDIR", "TMP", "TEMP"] {
            env.push((k.into(), scratch.clone()));
        }
        env
    }

    pub fn output(&self, job: &str, l: &Lines) -> Result<serde_json::Value, String> {
        sup::output(&self.data, job, l.from, l.to, l.tail, l.pattern.as_deref())
    }

    pub async fn exec(&self, e: Exec) -> Result<JobMeta, String> {
        let cmd = e.devshell.as_ref().map(|d| d.wrap(Path::new(&e.cwd), &e.cmd)).unwrap_or_else(|| e.cmd.clone());
        // Shown as it was written, not as it's wrapped.
        let name = e.name.or_else(|| (cmd != e.cmd).then_some(e.cmd));
        self.sup.spawn(SpawnArgs { cmd, cwd: e.cwd, env: self.env(e.env, &e.task), owner: Some(e.task), name, fg: e.fg, stdin: e.stdin, key: Some(e.key) }).await
    }

    pub async fn terminal(&self, t: Terminal) -> Result<PtyMeta, String> {
        let cmd = match &t.devshell {
            Some(d) => d.wrap_terminal(Path::new(&t.cwd), t.cmd.as_deref()),
            None => t.cmd,
        };
        self.sup.pty_open(PtyArgs { cmd, cwd: t.cwd, env: self.env(t.env, &t.task), owner: Some(t.task), cols: t.cols, rows: t.rows }).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_command_gets_the_machine_s_own() {
        let d = tempfile::tempdir().unwrap();
        let server = sup::server::Supervisor::new(d.path()).unwrap();
        let socket = d.path().join("supervisor.sock");
        let sk = socket.clone();
        let serving = tokio::spawn(async move { server.serve(&sk).await });
        let h = Host::new(d.path(), &d.path().join("scratch"), sup::Client::new(&socket));
        for _ in 0..100 {
            if h.sup.ping().await.is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let e = Exec {
            task: "t1".into(),
            cmd: "echo \"$WHO $REAGENT_SCRATCHPAD $TMPDIR\"; [ \"$PATH\" = /elsewhere ] && echo theirs || echo ours".into(),
            cwd: d.path().display().to_string(),
            // Another machine's PATH isn't this one's.
            env: vec![("WHO".into(), "me".into()), ("PATH".into(), "/elsewhere".into())],
            devshell: Some(DevShell { project: d.path().into(), mode: "auto".into(), attr: None }),
            name: None,
            fg: true,
            stdin: None,
            key: "k".into(),
        };
        // As another machine would get it: through JSON.
        let j = h.exec(serde_json::from_value(serde_json::to_value(&e).unwrap()).unwrap()).await.unwrap();
        assert_eq!((j.owner.as_deref(), j.name.as_deref()), (Some("t1"), None), "no flake: as it is");
        h.sup.wait(&j.id, 5000).await.unwrap();
        let pad = d.path().join("scratch/t1");
        assert!(pad.is_dir());
        assert_eq!(sup::tail(d.path(), &j.id, 5), format!("me {0} {0}\nours", pad.display()));
        assert_eq!(h.exec(e).await.unwrap().id, j.id, "asked again: not started again");
        serving.abort();
    }
}
