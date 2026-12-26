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
}

impl Hello {
    pub fn here() -> Hello {
        Hello { protocol: PROTOCOL, version: env!("CARGO_PKG_VERSION").into(), os: std::env::consts::OS.into(), arch: std::env::consts::ARCH.into() }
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

const GONE: &str = "the machine went away";

impl Remote {
    /// Greets the machine on `s`; another protocol is refused, both sides told which is older.
    pub async fn greet(name: &str, s: Stream, stop: CancellationToken) -> Result<Arc<Remote>, String> {
        let rpc = Rpc::new(s, None, GONE);
        let mine = Hello::here();
        let said = tokio::time::timeout(PATIENCE, rpc.call(json!({"ask": Ask::Hello(mine.clone())}))).await.map_err(|_| "it didn't say hello".to_string())??;
        let hello: Hello = serde_json::from_value(said).map_err(|e| format!("its hello: {e}"))?;
        if hello.protocol != mine.protocol {
            let older = if hello.protocol < mine.protocol { format!("reagent-local on {name}") } else { "reagent (the server)".into() };
            let why = format!("{older} is older: update it (reagent {} speaks protocol {}, reagent-local {} protocol {})", mine.version, mine.protocol, hello.version, hello.protocol);
            let _ = tokio::time::timeout(PATIENCE, rpc.call(json!({"ask": Ask::Refused(why.clone())}))).await;
            return Err(why);
        }
        Ok(Arc::new_cyclic(|me: &std::sync::Weak<Remote>| {
            let me = me.clone();
            let connect: sup::client::Connect = Arc::new(move || {
                let me = me.clone();
                Box::pin(async move { me.upgrade().ok_or(GONE)?.dial().await })
            });
            Remote { name: name.into(), hello, rpc, dials: Default::default(), sup: sup::Client::over(connect), stop }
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
        serde_json::from_value(self.rpc.call(json!({"ask": a})).await?).map_err(|e| format!("an answer of {}: {e}", self.name))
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
        if let Ok(Ask::Refused(why)) = &ask {
            refused = Some(why.clone());
        }
        tokio::spawn(async move {
            let r = match ask {
                Ok(a) => answer(&host, &dial, a).await,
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

async fn answer(host: &Arc<Host>, dial: &Dial, a: Ask) -> Result<Value, String> {
    Ok(match a {
        Ask::Hello(_) => json!(Hello::here()),
        Ask::Refused(_) => json!(null),
        Ask::Dial(id) => json!(dial(id).await?),
        Ask::File(c) => json!(blocking(move || files::run(&c)).await?),
        Ask::Git(op) => blocking(move || git::run(&op)).await??,
        Ask::Context(q) => json!(blocking::<Context>(move || context::read(&q)).await?),
        Ask::Skill(dir) => json!(blocking(move || skills::load(&dir)).await??),
        Ask::Exec(e) => json!(host.exec(e).await?),
        Ask::Terminal(t) => json!(host.terminal(t).await?),
        Ask::Output { job, lines } => host.output(&job, &lines)?,
        Ask::Tail { job, n } => json!(sup::tail(&host.data, &job, n)),
        Ask::Scratchpad(task) => json!(host.scratchpad(&task)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileOp, Machine, Refused};

    /// A machine served over a stream in this process, its supervisor included.
    async fn served(d: &std::path::Path) -> (Arc<Remote>, Machine, CancellationToken) {
        let server = sup::server::Supervisor::new(d).unwrap();
        let socket = d.join("supervisor.sock");
        let sk = socket.clone();
        tokio::spawn(async move { server.serve(&sk).await });
        while !socket.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let host = Arc::new(Host { data: d.into(), scratch: d.join("scratch"), sup: sup::Client::new(&socket) });
        let (near, far) = tokio::io::duplex(1024);
        let cell: Arc<Mutex<Option<Arc<Remote>>>> = Default::default();
        let c2 = cell.clone();
        let dial: Dial = Arc::new(move |id| {
            let (remote, socket) = (c2.lock().unwrap().clone().unwrap(), socket.clone());
            Box::pin(async move {
                let s = tokio::net::UnixStream::connect(&socket).await.map_err(|e| e.to_string())?;
                assert!(remote.expects(&id) && !remote.expects("another"));
                assert!(remote.brought(&id, Box::new(s)));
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
        (r.clone(), Machine::Remote(r), cut)
    }

    #[tokio::test]
    async fn a_machine_elsewhere_does_what_this_one_does() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().canonicalize().unwrap();
        let (r, m, cut) = served(&dir).await;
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
    async fn another_protocol_is_refused_and_both_know_why() {
        let (near, far) = tokio::io::duplex(1024);
        let other = tokio::spawn(async move {
            // An older reagent-local, by hand.
            let (r, mut w) = tokio::io::split(far);
            let mut lines = BufReader::new(r).lines();
            let v: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            let old = Hello { protocol: 0, version: "0.0.1".into(), ..Hello::here() };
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
