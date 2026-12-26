//! A machine elsewhere as it's used: through whatever connection it has
//! now, waiting for one when it's away. What was cut off by a lost
//! connection is asked again: with its key when it changes something, so
//! it's done once.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use reagent_supervisor::{self as sup, Request};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::remote::{Ask, GONE, Remote};

/// How its connection is got: the one it has, or once it has one (an error: not waited for, or no longer).
pub trait Reach: Send + Sync {
    fn remote(&self) -> Pin<Box<dyn Future<Output = Result<Arc<Remote>, String>> + Send + '_>>;
}

/// Only this connection.
impl Reach for Arc<Remote> {
    fn remote(&self) -> Pin<Box<dyn Future<Output = Result<Arc<Remote>, String>> + Send + '_>> {
        Box::pin(async move { if self.alive() { Ok(self.clone()) } else { Err(GONE.into()) } })
    }
}

pub struct Elsewhere {
    pub name: String,
    reach: Box<dyn Reach>,
    sup: Arc<sup::Client>,
}

fn unsure(name: &str) -> String {
    format!("the connection to {name} was lost while this was asked, and its reagent-local (or the supervisor there) restarted meanwhile: it may or may not have been done. Look before doing it again")
}

impl Elsewhere {
    pub fn new(name: &str, reach: Box<dyn Reach>) -> Arc<Elsewhere> {
        Arc::new_cyclic(|me: &Weak<Elsewhere>| {
            let me = me.clone();
            let call: sup::client::Caller = Arc::new(move |req| {
                let me = me.clone();
                Box::pin(async move { me.upgrade().ok_or(GONE)?.supervisor(req).await })
            });
            Elsewhere { name: name.into(), reach, sup: sup::Client::through(call) }
        })
    }

    pub fn sup(&self) -> &Arc<sup::Client> {
        &self.sup
    }

    pub async fn remote(&self) -> Result<Arc<Remote>, String> {
        self.reach.remote().await
    }

    pub async fn ask<T: DeserializeOwned>(&self, a: Ask) -> Result<T, String> {
        let key = a.changes().then(|| uuid::Uuid::new_v4().simple().to_string());
        // The run of its reagent-local that was asked first: only it knows the key.
        let mut asked: Option<String> = None;
        loop {
            let r = self.reach.remote().await?;
            if key.is_some() && asked.as_ref().is_some_and(|run| *run != r.hello.run) {
                return Err(unsure(&self.name));
            }
            match r.ask_once(&a, key.as_deref()).await {
                Err(e) if e == GONE => {
                    asked.get_or_insert_with(|| r.hello.run.clone());
                }
                other => return other,
            }
        }
    }

