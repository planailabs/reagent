//! The person's other machines: those connected now, a task's machine as it
//! uses it (waiting while it's away), and a project's checkouts there.

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use reagent_machine::remote::Ask;
use reagent_machine::{Elsewhere, FileCall, FileOp, Folder, Machine, Reach, Refused, Remote, files};
use reagent_store::{Checkout, SERVER, Task};
use reagent_supervisor as sup;
use serde_json::json;
use tokio::sync::{broadcast, watch};

use crate::app::App;

/// How long a task waits for its machine before the person hears of it.
const TELL_AFTER: Duration = Duration::from_secs(60);
/// How often a machine is asked which folders are registered there.
const FOLDERS_EVERY: Duration = Duration::from_secs(20);

pub struct Machines {
    now: Mutex<HashMap<String, Arc<Remote>>>,
    /// One came or went.
    changed: watch::Sender<u64>,
    /// How many calls of a task wait for its machine.
    waiting: Mutex<HashMap<String, usize>>,
}

impl Default for Machines {
    fn default() -> Self {
        Machines { now: Default::default(), changed: watch::channel(0).0, waiting: Default::default() }
    }
}

impl Machines {
    pub fn get(&self, name: &str) -> Option<Arc<Remote>> {
        self.now.lock().unwrap().get(name).filter(|r| r.alive()).cloned()
    }

    /// Whether a call of this task waits for its machine.
    pub fn waits(&self, task: &str) -> bool {
        self.waiting.lock().unwrap().contains_key(task)
    }
}

fn away(name: &str) -> String {
    format!("{name} isn't connected (`reagent-local serve` there connects it)")
}

/// A task's machine: waited for while it's away.
struct ForTask {
    app: Weak<App>,
    task: String,
    name: String,
}

impl Reach for ForTask {
    fn remote(&self) -> Pin<Box<dyn Future<Output = Result<Arc<Remote>, String>> + Send + '_>> {
        Box::pin(async move { self.app.upgrade().ok_or("reagent is stopping")?.connection_for(&self.task, &self.name).await })
    }
}

/// A machine as it is now: an error while it's away.
struct Now {
    app: Weak<App>,
    name: String,
}

impl Reach for Now {
    fn remote(&self) -> Pin<Box<dyn Future<Output = Result<Arc<Remote>, String>> + Send + '_>> {
        Box::pin(async move { self.app.upgrade().ok_or("reagent is stopping")?.machines.get(&self.name).ok_or_else(|| away(&self.name)) })
    }
}

/// One call waiting; the last one of its task to end lets the task go on.
struct Waiting {
    app: Arc<App>,
    task: String,
}

impl Waiting {
    async fn new(app: Arc<App>, task: &str, name: &str) -> Waiting {
        let first = {
            let mut all = app.machines.waiting.lock().unwrap();
            let n = all.entry(task.into()).or_default();
            *n += 1;
            *n == 1
        };
        if first {
            let _ = app.store.wait_for_machine(task, &json!({"kind": "machine", "machine": name, "since": chrono::Utc::now().timestamp()})).await;
            app.task_changed(task).await;
        }
        Waiting { app, task: task.into() }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let last = {
            let mut all = self.app.machines.waiting.lock().unwrap();
            let n = all.entry(self.task.clone()).or_default();
            *n = n.saturating_sub(1);
            let last = *n == 0;
            if last {
                all.remove(&self.task);
            }
            last
        };
        if last {
            let (app, task) = (self.app.clone(), self.task.clone());
            tokio::spawn(async move {
                let _ = app.store.machine_is_back(&task).await;
                app.task_changed(&task).await;
            });
        }
    }
}

impl App {
    /// The machine a task works on. While it's away, what's asked of it waits (and the task shows it).
    pub fn machine(&self, t: &Task) -> Machine {
        if t.machine == SERVER {
            return self.here.clone();
        }
        Machine::Elsewhere(Elsewhere::new(&t.machine, Box::new(ForTask { app: self.me.clone(), task: t.id.clone(), name: t.machine.clone() })))
    }

    /// A machine as it is now: what's asked of it is an error while it's away.
    pub fn machine_now(&self, name: &str) -> Machine {
        if name == SERVER {
            return self.here.clone();
        }
        Machine::Elsewhere(Elsewhere::new(name, Box::new(Now { app: self.me.clone(), name: name.into() })))
    }

    pub fn connected(&self, name: &str) -> bool {
        name == SERVER || self.machines.get(name).is_some()
    }

    /// The machine a job's or terminal's id names.
    pub fn machine_of_id(&self, id: &str) -> Machine {
        self.machine_now(reagent_machine::machine_of(id).unwrap_or(SERVER))
    }

    /// The supervisor of a job or terminal (with its events).
    pub fn sup_of(&self, id: &str) -> Result<Arc<sup::Client>, String> {
        match reagent_machine::machine_of(id) {
            None => Ok(self.sup.clone()),
            Some(m) => self.machines.get(m).map(|r| r.sup().clone()).ok_or_else(|| away(m)),
        }
    }

