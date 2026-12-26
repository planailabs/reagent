//! Talking to the supervisor: one connection for requests (made again when
//! it's lost: the supervisor restarted), and separate ones for event streams.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{Mutex, Notify, broadcast, mpsc, oneshot};

use crate::proto::*;

pub trait Duplex: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Duplex for T {}
/// A two-way byte stream.
pub type Stream = Box<dyn Duplex>;
/// How a supervisor is reached.
pub type Connect = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Stream, String>> + Send>> + Send + Sync>;

/// How requests are made when there's more to it than a stream.
pub type Caller = Arc<dyn Fn(Request) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send>> + Send + Sync>;
/// What gets the `{"event": …}` lines.
pub type Events = Box<dyn Fn(Value) + Send>;

type Pending = Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

/// Requests over a stream of JSON lines: `{"rid": n, …}` answered by
/// `{"rid": n, "ok": …}` or `{"rid": n, "err": …}`, in any order.
pub struct Rpc {
    tx: mpsc::UnboundedSender<String>,
    pending: Pending,
    alive: Arc<AtomicBool>,
    ended: Arc<Notify>,
    next: AtomicU64,
    gone: &'static str,
}

impl Rpc {
    /// `events` gets the `{"event": …}` lines; `gone` is what who still waits is told when the stream ends.
    pub fn new(s: Stream, events: Option<Events>, gone: &'static str) -> Rpc {
        let (r, mut w) = tokio::io::split(s);
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let pending: Pending = Default::default();
        let alive = Arc::new(AtomicBool::new(true));
        let ended = Arc::new(Notify::new());
        tokio::spawn(async move {
            while let Some(mut l) = rx.recv().await {
                l.push('\n');
                if w.write_all(l.as_bytes()).await.is_err() || w.flush().await.is_err() {
                    break;
                }
            }
            // Nobody asks any more: the other side sees the end.
            let _ = w.shutdown().await;
        });
        let (p, a, e2) = (pending.clone(), alive.clone(), ended.clone());
        tokio::spawn(async move {
            let mut lines = BufReader::new(r).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                if let Some(e) = v.get("event") {
                    if let Some(f) = &events {
                        f(e.clone());
                    }
                    continue;
                }
                let Some(id) = v["rid"].as_u64() else { continue };
                if let Some(tx) = p.lock().unwrap().remove(&id) {
                    let r = match v.get("err") {
                        Some(e) => Err(e.as_str().unwrap_or("error").to_string()),
                        None => Ok(v["ok"].clone()),
                    };
                    let _ = tx.send(r);
                }
            }
            a.store(false, Ordering::SeqCst);
            for (_, tx) in p.lock().unwrap().drain() {
                let _ = tx.send(Err(gone.into()));
            }
            e2.notify_waiters();
        });
        Rpc { tx, pending, alive, ended, next: AtomicU64::new(1), gone }
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Until the stream ends.
    pub async fn ended(&self) {
        let n = self.ended.notified();
        tokio::pin!(n);
        n.as_mut().enable();
        if self.alive() {
            n.await;
        }
    }

    /// Asks (a JSON object).
    pub async fn call(&self, mut req: Value) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        req["rid"] = json!(id);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        // It may have ended before this was noted: nobody would answer.
        if self.tx.send(req.to_string()).is_err() || !self.alive() {
            self.pending.lock().unwrap().remove(&id);
            return Err(self.gone.into());
        }
        rx.await.map_err(|_| self.gone.to_string())?
    }
}

pub const GONE: &str = "the supervisor went away";

/// Puts `<prefix>:` in front of the job and terminal ids of an answer or an
/// event, or (`add` false) takes it off those of a request.
fn mark(v: &mut Value, prefix: &str, add: bool) {
    match v {
        Value::Array(all) => all.iter_mut().for_each(|v| mark(v, prefix, add)),
        Value::Object(o) => {
            for k in ["id", "job", "pty"] {
                match o.get_mut(k) {
                    Some(Value::String(id)) => {
                        *id = if add { format!("{prefix}:{id}") } else { id.strip_prefix(prefix).and_then(|r| r.strip_prefix(':')).unwrap_or(id).to_string() };
                    }
                    Some(inner) => mark(inner, prefix, add),
                    None => {}
                }
            }
        }
        _ => {}
    }
}

enum Via {
    Stream(Connect),
    Calls(Caller),
}

pub struct Client {
    via: Via,
    /// In front of every id: whose supervisor it is (`laptop:j12`).
    prefix: Option<String>,
    conn: Mutex<Option<Arc<Rpc>>>,
    /// Every job's end (`Event::Exit`), from the request connection.
    exits: broadcast::Sender<Event>,
}

impl Client {
    /// A client for the supervisor on `socket` (connects on first use).
    pub fn new(socket: &Path) -> Arc<Self> {
        let socket = PathBuf::from(socket);
        Self::over(Arc::new(move || {
            let socket = socket.clone();
            Box::pin(async move { UnixStream::connect(&socket).await.map(|s| Box::new(s) as Stream).map_err(|e| e.to_string()) })
        }), None)
    }

    fn with(via: Via, prefix: Option<String>) -> Arc<Self> {
        Arc::new(Client { via, prefix, conn: Mutex::new(None), exits: broadcast::channel(1024).0 })
    }

    /// A client for a supervisor reached some other way; with a prefix, its ids carry it.
    pub fn over(connect: Connect, prefix: Option<&str>) -> Arc<Self> {
        Self::with(Via::Stream(connect), prefix.map(Into::into))
    }

    /// A client whose requests `f` makes (no events).
    pub fn through(f: Caller) -> Arc<Self> {
        Self::with(Via::Calls(f), None)
    }

