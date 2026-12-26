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
            return Machine::elsewhere(m);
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
    let mut live = r.run.app.machines.get("laptop").unwrap().sup().stream(Some(&j.id), None).await.unwrap();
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
    p.add(&site, None).unwrap();
    let p2 = p.clone();
    let serving = tokio::spawn(async move { reagent_local::serve(&p2, Path::new("/nonexistent")).await });
    let m = machine(&r, "laptop").await;
    assert!(reagent_local::running(&p).unwrap());
    assert!(reagent_local::serve(&p, Path::new("/nonexistent")).await.unwrap_err().to_string().contains("serves already"));
    let read = async |m: &Machine, f: &Path| m.file(FileCall { cwd: f.into(), roots: vec!["/".into()], op: serde_json::from_value(json!({"read": {"path": "a.txt"}})).unwrap() }).await;
    assert!(read(&m, &site).await.is_ok());
    assert!(read(&m, &other).await.is_err());
    // Registered while it serves: it counts at once.
    p.add(&other, None).unwrap();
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
    let old = r.run.app.machines.get("laptop").unwrap();
    r.run.app.disconnect_machine("laptop");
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

/// A laptop with its own clone-like repository, served by reagent-local; the project "site" has a checkout there.
struct Laptop {
    _dir: tempfile::TempDir,
    paths: reagent_local::config::Paths,
    site: std::path::PathBuf,
    _host: Arc<Host>,
    serving: Option<tokio::task::JoinHandle<anyhow::Result<()>>>,
}

