//! A machine elsewhere: what's asked of it goes over a stream of JSON lines
//! (`Rpc`) to the `reagent-local` there, which answers with the same code
//! (`serve`). Its supervisor is reached over streams of their own, which it
//! opens when asked to (`Dial`).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reagent_supervisor as sup;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sup::client::{Rpc, Stream};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::limits::{self, Limits};
use crate::{Context, ContextQuery, Exec, FileCall, Host, Lines, Terminal, context, files, git, skills};

/// What both sides must agree on: raised when an operation changes its meaning.
pub const PROTOCOL: u32 = 1;
/// How long a greeting, or a stream asked for, may take.
const PATIENCE: Duration = Duration::from_secs(15);

/// What a machine says about itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub version: String,
    pub os: String,
    pub arch: String,
    /// This run of it: what it remembers of earlier requests goes with it.
    pub run: String,
    /// Where worktrees go there.
    pub worktrees: std::path::PathBuf,
}

impl Hello {
    /// This process's (`host`: the machine it serves; none: the server, asking).
    pub fn of(host: Option<&Host>) -> Hello {
        Hello {
            protocol: PROTOCOL,
            version: env!("CARGO_PKG_VERSION").into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            run: host.map(|h| h.run.clone()).unwrap_or_default(),
            worktrees: host.map(|h| h.worktrees()).unwrap_or_default(),
        }
    }
}

/// What a machine is asked.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    /// Who are you? (With who asks.)
    Hello(Hello),
    /// Not served, and why; the stream ends.
    Refused(String),
    /// Open a stream to your supervisor and bring it here under this name.
    Dial(String),
    File(FileCall),
    Git(git::GitOp),
    Context(ContextQuery),
    Skill(std::path::PathBuf),
    Exec(Exec),
    Terminal(Terminal),
    Output { job: String, lines: Lines },
    Tail { job: String, n: usize },
    Scratchpad(String),
    /// Files for a task, into its scratchpad.
    Put(Put),
    /// The folders registered there.
    Folders,
}

/// A folder of files (a skill's) for a task: made in its scratchpad as `name`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Put {
    pub task: String,
    pub name: String,
    pub files: Vec<PutFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PutFile {
    /// Relative to the folder.
    pub path: String,
    /// Base64.
    pub data: String,
    pub executable: bool,
}

/// A folder the machine's owner registered, and the project they said it's of.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub path: std::path::PathBuf,
    pub project: Option<String>,
}

impl Ask {
    /// Doing it twice isn't doing it once (a command has a key of its own).
    pub fn changes(&self) -> bool {
        match self {
            Ask::File(c) => c.op.writes(),
            Ask::Git(op) => matches!(op, git::GitOp::Add(_) | git::GitOp::Merge(_) | git::GitOp::Remove(_)),
            Ask::Terminal(_) => true,
            _ => false,
        }
    }
}

pub struct Remote {
    pub name: String,
    pub hello: Hello,
    rpc: Rpc,
    dials: Arc<Dials>,
    sup: Arc<sup::Client>,
    /// Ends its connection.
    pub stop: CancellationToken,
}

/// Streams asked for and not here yet.
#[derive(Default)]
struct Dials(Mutex<HashMap<String, oneshot::Sender<Stream>>>);

pub const GONE: &str = "the machine went away";

impl Remote {
    /// Greets the machine on `s`; another protocol is refused, both sides told which is older.
    pub async fn greet(name: &str, s: Stream, stop: CancellationToken) -> Result<Arc<Remote>, String> {
        let rpc = Rpc::new(s, None, GONE);
        let mine = Hello::of(None);
        let said = tokio::time::timeout(PATIENCE, rpc.call(json!({"ask": Ask::Hello(mine.clone())}))).await.map_err(|_| "it didn't say hello".to_string())??;
        let hello: Hello = serde_json::from_value(said).map_err(|e| format!("its hello: {e}"))?;
        if hello.protocol != mine.protocol {
            let older = if hello.protocol < mine.protocol { format!("reagent-local on {name}") } else { "reagent (the server)".into() };
            let how = if hello.protocol < mine.protocol { " (`reagent-local update` there)" } else { "" };
            let why = format!("{older} is older: update it{how} (reagent {} speaks protocol {}, reagent-local {} protocol {})", mine.version, mine.protocol, hello.version, hello.protocol);
            let _ = tokio::time::timeout(PATIENCE, rpc.call(json!({"ask": Ask::Refused(why.clone())}))).await;
            return Err(why);
        }
        Ok(Arc::new_cyclic(|me: &std::sync::Weak<Remote>| {
            let me = me.clone();
            let connect: sup::client::Connect = Arc::new(move || {
                let me = me.clone();
                Box::pin(async move { me.upgrade().ok_or(GONE)?.dial().await })
            });
            Remote { name: name.into(), hello, rpc, dials: Default::default(), sup: sup::Client::over(connect, Some(name)), stop }
        }))
    }

