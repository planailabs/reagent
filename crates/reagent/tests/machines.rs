//! Other machines: a reagent-local connects with its token, does what it's
//! asked there, and goes when its token does.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use reagent_local::{Ended, connect};
use reagent_machine::{Exec, FileCall, Host, Lines, Machine};
use serde_json::{Value, json};

/// A machine's own folders and supervisor.
async fn host(d: &Path) -> Arc<Host> {
    let server = reagent_supervisor::server::Supervisor::new(d).unwrap();
    let socket = d.join("supervisor.sock");
    let sk = socket.clone();
    tokio::spawn(async move { server.serve(&sk).await });
    let sup = reagent_supervisor::Client::new(&socket);
    while sup.ping().await.is_err() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Arc::new(Host::new(d, &d.join("scratch"), sup))
}

async fn machine(r: &R, name: &str) -> Machine {
    for _ in 0..200 {
        if let Some(m) = r.run.app.machines.get(name) {
            return Machine::Remote(m);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{name} didn't connect");
}

#[tokio::test]
async fn a_machine_connects_works_and_goes_with_its_token() {
    let r = start().await;
    let base = r.run.web_url.clone();
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().canonicalize().unwrap();
    let h = host(&dir).await;
    let token = reagent_web::auth::machine_token();
    assert!(matches!(connect(&base, &token, h.clone()).await, Ended::Refused(why) if why.contains("doesn't know this token")));
    // An API token isn't a machine's.
    r.run.app.store.add_api_token("agent", &reagent_web::auth::token_hash("rgt_x")).await.unwrap();
    assert!(matches!(connect(&base, "rgt_x", h.clone()).await, Ended::Refused(_)));

    r.run.app.store.add_machine("laptop", &reagent_web::auth::token_hash(&token)).await.unwrap();
    let (b, t, h2) = (base.clone(), token.clone(), h.clone());
    let first = tokio::spawn(async move { connect(&b, &t, h2).await });
    let m = machine(&r, "laptop").await;

    // Files there, a text larger than any one frame.
    let text = "0123456789\n".repeat(50_000);
    let op = serde_json::from_value(json!({"write": {"path": "big.txt", "text": text}})).unwrap();
    m.file(FileCall { cwd: dir.clone(), roots: vec![dir.clone()], op }).await.unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("big.txt")).unwrap().len(), text.len());
    // A command there: its end and its output come here.
    let e = |cmd: &str, key: &str| Exec { task: "t".into(), cmd: cmd.into(), cwd: dir.display().to_string(), env: vec![], devshell: None, name: None, fg: true, stdin: None, key: key.into() };
    let j = m.exec(e("wc -l < big.txt; exit 3", "a")).await.unwrap();
    let (_, meta) = m.sup().wait(&j.id, 10_000).await.unwrap();
    assert_eq!((meta.exit, m.tail(&j.id, 1).await.trim()), (Some(3), "50000"));
    // Live output, on a stream of its own.
    let j = m.exec(e("sleep 0.5; echo live", "b")).await.unwrap();
    let mut live = m.sup().stream(Some(&j.id), None).await.unwrap();
    let got = tokio::time::timeout(Duration::from_secs(10), live.recv()).await.unwrap().unwrap();
    assert!(matches!(got, reagent_supervisor::Event::Output { ref text, .. } if text == "live\n"), "{got:?}");

    // Coming back before the server noticed: the new connection counts, the old one ends.
    let (b, t, h2) = (base.clone(), token.clone(), h.clone());
    let second = tokio::spawn(async move { connect(&b, &t, h2).await });
    assert!(matches!(tokio::time::timeout(Duration::from_secs(10), first).await.unwrap().unwrap(), Ended::Lost(_)));
    let m = machine(&r, "laptop").await;
    assert_eq!(m.output(&j.id, Lines::default()).await.unwrap()["lines"], 1, "the same supervisor");

    // Listed as connected; revoked: cut off, and not let in again.
    let c = reqwest::Client::builder().cookie_store(true).build().unwrap();
    r.run.app.store.set_setting("password", &reagent_web::auth::hash("pw").unwrap()).await.unwrap();
    assert!(c.post(format!("{base}/api/login")).json(&json!({"password": "pw"})).send().await.unwrap().status().is_success());
    let list = async || c.get(format!("{base}/api/machines")).send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(list().await[0]["connected"]["os"], std::env::consts::OS);
    assert!(c.delete(format!("{base}/api/machines/laptop")).send().await.unwrap().status().is_success());
    assert!(matches!(tokio::time::timeout(Duration::from_secs(10), second).await.unwrap().unwrap(), Ended::Lost(_)));
    assert!(matches!(connect(&base, &token, h).await, Ended::Refused(_)));
    assert!(r.run.app.machines.get("laptop").is_none());
    assert!(m.status("/").await.unwrap_err().contains("went away"));
    // A stream nobody asked for isn't taken.
    r.run.app.store.add_machine("other", &reagent_web::auth::token_hash("rgm_o")).await.unwrap();
    let s = reqwest::Client::new().get(format!("{base}/api/machine/stream/abc")).bearer_auth("rgm_o").header("connection", "upgrade").header("upgrade", "websocket").header("sec-websocket-version", "13").header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==").send().await.unwrap();
    assert_eq!(s.status(), 404);
}