impl Laptop {
    async fn new(r: &R) -> Laptop {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let paths = reagent_local::config::Paths { config: root.join("config"), data: root.join("data") };
        let site = root.join("site");
        std::fs::create_dir_all(&site).unwrap();
        std::fs::create_dir_all(&paths.data).unwrap();
        git(&site, &["init", "-q", "-b", "main"]);
        git(&site, &["config", "user.email", "l@l"]);
        git(&site, &["config", "user.name", "l"]);
        std::fs::write(site.join("a.txt"), "on the laptop\n").unwrap();
        std::fs::write(site.join("AGENTS.md"), "Laptop rules apply.").unwrap();
        git(&site, &["add", "."]);
        git(&site, &["commit", "-q", "-m", "init"]);
        let _host = host(&paths.data).await;
        let token = reagent_web::auth::machine_token();
        r.run.app.store.add_machine("laptop", &reagent_web::auth::token_hash(&token)).await.unwrap();
        paths.sign_in(&r.run.web_url, &token).unwrap();
        paths.add(&site, Some("site")).unwrap();
        let mut l = Laptop { _dir: dir, paths, site, _host, serving: None };
        l.up(r).await;
        // Its registered folder becomes the project's checkout there.
        for _ in 0..100 {
            if r.run.app.store.checkout("site", "laptop").await.unwrap().is_some() {
                return l;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no checkout on the laptop");
    }

    async fn up(&mut self, r: &R) {
        let p = self.paths.clone();
        self.serving = Some(tokio::spawn(async move { reagent_local::serve(&p, Path::new("/nonexistent")).await }));
        machine(r, "laptop").await;
    }

    /// It goes to sleep (what runs there goes on).
    async fn down(&mut self, r: &R) {
        let s = self.serving.take().unwrap();
        s.abort();
        let _ = s.await;
        while r.run.app.connected("laptop") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

async fn on_laptop(r: &R, title: &str) -> reagent_store::Task {
    r.run.app.start_task(reagent_tools::app::StartTask { project: "site".into(), title: title.into(), prompt: "x".into(), machine: Some("laptop".into()), ..Default::default() }).await.unwrap()
}

#[tokio::test]
async fn a_task_works_on_the_laptop_as_it_would_on_the_server() {
    let r = start().await;
    r.allow_all().await;
    let mut p = r.run.app.project("site").await.unwrap();
    p.merge = "auto".into();
    r.run.app.put_project(p).await.unwrap();
    r.run.app.store.set_secret(None, "KEY", "s3cret-value").await.unwrap();
    // A skill of the server's, with a script.
    let skill = r.data.path().join("skills/greet");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(skill.join("SKILL.md"), "---\nname: greet\ndescription: greets\n---\nRun hi.sh.").unwrap();
    std::fs::write(skill.join("hi.sh"), "#!/bin/sh\necho hi from the skill\n").unwrap();
    std::fs::set_permissions(skill.join("hi.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let l = Laptop::new(&r).await;

    r.push("There", |b| {
        let all = all_text(b);
        assert!(all.contains("Machine: laptop") && all.contains("Laptop rules apply."), "{all}");
        assert!(!all.contains("Environment variables your commands get"), "no secrets there: none named");
        call("c1", "fs.read", json!({"path": "a.txt"}))
    });
    r.push("There", |b| {
        assert!(last_result(b).contains("on the laptop"), "{}", last_result(b));
        call("c2", "skills.skill_load", json!({"name": "greet"}))
    });
    r.push("There", |b| {
        let dir = last_result(b).split("(in ").nth(1).unwrap().split(')').next().unwrap().to_string();
        call("c3", "shell.exec", json!({"cmd": format!("{dir}/hi.sh; echo key=${{KEY:-none}}; test -d \"$TMPDIR\" && pwd")}))
    });
    let site = l.site.display().to_string();
    r.push("There", move |b| {
        assert!(last_result(b).contains(&format!("hi from the skill\nkey=none\n{site}")), "{}", last_result(b));
        call("c4", "git.worktree_start", json!({"branch": "fix"}))
    });
    r.push("There", |b| {
        assert!(last_result(b).contains("on branch fix (from main)"), "{}", last_result(b));
        call("c5", "fs.write", json!({"path": "b.txt", "text": "b\n"}))
    });
    r.push("There", |_| call("c6", "shell.exec", json!({"cmd": "git add -A && git commit -qm b"})));
    r.push("There", |b| {
        assert!(last_result(b).starts_with("exit 0") && last_result(b).contains("job laptop:j"), "{}", last_result(b));
        call("c7", "git.worktree_merge", json!({}))
    });
    r.push("There", |b| {
        assert!(last_result(b).contains("merged fix into main"), "{}", last_result(b));
        call("c8", "git.worktree_drop", json!({}))
    });
    // The server's folder isn't its to touch.
    let server = r.project.path().join("a.txt").display().to_string();
    r.push("There", move |_| call("c9", "fs.read", json!({"path": server})));
    r.push("There", |b| {
        assert!(last_result(b).contains("error"), "{}", last_result(b));
        text("done there")
    });
    let t = on_laptop(&r, "There").await;
    assert_eq!((t.machine.as_str(), t.cwd.as_str()), ("laptop", l.site.to_str().unwrap()));
    let t = r.done(&t.id).await;
    assert_eq!(t.report.as_deref(), Some("done there"));
    assert_eq!(std::fs::read_to_string(l.site.join("b.txt")).unwrap(), "b\n");
    assert!(!r.project.path().join("b.txt").exists(), "nothing on the server");
    // Its secrets, once its checkout says so.
    r.run.app.put_checkout("site", "laptop", None, Some(true)).await.unwrap();
    r.push("Key", |_| call("c1", "shell.exec", json!({"cmd": "echo ${#KEY}"})));
    r.push("Key", |b| {
        assert!(last_result(b).contains("\n12"), "{}", last_result(b));
        text("ok")
    });
    let t = on_laptop(&r, "Key").await;
    r.done(&t.id).await;
}

#[tokio::test]
async fn a_task_waits_for_a_laptop_that_sleeps_and_hears_what_ended_meanwhile() {
    let r = start().await;
    r.allow_all().await;
    let mut l = Laptop::new(&r).await;
    r.push("Nap", |_| call("c1", "shell.exec_bg", json!({"cmd": "sleep 1; echo finished alone; exit 5", "name": "build"})));
    // Held until Gate asks: the laptop is away by then.
    r.push_after("Nap", "Gate", 1, |_| call("c2", "fs.write", json!({"path": "after.txt", "text": "back\n"})));
    for _ in 0..3 {
        r.push("Nap", |b| if all_text(b).contains("finished alone") { text("heard") } else { text("waiting for the build") });
    }
    r.push("Gate", |_| text("open"));
    let t = on_laptop(&r, "Nap").await;
    while r.requests("Nap").len() < 2 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    l.down(&r).await;
    // Others aren't held up; none starts there.
    r.start_task("Gate", "x").await;
    let e = r.run.app.start_task(reagent_tools::app::StartTask { project: "site".into(), prompt: "x".into(), machine: Some("laptop".into()), ..Default::default() }).await.unwrap_err();
    assert!(e.contains("isn't connected"), "{e}");
    let w = r.until(&t.id, "it to wait", |t| t.state == "waiting").await;
    assert_eq!((&w.wait.as_ref().unwrap().0["kind"], &w.wait.as_ref().unwrap().0["machine"]), (&json!("machine"), &json!("laptop")));
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(r.task(&t.id).await.state, "waiting", "it keeps waiting");
    assert!(!l.site.join("after.txt").exists());
    l.up(&r).await;
    r.until(&t.id, "the build's end", |t| t.report.as_deref() == Some("heard") && t.state == "done").await;
    assert_eq!(std::fs::read_to_string(l.site.join("after.txt")).unwrap(), "back\n");
    let all = all_text(r.requests("Nap").last().unwrap());
    assert!(all.contains("[job laptop:j") && all.contains("exited with 5"), "{all}");

    // Cancelled while it's away: what ran for it ends when the laptop is back.
    r.push("Long", |_| call("c1", "shell.exec", json!({"cmd": "sleep 300"})));
    let t = on_laptop(&r, "Long").await;
    let there = l._host.sup.clone();
    while !there.jobs(Some(&t.id)).await.unwrap().iter().any(|j| j.running()) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    l.down(&r).await;
    r.until(&t.id, "it to wait", |t| t.state == "waiting").await;
    r.run.app.cancel(&t.id).await.unwrap();
    assert!(there.jobs(Some(&t.id)).await.unwrap().iter().any(|j| j.running()));
    l.up(&r).await;
    for _ in 0..100 {
        if !there.jobs(Some(&t.id)).await.unwrap().iter().any(|j| j.running()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!there.jobs(Some(&t.id)).await.unwrap().iter().any(|j| j.running()));
    assert_eq!(r.task(&t.id).await.state, "cancelled");
}

#[tokio::test]
async fn subtasks_and_persistent_worktrees_on_machines() {
    let r = start().await;
    r.allow_all().await;
    let l = Laptop::new(&r).await;
    // From the server to the laptop: the person is asked, whatever the rules say; from there, a subtask stays.
    r.push("Here", |_| call("c1", "tasks.task_spawn", json!({"title": "Across", "prompt": "x", "machine": "laptop"})));
    r.push("Here", |b| {
        assert!(last_result(b).starts_with("started subtask"), "{}", last_result(b));
        text("sent")
    });
    r.push("Here", |_| text("heard"));
    r.push("Across", |_| call("d1", "tasks.task_spawn", json!({"title": "Along", "prompt": "x"})));
    for _ in 0..2 {
        r.push("Across", |_| text("ok"));
    }
    r.push("Along", |_| text("ok"));
    let t = r.start_task("Here", "x").await;
    let w = r.until(&t.id, "the approval", |t| t.state == "waiting").await;
    let id = w.wait.unwrap().0["call"]["id"].as_str().unwrap().to_string();
    r.run.app.approve(&t.id, &id, true, false, None).await.unwrap();
    let kid = async |of: &str| {
        for _ in 0..200 {
            if let Some(k) = r.run.app.store.tasks(None, Some(of), false, 1).await.unwrap().pop() {
                return k;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no subtask");
    };
    let across = kid(&t.id).await;
    assert_eq!((across.machine.as_str(), kid(&across.id).await.machine.as_str()), ("laptop", "laptop"));

    // A persistent worktree there, by the same name as one here.
    let new = |name: &str| reagent_tools::persistent::AddWorktree { name: name.into(), ..Default::default() };
    let there = r.run.app.worktrees_on("laptop").add("site", new("next")).await.unwrap();
    assert!(there.worktree.path.starts_with(l.paths.data.to_str().unwrap()), "{}", there.worktree.path);
    let here = r.run.app.worktrees().add("site", new("next")).await.unwrap();
    assert_ne!(there.worktree.path, here.worktree.path);
    r.push("Home", |_| call("c1", "shell.exec", json!({"cmd": "echo n > n.txt && git add -A && git commit -qm n && pwd"})));
    r.push("Home", |b| text(&last_result(b)));
    let t = r.run.app.start_task(reagent_tools::app::StartTask { project: "site".into(), title: "Home".into(), prompt: "x".into(), machine: Some("laptop".into()), worktree: Some("next".into()), ..Default::default() }).await.unwrap();
    let t = r.done(&t.id).await;
    assert!(t.report.unwrap().contains(&there.worktree.path));
    let w = r.run.app.worktrees_on("laptop");
    assert_eq!((w.info_of("site", "next").await.unwrap().ahead, r.run.app.worktrees().info_of("site", "next").await.unwrap().ahead), (Some(1), Some(0)));
    assert_eq!((w.tasks("site", "next").await.unwrap().len(), r.run.app.worktrees().tasks("site", "next").await.unwrap().len()), (1, 0));
    assert!(w.merge("site", "next", reagent_tools::git::Strategy::Merge, None).await.unwrap().starts_with("merged next into main"));
    assert!(l.site.join("n.txt").exists() && !r.project.path().join("n.txt").exists());
    assert!(r.run.app.remove_checkout("site", "laptop").await.unwrap_err().contains("persistent worktrees"));
    // Away: listed, but not merged or removed.
    let mut l = l;
    l.down(&r).await;
    let info = w.info_of("site", "next").await.unwrap();
    assert!(info.away && info.ahead.is_none() && !info.missing);
    assert!(w.remove("site", "next", false, false).await.unwrap_err().contains("isn't connected"));
    l.up(&r).await;
    w.remove("site", "next", false, false).await.unwrap();
    assert!(!Path::new(&there.worktree.path).exists() && Path::new(&here.worktree.path).exists());
    r.run.app.remove_checkout("site", "laptop").await.unwrap();
}

#[tokio::test]
async fn reagent_local_takes_the_server_s_build_if_it_runs() {
    use std::os::unix::fs::PermissionsExt;
    let r = start().await;
    let token = reagent_web::auth::machine_token();
    r.run.app.store.add_machine("laptop", &reagent_web::auth::token_hash(&token)).await.unwrap();
    let d = tempfile::tempdir().unwrap();
    let exe = d.path().join("reagent-local");
    std::fs::write(&exe, "old").unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let up = async || reagent_local::update(&r.run.web_url, &token, &exe).await;
    let there = r.data.path().join("local");
    std::fs::create_dir_all(&there).unwrap();
    let build = there.join(format!("reagent-local-{}-{}", std::env::consts::ARCH, std::env::consts::OS));
    // One that doesn't run isn't taken.
    std::fs::write(&build, "#!/bin/sh\nexit 1\n").unwrap();
    assert!(up().await.unwrap_err().to_string().contains("doesn't run here"));
    assert_eq!(std::fs::read_to_string(&exe).unwrap(), "old");
    // Several frames long.
    let new = format!("#!/bin/sh\nexit 0\n{}", "#\n".repeat(100_000));
    std::fs::write(&build, &new).unwrap();
    assert!(up().await.unwrap());
    assert_eq!(std::fs::read_to_string(&exe).unwrap(), new);
    assert_eq!(std::fs::metadata(&exe).unwrap().permissions().mode() & 0o777, 0o755);
    assert!(!up().await.unwrap(), "the same already");
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1, "nothing left over");
    assert!(reagent_local::update(&r.run.web_url, "rgm_no", &exe).await.is_err());
    // Without a login there's no download; a target is a name.
    assert_eq!(reqwest::get(format!("{}/api/local", r.run.web_url)).await.unwrap().status(), 401);
    assert_eq!(reagent_web::machine::build(r.data.path(), "../reagent.hcl"), None);
}

#[tokio::test]
async fn a_terminal_signs_in_once_and_acts_as_the_person() {
    use reagent_local::api::{Api, sign_in};
    let r = start().await;
    let base = r.run.web_url.clone();
    r.run.app.store.set_setting("password", &reagent_web::auth::hash("right-password").unwrap()).await.unwrap();
    assert!(sign_in(&base, "wrong", "t").await.unwrap_err().contains("wrong password"));
    let token = sign_in(&base, "right-password", "lap (terminal)").await.unwrap();
    assert!(token.starts_with("rgd_"));
    assert!(matches!(Api::connect(&base, "rgd_no").await, Err(Ended::Refused(_))));
    let (api, mut events) = Api::connect(&base, &token).await.unwrap();
    assert_eq!(api.get("/api/projects/site").await.unwrap()["name"], "Site");
    assert!(api.get("/api/projects/nope").await.unwrap_err().contains("no project"));
    assert!(api.get("/api/nope").await.is_err() && api.get("/api/events").await.is_err() && api.get("/index.html").await.is_err() && api.get("/api/machine/connect").await.is_err());
    // A task it starts is the person's, and what happens comes by itself.
    r.push("Hi", |_| text("hello there"));
    let t = api.post("/api/tasks", json!({"project": "site", "title": "Hi", "prompt": "x"})).await.unwrap();
    assert_eq!(t["origin"], "ui");
    let done = async {
        while let Some(e) = events.recv().await {
            if e["kind"] == "task" && e["task"]["id"] == t["id"] && e["task"]["state"] == "done" {
                return;
            }
        }
        panic!("the connection ended");
    };
    tokio::time::timeout(Duration::from_secs(20), done).await.unwrap();
    // Its token isn't a way into the web API from outside, nor a machine's.
    let bare = reqwest::Client::new();
    assert_eq!(bare.get(format!("{base}/api/projects")).bearer_auth(&token).send().await.unwrap().status(), 401);
    assert!(reagent_local::check(&base, &token).await.is_err());
    // Signed in again, the earlier token ends; revoked, so does this one.
    let again = sign_in(&base, "right-password", "lap (terminal)").await.unwrap();
    assert!(matches!(Api::connect(&base, &token).await, Err(Ended::Refused(_))));
    let list = api.get("/api/devices").await.unwrap();
    assert_eq!((list.as_array().unwrap().len(), list[0]["name"].as_str()), (1, Some("lap (terminal)")));
    api.ask("DELETE", "/api/devices/lap%20(terminal)", Value::Null).await.unwrap();
    assert!(matches!(Api::connect(&base, &again).await, Err(Ended::Refused(_))));
    // Guessing is slowed down, together with the web login's.
    for _ in 0..5 {
        let _ = sign_in(&base, "guess", "t").await;
    }
    assert!(sign_in(&base, "right-password", "t").await.unwrap_err().contains("too many tries"));
}