    /// The connection of a task's machine, once it has one.
    async fn connection_for(self: Arc<Self>, task: &str, name: &str) -> Result<Arc<Remote>, String> {
        let mut changed = self.machines.changed.subscribe();
        let mut waiting = None;
        let since = Instant::now();
        loop {
            changed.borrow_and_update();
            if let Some(r) = self.machines.get(name) {
                return Ok(r);
            }
            let t = self.task(task).await?;
            if t.state == "cancelled" {
                return Err(format!("the task was cancelled while it waited for {name}"));
            }
            if !self.store.machines().await.map_err(|e| e.to_string())?.iter().any(|m| m.name == name) {
                return Err(format!("{name} isn't one of the person's machines any more"));
            }
            if waiting.is_none() {
                waiting = Some(Waiting::new(self.clone(), task, name).await);
            }
            if since.elapsed() >= TELL_AFTER && self.tell_once(task, &format!("away:{name}")) {
                self.notify("waiting", Some(&t), &format!("{} waits for {name}", t.name()), &format!("{} It goes on when the machine is back.", away(name))).await;
            }
            // Cancelled, or time to tell: looked at again now and then.
            let _ = tokio::time::timeout(Duration::from_secs(2), changed.changed()).await;
        }
    }

    /// A machine connected; an earlier connection of it ends (it came back before that was noticed).
    pub fn machine_connected(self: &Arc<Self>, r: Arc<Remote>) {
        tracing::info!(machine = %r.name, version = %r.hello.version, os = %r.hello.os, arch = %r.hello.arch, "machine connected");
        let name = r.name.clone();
        if let Some(old) = self.machines.now.lock().unwrap().insert(name.clone(), r.clone()) {
            old.stop.cancel();
        }
        self.forget_told(&format!("away:{name}"));
        self.emit_machine(&name);
        let me = self.clone();
        tokio::spawn(async move { me.follow_machine(r).await });
    }

    /// Its connection ended (nothing changes when another one took its place).
    pub fn machine_gone(&self, r: &Arc<Remote>) {
        let mut all = self.machines.now.lock().unwrap();
        if all.get(&r.name).is_some_and(|now| Arc::ptr_eq(now, r)) {
            all.remove(&r.name);
            drop(all);
            tracing::info!(machine = %r.name, "machine disconnected");
            self.emit_machine(&r.name);
        }
    }

    /// Ends a machine's connection, if there is one.
    pub fn disconnect_machine(&self, name: &str) {
        if let Some(r) = self.machines.get(name) {
            r.stop.cancel();
        }
    }

    fn emit_machine(&self, name: &str) {
        self.machines.changed.send_modify(|n| *n += 1);
        let _ = self.events.send(json!({"kind": "machine", "machine": name}));
    }

    /// While it's connected: its jobs' ends (those missed first), and its registered folders.
    async fn follow_machine(self: Arc<Self>, r: Arc<Remote>) {
        let mut exits = r.sup().exits();
        match r.sup().jobs(None).await {
            Ok(jobs) => {
                for j in jobs {
                    if !j.running() {
                        if !j.acked {
                            self.job_ended(&j).await;
                        }
                        continue;
                    }
                    // Cancelled while its machine was away: its commands end now.
                    let owner = j.owner.as_deref().unwrap_or_default();
                    if self.store.task(owner).await.ok().flatten().is_none_or(|t| t.state == "cancelled") {
                        tracing::info!(machine = %r.name, job = %j.id, "its task was cancelled meanwhile: ended");
                        let _ = r.sup().kill(&j.id, None).await;
                    }
                }
            }
            Err(e) => tracing::warn!(machine = %r.name, error = %e, "its jobs can't be read"),
        }
        let mut every = tokio::time::interval(FOLDERS_EVERY);
        let mut said = HashMap::new();
        loop {
            tokio::select! {
                _ = r.ended() => return,
                e = exits.recv() => match e {
                    Ok(sup::Event::Exit { job }) => self.job_ended(&job).await,
                    Err(broadcast::error::RecvError::Closed) => return,
                    _ => {}
                },
                _ = every.tick() => {
                    let Ok(folders) = r.ask::<Vec<Folder>>(Ask::Folders).await else { continue };
                    for f in folders {
                        if let Err(e) = self.register(&r.name, &f).await
                            && said.insert(f.path.clone(), e.clone()).as_ref() != Some(&e)
                        {
                            tracing::warn!(machine = %r.name, folder = %f.path.display(), error = %e, "a folder registered there isn't its project's checkout");
                        }
                    }
                }
            }
        }
    }

    /// A folder registered on a machine for a project becomes its checkout there.
    async fn register(&self, machine: &str, f: &Folder) -> Result<(), String> {
        let Some(project) = &f.project else { return Ok(()) };
        self.project(project).await?;
        let path = f.path.display().to_string();
        let old = self.store.checkout(project, machine).await.map_err(|e| e.to_string())?;
        if old.as_ref().is_some_and(|c| c.path == path) {
            return Ok(());
        }
        self.put_checkout(project, machine, Some(&path), None).await.map(|_| ())
    }