    /// Asks the supervisor there.
    async fn supervisor(&self, mut req: Request) -> Result<Value, String> {
        let until = match &req {
            Request::Wait { timeout_ms, .. } => Some(Instant::now() + Duration::from_millis(*timeout_ms)),
            _ => None,
        };
        loop {
            // What's left of a wait (none: how it is now).
            if let (Request::Wait { timeout_ms, .. }, Some(t)) = (&mut req, until) {
                *timeout_ms = t.saturating_duration_since(Instant::now()).as_millis() as u64;
            }
            let r = self.reach.remote().await?;
            match r.sup().call(req.clone()).await {
                // Its stream ended: with the machine's connection (noticed a moment later), or with the supervisor.
                Err(e) if e.ends_with(sup::client::GONE) || e.contains(GONE) => {
                    if tokio::time::timeout(Duration::from_secs(2), r.ended()).await.is_err() {
                        return Err(e);
                    }
                    if matches!(req, Request::Input { .. } | Request::PtySend { .. }) {
                        return Err(unsure(&self.name));
                    }
                }
                other => return other,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Mutex;

    use serde_json::json;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::remote::{Dial, serve};
    use crate::{Exec, FileCall, Host, Machine};

    /// What goes wrong with the next request that has this in it.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Cut {
        /// It never arrives.
        Before,
        /// It arrives, and the connection is gone while it's done.
        During,
        /// It's done, and its answer is lost.
        After,
    }

    /// A machine, connected through a line that can be cut.
    struct Line {
        host: Mutex<Arc<Host>>,
        next: Arc<Mutex<Option<(Cut, &'static str)>>>,
        now: tokio::sync::Mutex<Option<Arc<Remote>>>,
        /// Another reagent-local runs there after a cut.
        restarts: bool,
    }

    impl Reach for Arc<Line> {
        fn remote(&self) -> Pin<Box<dyn Future<Output = Result<Arc<Remote>, String>> + Send + '_>> {
            Box::pin(async move {
                let mut now = self.now.lock().await;
                if let Some(r) = now.as_ref().filter(|r| r.alive()) {
                    return Ok(r.clone());
                }
                if self.restarts && now.is_some() {
                    let mut h = self.host.lock().unwrap();
                    *h = Arc::new(Host::new(&h.data.clone(), &h.scratch.clone(), h.sup.clone()));
                }
                let host = self.host.lock().unwrap().clone();
                let r = connect(host, self.next.clone()).await;
                *now = Some(r.clone());
                Ok(r)
            })
        }
    }

    async fn connect(host: Arc<Host>, next: Arc<Mutex<Option<(Cut, &'static str)>>>) -> Arc<Remote> {
        let (near, a) = tokio::io::duplex(1 << 16);
        let (b, far) = tokio::io::duplex(1 << 16);
        let cut = CancellationToken::new();
        let remote: Arc<Mutex<Option<Arc<Remote>>>> = Default::default();
        let (r2, socket) = (remote.clone(), host.data.join("supervisor.sock"));
        let dial: Dial = Arc::new(move |id| {
            let (r, socket) = (r2.lock().unwrap().clone().unwrap(), socket.clone());
            Box::pin(async move {
                r.brought(&id, Box::new(tokio::net::UnixStream::connect(&socket).await.unwrap()));
                Ok(())
            })
        });
        tokio::spawn(serve(host, Box::new(far), dial));
        let ((ar, mut aw), (br, mut bw)) = (tokio::io::split(a), tokio::io::split(b));
        let after = Arc::new(Mutex::new(None::<Value>));
        let (c1, c2, after2) = (cut.clone(), cut.clone(), after.clone());
        tokio::spawn(async move {
            let mut lines = BufReader::new(ar).lines();
            loop {
                let l = tokio::select! { l = lines.next_line() => l, _ = c1.cancelled() => return };
                let Ok(Some(l)) = l else { return };
                let hit = {
                    let mut n = next.lock().unwrap();
                    if n.is_some_and(|(_, what)| l.contains(what)) { n.take().map(|(c, _)| c) } else { None }
                };
                if hit == Some(Cut::Before) {
                    return c1.cancel();
                }
                if hit == Some(Cut::After) {
                    *after2.lock().unwrap() = Some(serde_json::from_str::<Value>(&l).unwrap()["rid"].clone());
                }
                bw.write_all(format!("{l}\n").as_bytes()).await.unwrap();
                if hit == Some(Cut::During) {
                    // It has arrived.
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    return c1.cancel();
                }
            }
        });
        tokio::spawn(async move {
            let mut lines = BufReader::new(br).lines();
            loop {
                let l = tokio::select! { l = lines.next_line() => l, _ = c2.cancelled() => return };
                let Ok(Some(l)) = l else { return };
                let rid = serde_json::from_str::<Value>(&l).unwrap()["rid"].clone();
                if after.lock().unwrap().as_ref() == Some(&rid) {
                    return c2.cancel();
                }
                if aw.write_all(format!("{l}\n").as_bytes()).await.is_err() {
                    return;
                }
            }
        });
        let stop = CancellationToken::new();
        let r = Remote::greet("laptop", Box::new(near), stop).await.unwrap();
        *remote.lock().unwrap() = Some(r.clone());
        r
    }

    async fn line(d: &Path, restarts: bool) -> (Arc<Line>, Machine) {
        let server = sup::server::Supervisor::new(d).unwrap();
        let socket = d.join("supervisor.sock");
        let sk = socket.clone();
        tokio::spawn(async move { server.serve(&sk).await });
        let c = sup::Client::new(&socket);
        while c.ping().await.is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let l = Arc::new(Line { host: Mutex::new(Arc::new(Host::new(d, &d.join("scratch"), c))), next: Default::default(), now: Default::default(), restarts });
        (l.clone(), Machine::Elsewhere(Elsewhere::new("laptop", Box::new(l))))
    }

    fn append(d: &Path) -> FileCall {
        FileCall { cwd: d.into(), roots: vec![d.into()], op: serde_json::from_value(json!({"edit": {"path": "log", "op": "append", "text": "x"}})).unwrap() }
    }

    fn run(d: &Path, key: &str) -> Exec {
        Exec { task: "t".into(), cmd: format!("echo {key} >> ran; sleep 0.3; exit 7"), cwd: d.display().to_string(), env: vec![], devshell: None, name: None, fg: true, stdin: None, key: key.into() }
    }

    #[tokio::test]
    async fn a_lost_connection_never_does_a_thing_twice() {
        for cut in [Cut::Before, Cut::During, Cut::After] {
            let t = tempfile::tempdir().unwrap();
            let d = t.path().canonicalize().unwrap();
            std::fs::write(d.join("log"), "").unwrap();
            let (l, m) = line(&d, false).await;
            let limit = tokio::time::sleep(Duration::from_secs(60));
            let all = async {
            *l.next.lock().unwrap() = Some((cut, "\"edit\""));
            m.file(append(&d)).await.unwrap();
            assert_eq!(std::fs::read_to_string(d.join("log")).unwrap().trim(), "x", "{cut:?}");
            assert!(l.next.lock().unwrap().is_none(), "it was cut");
            // A command: one job, whose end and exit code are heard.
            *l.next.lock().unwrap() = Some((cut, "\"exec\""));
            let j = m.exec(run(&d, "k")).await.unwrap();
            // Cut while it's waited for too: the wait goes on on the next connection.
            let (m2, id) = (m.clone(), j.id.clone());
            let waiting = tokio::spawn(async move { m2.sup().wait(&id, 10_000).await });
            tokio::time::sleep(Duration::from_millis(100)).await;
            *l.next.lock().unwrap() = Some((Cut::Before, "\"tail\""));
            assert_eq!(m.tail(&j.id, 5).await, "");
            assert_eq!(waiting.await.unwrap().unwrap().1.exit, Some(7), "{cut:?}");
            assert_eq!(std::fs::read_to_string(d.join("ran")).unwrap(), "k\n", "{cut:?}");
            };
            tokio::select! { _ = all => {}, _ = limit => panic!("{cut:?}: it hangs") }
        }
    }

    #[tokio::test]
    async fn after_a_restart_there_a_change_may_or_may_not_be_made_and_that_is_said() {
        for cut in [Cut::Before, Cut::After] {
            let t = tempfile::tempdir().unwrap();
            let d = t.path().canonicalize().unwrap();
            std::fs::write(d.join("log"), "").unwrap();
            let (l, m) = line(&d, true).await;
            let limit = tokio::time::sleep(Duration::from_secs(60));
            let all = async {
            *l.next.lock().unwrap() = Some((cut, "\"edit\""));
            let e = format!("{:?}", m.file(append(&d)).await.unwrap_err());
            assert!(e.contains("may or may not"), "{e}");
            assert!(std::fs::read_to_string(d.join("log")).unwrap().trim().len() <= 1);
            // Reading, and a command (its key is with the job), go on.
            *l.next.lock().unwrap() = Some((cut, "\"scratchpad\""));
            assert!(m.scratchpad("t").await.is_ok());
            *l.next.lock().unwrap() = Some((cut, "\"exec\""));
            let j = m.exec(run(&d, "k")).await.unwrap();
            assert_eq!(m.sup().wait(&j.id, 10_000).await.unwrap().1.exit, Some(7));
            assert_eq!(std::fs::read_to_string(d.join("ran")).unwrap(), "k\n");
            };
            tokio::select! { _ = all => {}, _ = limit => panic!("{cut:?}: it hangs") }
        }
    }
}