#[tokio::test]
async fn reagent_local_serves_by_its_config_and_comes_back_when_cut_off() {
    let r = start().await;
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let p = reagent_local::config::Paths { config: root.join("config"), data: root.join("data") };
    let (site, other) = (root.join("site"), root.join("other"));
    for f in [&site, &other] {
        std::fs::create_dir_all(f).unwrap();
        std::fs::write(f.join("a.txt"), "hi").unwrap();
    }
    std::fs::create_dir_all(&p.data).unwrap();
    // Its supervisor runs already.
    let _host = host(&p.data).await;
    let token = reagent_web::auth::machine_token();
    r.run.app.store.add_machine("laptop", &reagent_web::auth::token_hash(&token)).await.unwrap();
    assert!(reagent_local::check(&r.run.web_url, &token).await.is_ok() && reagent_local::check(&r.run.web_url, "rgm_no").await.is_err());
    p.sign_in(&r.run.web_url, &token).unwrap();
    p.add(&site).unwrap();
    let p2 = p.clone();
    let serving = tokio::spawn(async move { reagent_local::serve(&p2, Path::new("/nonexistent")).await });
    let m = machine(&r, "laptop").await;
    assert!(reagent_local::running(&p).unwrap());
    assert!(reagent_local::serve(&p, Path::new("/nonexistent")).await.unwrap_err().to_string().contains("serves already"));
    let read = async |m: &Machine, f: &Path| m.file(FileCall { cwd: f.into(), roots: vec!["/".into()], op: serde_json::from_value(json!({"read": {"path": "a.txt"}})).unwrap() }).await;
    assert!(read(&m, &site).await.is_ok());
    assert!(read(&m, &other).await.is_err());
    // Registered while it serves: it counts at once.
    p.add(&other).unwrap();
    let mut ok = false;
    for _ in 0..100 {
        ok = read(&m, &other).await.is_ok();
        if ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ok);
    // Cut off: it comes back by itself.
    r.run.app.disconnect_machine("laptop");
    let Machine::Remote(old) = &m else { panic!() };
    tokio::time::timeout(Duration::from_secs(10), old.ended()).await.unwrap();
    let m = machine(&r, "laptop").await;
    assert!(read(&m, &site).await.is_ok());
    // Its token revoked: it says so and stops.
    r.run.app.store.revoke_machine("laptop").await.unwrap();
    r.run.app.disconnect_machine("laptop");
    let e = tokio::time::timeout(Duration::from_secs(20), serving).await.unwrap().unwrap().unwrap_err();
    assert!(e.to_string().contains("doesn't let this machine in"), "{e}");
    assert!(!reagent_local::running(&p).unwrap());
}