    /// A project's tasks going on on a machine.
    async fn active_on(&self, project: &str, machine: &str) -> Result<usize, String> {
        Ok(self.store.tasks(Some(project), None, true, 10_000).await.map_err(|e| e.to_string())?.iter().filter(|t| t.machine == machine).count())
    }

    /// Adds or changes a project's checkout on another machine (what isn't given stays).
    pub async fn put_checkout(&self, project: &str, machine: &str, path: Option<&str>, secrets: Option<bool>) -> Result<Checkout, String> {
        let e = |e: sqlx::Error| e.to_string();
        self.project(project).await?;
        if machine == SERVER {
            return Err("the server's is the project's own folder (its path)".into());
        }
        if !self.store.machines().await.map_err(e)?.iter().any(|m| m.name == machine) {
            return Err(format!("no machine {machine:?} (the settings, or `reagent machine add`)"));
        }
        let old = self.store.checkout(project, machine).await.map_err(e)?;
        let path = match (path.map(str::trim).filter(|p| !p.is_empty()), &old) {
            (None, None) => return Err("path: its folder there".into()),
            (None, Some(c)) => c.path.clone(),
            (Some(p), Some(c)) if p == c.path => c.path.clone(),
            (Some(p), _) => {
                if self.active_on(project, machine).await? > 0 {
                    return Err(format!("{project} has tasks going on on {machine}: cancel them first"));
                }
                self.folder_on(machine, p).await?
            }
        };
        let secrets = secrets.unwrap_or(old.is_some_and(|c| c.secrets));
        self.store.put_checkout(project, machine, &path, secrets).await.map_err(|e| if e.to_string().contains("UNIQUE") { format!("{path} on {machine} is another project's checkout") } else { e.to_string() })?;
        let _ = self.events.send(json!({"kind": "project", "project": project}));
        self.store.checkout(project, machine).await.map_err(e)?.ok_or_else(|| "it went away".into())
    }

    /// Where a folder on a machine really is; an error when it isn't one, or isn't registered there.
    async fn folder_on(&self, machine: &str, path: &str) -> Result<String, String> {
        if !Path::new(path).is_absolute() {
            return Err(format!("{path}: the folder's whole path on {machine}"));
        }
        let m = self.machine_now(machine);
        let ask = |op: FileOp| m.file(FileCall { cwd: "/".into(), roots: vec!["/".into()], op });
        let why = |e: Refused| match e {
            Refused::Failed(e) => e,
            Refused::Outside(p) => format!("{} can't be reached", p.display()),
        };
        ask(FileOp::Ls(files::Ls { path: Some(path.into()) })).await.map_err(why)?;
        ask(FileOp::Locate(path.into())).await.map_err(why)
    }

    /// Forgets a project's checkout on another machine (its folder stays).
    pub async fn remove_checkout(&self, project: &str, machine: &str) -> Result<(), String> {
        let e = |e: sqlx::Error| e.to_string();
        if machine == SERVER {
            return Err("the server's is the project's own folder: change the project's path".into());
        }
        if self.active_on(project, machine).await? > 0 {
            return Err(format!("{project} has tasks going on on {machine}: cancel them first"));
        }
        if let Some(w) = self.store.persistent_worktrees(project, machine).await.map_err(e)?.first() {
            return Err(format!("{project} has persistent worktrees on {machine} ({}): remove them first", w.name));
        }
        if !self.store.remove_checkout(project, machine).await.map_err(e)? {
            return Err(format!("{project} has no checkout on {machine}"));
        }
        let _ = self.events.send(json!({"kind": "project", "project": project}));
        Ok(())
    }

    /// The machine a new task of a project works on: the one asked for, its
    /// parent's (same project), the server, or the only one with a checkout.
    pub(crate) async fn pick_machine(&self, project: &str, asked: Option<&str>, parent: Option<&Task>) -> Result<String, String> {
        let all = self.store.checkouts(project).await.map_err(|e| e.to_string())?;
        let has = |m: &str| all.iter().any(|c| c.machine == m);
        let names = || all.iter().map(|c| c.machine.as_str()).collect::<Vec<_>>().join(", ");
        let m = match (asked.map(str::trim).filter(|m| !m.is_empty()), parent.filter(|t| t.project == project)) {
            (Some(m), _) => m.to_string(),
            (None, Some(t)) if has(&t.machine) => t.machine.clone(),
            _ if has(SERVER) => SERVER.into(),
            _ => match &all[..] {
                [one] => one.machine.clone(),
                [] => return Err(format!("{project} has no checkout anywhere: give it a folder")),
                _ => return Err(format!("machine: which one? {project} has checkouts on {}", names())),
            },
        };
        if !has(&m) {
            return Err(format!("{project} has no checkout on {m} (it has one on: {})", names()));
        }
        if !self.connected(&m) {
            return Err(away(&m));
        }
        Ok(m)
    }

    /// Whether a task's commands get its project's secrets: on the server, or when its checkout says so.
    pub async fn gets_secrets(&self, t: &Task) -> bool {
        t.machine == SERVER || self.store.checkout(&t.project, &t.machine).await.ok().flatten().is_some_and(|c| c.secrets)
    }
}