    pub fn sup(&self) -> &Arc<sup::Client> {
        &self.sup
    }

    pub fn alive(&self) -> bool {
        self.rpc.alive()
    }

    /// Until its connection ends.
    pub async fn ended(&self) {
        self.rpc.ended().await
    }

    pub async fn ask<T: DeserializeOwned>(&self, a: Ask) -> Result<T, String> {
        self.ask_once(&a, None).await
    }

    /// With a key: asked again with it (its answer was lost), it isn't done again.
    pub async fn ask_once<T: DeserializeOwned>(&self, a: &Ask, key: Option<&str>) -> Result<T, String> {
        serde_json::from_value(self.rpc.call(json!({"ask": a, "key": key})).await?).map_err(|e| format!("an answer of {}: {e}", self.name))
    }

    /// A stream to its supervisor.
    async fn dial(&self) -> Result<Stream, String> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let (tx, rx) = oneshot::channel();
        self.dials.0.lock().unwrap().insert(id.clone(), tx);
        let got = async {
            self.ask::<Value>(Ask::Dial(id.clone())).await?;
            tokio::time::timeout(PATIENCE, rx).await.map_err(|_| "it didn't open a stream".to_string())?.map_err(|_| GONE.to_string())
        }
        .await;
        self.dials.0.lock().unwrap().remove(&id);
        got.map_err(|e| format!("{}: {e}", self.name))
    }

    /// Is this stream one it was asked for?
    pub fn expects(&self, id: &str) -> bool {
        self.dials.0.lock().unwrap().contains_key(id)
    }

    /// The stream it brought; false: nobody asked for it (any more).
    pub fn brought(&self, id: &str, s: Stream) -> bool {
        let tx = self.dials.0.lock().unwrap().remove(id);
        tx.is_some_and(|tx| tx.send(s).is_ok())
    }
}

/// Opens a stream to the server under a name and joins it to the supervisor here.
pub type Dial = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

/// Serves this machine on `s` until it ends: why, when the server refused it.
pub async fn serve(host: Arc<Host>, s: Stream, dial: Dial) -> Result<(), String> {
    let (r, mut w) = tokio::io::split(s);
    let (tx, mut rx) = mpsc::channel::<String>(64);
    let writer = tokio::spawn(async move {
        while let Some(mut l) = rx.recv().await {
            l.push('\n');
            if w.write_all(l.as_bytes()).await.is_err() || w.flush().await.is_err() {
                break;
            }
        }
        let _ = w.shutdown().await;
    });
    let mut refused = None;
    let mut lines = BufReader::new(r).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(mut v) = serde_json::from_str::<Value>(&line) else { continue };
        let rid = v["rid"].clone();
        let (host, dial, tx) = (host.clone(), dial.clone(), tx.clone());
        let ask = serde_json::from_value::<Ask>(v["ask"].take());
        let key = v["key"].as_str().map(String::from);
        if let Ok(Ask::Refused(why)) = &ask {
            refused = Some(why.clone());
        }
        tokio::spawn(async move {
            let r = match ask {
                // This task goes on when the connection is lost: asked again, its answer is there.
                Ok(a) => match key {
                    Some(k) => host.answered(&k).get_or_init(|| answer(&host, &dial, a)).await.clone(),
                    None => answer(&host, &dial, a).await,
                },
                Err(e) => Err(format!("this reagent-local doesn't know that request: {e}")),
            };
            let out = match r {
                Ok(v) => json!({"rid": rid, "ok": v}),
                Err(e) => json!({"rid": rid, "err": e}),
            };
            let _ = tx.send(out.to_string()).await;
        });
    }
    drop(tx);
    let _ = writer.await;
    refused.map_or(Ok(()), Err)
}