    /// Every job's end, as the supervisor reports it.
    pub fn exits(&self) -> broadcast::Receiver<Event> {
        self.exits.subscribe()
    }

    async fn open(&self, events: broadcast::Sender<Event>) -> Result<Rpc, String> {
        let Via::Stream(connect) = &self.via else { return Err("no events this way".into()) };
        let s = connect().await.map_err(|e| format!("the supervisor can't be reached: {e}"))?;
        let prefix = self.prefix.clone();
        let hear: Events = Box::new(move |mut e| {
            if let Some(p) = &prefix {
                mark(&mut e, p, true);
            }
            if let Ok(e) = serde_json::from_value(e) {
                let _ = events.send(e);
            }
        });
        Ok(Rpc::new(s, Some(hear), GONE))
    }

    fn asked(&self, req: &Request) -> Value {
        let mut v = serde_json::to_value(req).unwrap();
        if let Some(p) = &self.prefix {
            mark(&mut v, p, false);
        }
        v
    }

    pub async fn call(&self, req: Request) -> Result<Value, String> {
        if let Via::Calls(f) = &self.via {
            return f(req).await;
        }
        let rpc = {
            let mut c = self.conn.lock().await;
            match c.as_ref().filter(|c| c.alive()) {
                Some(c) => c.clone(),
                None => {
                    let rpc = Arc::new(self.open(self.exits.clone()).await?);
                    // This connection hears every job's end.
                    rpc.call(serde_json::to_value(Request::Subscribe { job: None, pty: None, exits: true }).unwrap()).await?;
                    *c = Some(rpc.clone());
                    rpc
                }
            }
        };
        let mut v = rpc.call(self.asked(&req)).await?;
        if let Some(p) = &self.prefix {
            mark(&mut v, p, true);
        }
        Ok(v)
    }

    /// A stream of a job's output or a terminal's bytes, on its own connection
    /// (dropped: unsubscribed).
    pub async fn stream(&self, job: Option<&str>, pty: Option<&str>) -> Result<broadcast::Receiver<Event>, String> {
        let (tx, rx) = broadcast::channel(4096);
        let rpc = self.open(tx.clone()).await?;
        rpc.call(self.asked(&Request::Subscribe { job: job.map(Into::into), pty: pty.map(Into::into), exits: false })).await?;
        // The connection lives while someone listens; its end ends the stream.
        tokio::spawn(async move {
            while tx.receiver_count() > 0 && rpc.alive() {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        });
        Ok(rx)
    }

    async fn typed<T: serde::de::DeserializeOwned>(&self, req: Request) -> Result<T, String> {
        serde_json::from_value(self.call(req).await?).map_err(|e| e.to_string())
    }

    pub async fn ping(&self) -> Result<Value, String> {
        self.call(Request::Ping).await
    }

    pub async fn spawn(&self, a: SpawnArgs) -> Result<JobMeta, String> {
        self.typed(Request::Spawn(a)).await
    }

    pub async fn jobs(&self, owner: Option<&str>) -> Result<Vec<JobMeta>, String> {
        self.typed(Request::Jobs { owner: owner.map(Into::into) }).await
    }

    pub async fn job(&self, id: &str) -> Result<JobMeta, String> {
        self.typed(Request::Job { id: id.into() }).await
    }

    pub async fn wait(&self, id: &str, timeout_ms: u64) -> Result<(Waited, JobMeta), String> {
        let v = self.call(Request::Wait { id: id.into(), timeout_ms }).await?;
        Ok((serde_json::from_value(v["waited"].clone()).map_err(|e| e.to_string())?, serde_json::from_value(v["job"].clone()).map_err(|e| e.to_string())?))
    }

    pub async fn background(&self, id: &str) -> Result<JobMeta, String> {
        self.typed(Request::Background { id: id.into() }).await
    }

    pub async fn input(&self, id: &str, text: &str, close: bool) -> Result<(), String> {
        self.call(Request::Input { id: id.into(), text: text.into(), close }).await.map(|_| ())
    }

    pub async fn kill(&self, id: &str, signal: Option<i32>) -> Result<(), String> {
        self.call(Request::Kill { id: id.into(), signal }).await.map(|_| ())
    }

    pub async fn ack(&self, id: &str) -> Result<(), String> {
        self.call(Request::Ack { id: id.into() }).await.map(|_| ())
    }

    pub async fn pty_open(&self, a: PtyArgs) -> Result<PtyMeta, String> {
        self.typed(Request::PtyOpen(a)).await
    }

    pub async fn pty_send(&self, id: &str, bytes: &[u8]) -> Result<(), String> {
        use base64::Engine;
        self.call(Request::PtySend { id: id.into(), data: base64::engine::general_purpose::STANDARD.encode(bytes) }).await.map(|_| ())
    }

    pub async fn pty_screen(&self, id: &str, quiet_ms: u64, scrollback: usize) -> Result<Value, String> {
        self.call(Request::PtyScreen { id: id.into(), quiet_ms, scrollback }).await
    }

    pub async fn pty_resize(&self, id: &str, cols: u16, rows: u16) -> Result<PtyMeta, String> {
        self.typed(Request::PtyResize { id: id.into(), cols, rows }).await
    }

    pub async fn pty_close(&self, id: &str) -> Result<(), String> {
        self.call(Request::PtyClose { id: id.into() }).await.map(|_| ())
    }

    pub async fn ptys(&self, owner: Option<&str>) -> Result<Vec<PtyMeta>, String> {
        self.typed(Request::Ptys { owner: owner.map(Into::into) }).await
    }

    pub async fn shutdown(&self) -> Result<(), String> {
        self.call(Request::Shutdown).await.map(|_| ())
    }
}