/// Work on the disk: off the async threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.map_err(|e| e.to_string())
}

/// Whether this machine lets it (files are checked where their links lead: `files::run`).
fn check(a: &Ask, l: &Limits) -> Result<(), String> {
    match a {
        Ask::Hello(_) | Ask::Refused(_) | Ask::Dial(_) | Ask::File(_) | Ask::Folders => Ok(()),
        Ask::Put(p) => limits::id(&p.task),
        Ask::Git(op) => op.places().into_iter().try_for_each(|p| l.place(p)),
        Ask::Context(q) => l.place(&q.cwd).and_then(|_| l.place(&q.project)),
        Ask::Skill(dir) => l.place(dir),
        Ask::Exec(e) => limits::id(&e.task).and_then(|_| l.place(e.cwd.as_ref())).and_then(|_| l.command(&e.cmd)),
        Ask::Terminal(t) => limits::id(&t.task).and_then(|_| l.place(t.cwd.as_ref())).and_then(|_| l.command(t.cmd.as_deref().unwrap_or_default())),
        Ask::Output { job, .. } | Ask::Tail { job, .. } => limits::id(job),
        Ask::Scratchpad(task) => limits::id(task),
    }
}

/// What the server may ask of the supervisor itself: jobs and terminals that
/// are there. Starting one goes through `Ask`, where the limits are.
const SUPERVISOR: [&str; 14] = ["ping", "jobs", "job", "wait", "background", "input", "kill", "ack", "pty_send", "pty_screen", "pty_resize", "pty_close", "ptys", "subscribe"];

/// A stream to the supervisor for the server: anything else is refused.
pub fn guarded(sup: Stream) -> Stream {
    let (near, far) = tokio::io::duplex(256 * 1024);
    let (sr, mut sw) = tokio::io::split(sup);
    let (fr, fw) = tokio::io::split(far);
    // Whole lines from two sides.
    let fw = Arc::new(tokio::sync::Mutex::new(fw));
    let out = fw.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(fr).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
            let op = v["op"].as_str().unwrap_or_default();
            let sent = if SUPERVISOR.contains(&op) {
                // As it was understood here, not as it was written.
                sw.write_all(format!("{v}\n").as_bytes()).await
            } else {
                out.lock().await.write_all(format!("{}\n", json!({"rid": v["rid"], "err": format!("{op:?} isn't for the server to ask of a machine's supervisor")})).as_bytes()).await
            };
            if sent.is_err() {
                break;
            }
        }
        let _ = sw.shutdown().await;
    });
    tokio::spawn(async move {
        let mut lines = BufReader::new(sr).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            if fw.lock().await.write_all(format!("{l}\n").as_bytes()).await.is_err() {
                break;
            }
        }
        let _ = fw.lock().await.shutdown().await;
    });
    Box::new(near)
}

async fn answer(host: &Arc<Host>, dial: &Dial, a: Ask) -> Result<Value, String> {
    let limits = host.limits();
    check(&a, &limits)?;
    Ok(match a {
        Ask::Hello(_) => json!(Hello::of(Some(host))),
        Ask::Refused(_) => json!(null),
        Ask::Dial(id) => json!(dial(id).await?),
        Ask::File(c) => json!(blocking(move || files::run(&c, &limits)).await?),
        Ask::Git(op) => blocking(move || git::run(&op)).await??,
        Ask::Context(q) => json!(blocking::<Context>(move || context::read(&q)).await?),
        Ask::Skill(dir) => json!(blocking(move || skills::load(&dir)).await??),
        Ask::Exec(e) => json!(host.exec(e).await?),
        Ask::Terminal(t) => json!(host.terminal(t).await?),
        Ask::Output { job, lines } => host.output(&job, &lines)?,
        Ask::Tail { job, n } => json!(sup::tail(&host.data, &job, n)),
        Ask::Scratchpad(task) => json!(host.scratchpad(&task)),
        Ask::Put(p) => {
            let host = host.clone();
            json!(blocking(move || host.put(&p)).await??)
        }
        Ask::Folders => json!(host.folders()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileOp, Machine, Refused};

    /// A machine served over a stream in this process, its supervisor included.
    async fn served(d: &std::path::Path, limits: Limits) -> (Arc<Remote>, Machine, CancellationToken) {
        let server = sup::server::Supervisor::new(d).unwrap();
        let socket = d.join("supervisor.sock");
        let sk = socket.clone();
        tokio::spawn(async move { server.serve(&sk).await });
        while !socket.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let host = Arc::new(Host::new(d, &d.join("scratch"), sup::Client::new(&socket)));
        host.set_limits(limits);
        let (near, far) = tokio::io::duplex(1024);
        let cell: Arc<Mutex<Option<Arc<Remote>>>> = Default::default();
        let c2 = cell.clone();
        let dial: Dial = Arc::new(move |id| {
            let (remote, socket) = (c2.lock().unwrap().clone().unwrap(), socket.clone());
            Box::pin(async move {
                let s = tokio::net::UnixStream::connect(&socket).await.map_err(|e| e.to_string())?;
                assert!(remote.expects(&id) && !remote.expects("another"));
                assert!(remote.brought(&id, guarded(Box::new(s))));
                Ok(())
            })
        });
        let cut = CancellationToken::new();
        let c3 = cut.clone();
        tokio::spawn(async move {
            tokio::select! { _ = serve(host, Box::new(far), dial) => {}, _ = c3.cancelled() => {} }
        });
        let r = Remote::greet("laptop", Box::new(near), CancellationToken::new()).await.unwrap();
        *cell.lock().unwrap() = Some(r.clone());
        (r.clone(), Machine::elsewhere(r), cut)
    }

    #[tokio::test]
    async fn a_machine_elsewhere_does_what_this_one_does() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().canonicalize().unwrap();
        let (r, m, cut) = served(&dir, Limits::default()).await;
        assert_eq!(r.hello.protocol, PROTOCOL);
        let call = |roots: Vec<std::path::PathBuf>, op: Value| FileCall { cwd: dir.clone(), roots, op: serde_json::from_value::<FileOp>(op).unwrap() };
        // Larger than the stream's buffer.
        let text = "line\n".repeat(5000);
        m.file(call(vec![dir.clone()], json!({"write": {"path": "a.txt", "text": text}}))).await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), text);
        assert_eq!(m.file(call(vec![], json!({"read": {"path": "a.txt"}}))).await, Err(Refused::Outside(dir.join("a.txt"))), "outside stays that, not an error");
        assert!(matches!(m.file(call(vec![dir.clone()], json!({"read": {"path": "b.txt"}}))).await, Err(Refused::Failed(_))));
        assert!(m.branch(&dir).await.unwrap_err().contains("isn't a git repository"));
        std::fs::write(dir.join("AGENTS.md"), "be kind").unwrap();
        assert_eq!(m.context(ContextQuery { cwd: dir.clone(), project: dir.clone(), touched: vec![] }).await.unwrap().agents.unwrap().text, "be kind");
        assert!(m.scratchpad("t").await.unwrap().is_dir());
        // A command, waited for over a stream the machine brought.
        let e = Exec { task: "t".into(), cmd: "echo hi; exit 4".into(), cwd: dir.display().to_string(), env: vec![], devshell: None, name: None, fg: true, stdin: None, key: "k".into() };
        let j = m.exec(e).await.unwrap();
        let (_, meta) = m.sup().wait(&j.id, 5000).await.unwrap();
        assert!(j.id.starts_with("laptop:j") && meta.id == j.id, "{}", j.id);
        assert_eq!((meta.exit, m.tail(&j.id, 5).await.as_str()), (Some(4), "hi"));
        assert_eq!(m.output(&j.id, Lines::default()).await.unwrap()["text"][0]["text"], "hi");
        // Cut: who waits is told, and so is who asks after.
        let m2 = m.clone();
        let long = Exec { task: "t".into(), cmd: "sleep 5".into(), cwd: "/".into(), env: vec![], devshell: None, name: None, fg: true, stdin: None, key: "k2".into() };
        m.exec(long).await.unwrap();
        let ended = tokio::spawn(async move { r.ended().await });
        cut.cancel();
        tokio::time::timeout(Duration::from_secs(5), ended).await.unwrap().unwrap();
        assert!(m2.status("/").await.unwrap_err().contains("went away"));
    }

    #[tokio::test]
    async fn the_machine_keeps_to_its_limits_whatever_it_is_asked() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().canonicalize().unwrap();
        let (code, other) = (d.join("code"), d.join("other"));
        for p in [&code, &other] {
            std::fs::create_dir_all(p).unwrap();
            std::fs::write(p.join(".env"), "KEY=1").unwrap();
            std::fs::write(p.join("a.txt"), "KEY=no").unwrap();
        }
        let limits = Limits::new(&[code.clone()], &["**/.env".into()], &["rm *".into()], None).unwrap();
        let (_r, m, _cut) = served(&d, limits).await;
        // The server says it may go anywhere.
        let file = |op: Value| m.file(FileCall { cwd: code.clone(), roots: vec!["/".into()], op: serde_json::from_value::<FileOp>(op).unwrap() });
        assert!(file(json!({"read": {"path": "a.txt"}})).await.is_ok());
        for op in [json!({"read": {"path": "../other/a.txt"}}), json!({"read": {"path": ".env"}}), json!({"write": {"path": other.join("x"), "text": "no"}}), json!({"ls": {"path": "/"}})] {
            assert!(matches!(file(op.clone()).await, Err(Refused::Failed(_))), "{op}");
        }
        let found = file(json!({"grep": {"pattern": "KEY"}})).await.unwrap();
        assert!(found.contains("a.txt") && !found.contains(".env"), "{found}");
        assert!(m.status(&other.display().to_string()).await.unwrap_err().contains("none of the folders"));
        assert!(m.context(ContextQuery { cwd: other.clone(), project: code.clone(), touched: vec![] }).await.is_err());
        let run = |cmd: &str, cwd: &std::path::Path, task: &str| m.exec(Exec { task: task.into(), cmd: cmd.into(), cwd: cwd.display().to_string(), env: vec![], devshell: None, name: None, fg: true, stdin: None, key: cmd.into() });
        assert!(run("true", &other, "t").await.is_err());
        assert!(run("true; rm x", &code, "t").await.unwrap_err().contains("denied"));
        assert!(run("true", &code, "../../t").await.unwrap_err().contains("isn't an id"));
        assert!(m.scratchpad("../x").await.is_err() && m.output("../../x", Lines::default()).await.is_err());
        let j = run("echo ok", &code, "t").await.unwrap();
        m.sup().wait(&j.id, 5000).await.unwrap();
        // Nor past them, over the stream to its supervisor.
        let e = m.sup().spawn(sup::SpawnArgs { cmd: "touch gone".into(), cwd: other.display().to_string(), ..Default::default() }).await.unwrap_err();
        assert!(e.contains("isn't for the server"), "{e}");
        assert!(m.sup().pty_open(sup::PtyArgs { cwd: "/".into(), cols: 80, rows: 24, ..Default::default() }).await.is_err());
        assert!(m.sup().shutdown().await.is_err() && !other.join("gone").exists());
        assert_eq!(m.sup().jobs(None).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn another_protocol_is_refused_and_both_know_why() {
        let (near, far) = tokio::io::duplex(1024);
        let other = tokio::spawn(async move {
            // An older reagent-local, by hand.
            let (r, mut w) = tokio::io::split(far);
            let mut lines = BufReader::new(r).lines();
            let v: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            let old = Hello { protocol: 0, version: "0.0.1".into(), ..Hello::of(None) };
            w.write_all(format!("{}\n", json!({"rid": v["rid"], "ok": old})).as_bytes()).await.unwrap();
            let v: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            w.write_all(format!("{}\n", json!({"rid": v["rid"], "ok": null})).as_bytes()).await.unwrap();
            v["ask"]["refused"].as_str().unwrap().to_string()
        });
        let why = Remote::greet("laptop", Box::new(near), CancellationToken::new()).await.err().unwrap();
        assert!(why.starts_with("reagent-local on laptop is older"), "{why}");
        assert_eq!(other.await.unwrap(), why);
    }
}
