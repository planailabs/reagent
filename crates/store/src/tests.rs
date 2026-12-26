use super::*;

async fn store() -> (Store, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    (Store::open(&dir.path().join("reagent.db")).await.unwrap(), dir)
}

#[tokio::test]
async fn projects_and_their_rules_in_order() {
    let (s, _d) = store().await;
    let mut p = Project::new("site", "Site", "/src/site");
    s.put_project(&p).await.unwrap();
    p.merge = "auto".into();
    p.budget = Json(Budget { cost: Some(2.5), ..Default::default() });
    s.put_project(&p).await.unwrap();
    let got = s.project("site").await.unwrap().unwrap();
    assert_eq!((got.merge.as_str(), got.budget.cost), ("auto", Some(2.5)));
    assert!(s.put_project(&Project::new("other", "Other", "/src/site")).await.is_err(), "one project per folder");

    let r = |tool: &str, action: &str| Rule { id: 0, project: String::new(), pos: 0, tool: tool.into(), command: None, target: None, action: action.into() };
    s.set_rules("site", &[r("fs.*", "allow"), r("shell.*", "ask")]).await.unwrap();
    s.prepend_rule("site", &Rule { command: Some("cargo *".into()), ..r("shell.exec", "allow") }).await.unwrap();
    let rules = s.rules("site").await.unwrap();
    assert_eq!(rules.iter().map(|r| (r.tool.as_str(), r.action.as_str())).collect::<Vec<_>>(), [("shell.exec", "allow"), ("fs.*", "allow"), ("shell.*", "ask")]);
    assert_eq!(rules[0].command.as_deref(), Some("cargo *"));

    assert!(s.remove_project("site").await.unwrap());
    assert!(s.rules("site").await.unwrap().is_empty(), "rules go with it");
}

#[tokio::test]
async fn tasks_keep_their_state_and_usage() {
    let (s, _d) = store().await;
    s.put_project(&Project::new("site", "Site", "/src/site")).await.unwrap();
    let t = s
        .add_task(&NewTask { project: "site".into(), title: "Fix".into(), prompt: "fix it".into(), origin: "ui".into(), cwd: "/src/site".into(), profile: "default".into(), ..Default::default() })
        .await
        .unwrap();
    assert_eq!(t.state, "running");
    s.set_agent(&t.id, "a-1").await.unwrap();
    assert_eq!(s.task_by_agent("a-1").await.unwrap().unwrap().id, t.id);
    let sub = s
        .add_task(&NewTask { project: "site".into(), parent: Some(t.id.clone()), title: "Sub".into(), prompt: "p".into(), origin: format!("task:{}", t.id), cwd: "/src/site".into(), profile: "default".into(), ..Default::default() })
        .await
        .unwrap();
    assert_eq!(s.tasks(None, Some(&t.id), false, 10).await.unwrap()[0].id, sub.id);

    s.set_state(&t.id, "waiting", Some(&serde_json::json!({"kind": "question", "question": "which?"}))).await.unwrap();
    let w = s.task(&t.id).await.unwrap().unwrap();
    assert_eq!(w.wait.unwrap().0["question"], "which?");
    s.set_cwd(&t.id, "/wt/fix", Some(&Worktree { path: "/wt/fix".into(), branch: "reagent/fix".into(), base: "main".into() })).await.unwrap();
    s.set_usage(&t.id, 1000, 0.2).await.unwrap();
    // A new agent: what the old one used is carried over.
    s.move_agent(&t.id, "a-2", 1000, 0.2).await.unwrap();
    s.set_usage(&t.id, 200, 0.05).await.unwrap();
    s.set_state(&t.id, "done", None).await.unwrap();
    let d = s.task(&t.id).await.unwrap().unwrap();
    assert!(d.finished.is_some() && d.wait.is_none() && !d.is_active());
    assert_eq!(d.worktree.unwrap().0.branch, "reagent/fix");
    assert_eq!(s.cost_since("site", 0).await.unwrap(), 0.25);
    assert_eq!(s.tasks(Some("site"), None, true, 10).await.unwrap().len(), 1, "only the subtask is still going");
}

#[tokio::test]
async fn cron_settings_sessions_and_notifications() {
    let (s, _d) = store().await;
    s.put_project(&Project::new("site", "Site", "/src/site")).await.unwrap();
    let c: Cron = serde_json::from_value(serde_json::json!({"expr": "0 3 * * *", "title": "Nightly", "prompt": "check"})).unwrap();
    let id = s.put_cron(&Cron { project: "site".into(), ..c }).await.unwrap();
    let mut c = s.cron(id).await.unwrap().unwrap();
    assert_eq!((c.tz.as_str(), c.overlap.as_str(), c.catch_up, c.enabled), ("UTC", "skip", true, true));
    c.next_run = Some(42);
    c.options = Json(CronOptions { skills: vec!["deploy".into()], ..Default::default() });
    s.put_cron(&c).await.unwrap();
    assert_eq!(s.crons(Some("site")).await.unwrap()[0].options.skills, ["deploy"]);
    assert!(s.remove_cron(id).await.unwrap());

    s.set_setting("password", "x").await.unwrap();
    s.set_setting("password", "y").await.unwrap();
    assert_eq!(s.setting("password").await.unwrap().as_deref(), Some("y"));
    s.add_session("h", now() + 60).await.unwrap();
    assert!(s.session_valid("h").await.unwrap());
    s.end_session("h").await.unwrap();
    assert!(!s.session_valid("h").await.unwrap());

    s.add_push_subscription("https://push/1", &serde_json::json!({"endpoint": "https://push/1"})).await.unwrap();
    assert_eq!(s.push_subscriptions().await.unwrap().len(), 1);
    s.add_api_token("ci", "h1").await.unwrap();
    assert!(s.add_api_token("ci", "h2").await.is_err(), "one token per name");
    assert_eq!(s.api_token("h1").await.unwrap().as_deref(), Some("ci"));
    assert_eq!(s.api_token("nope").await.unwrap(), None);
    assert!(s.api_tokens().await.unwrap()[0].2.is_some(), "last used");
    assert!(s.revoke_api_token("ci").await.unwrap());
    assert_eq!(s.api_token("h1").await.unwrap(), None);
    s.add_machine("laptop", "m1").await.unwrap();
    assert!(s.add_machine("laptop", "m2").await.is_err(), "one token per machine");
    assert_eq!(s.machines().await.unwrap()[0].last_seen, None);
    assert_eq!(s.machine_of_token("m1").await.unwrap().as_deref(), Some("laptop"));
    assert_eq!((s.api_token("m1").await.unwrap(), s.machine_of_token("h1").await.unwrap()), (None, None), "neither is the other");
    assert!(s.machines().await.unwrap()[0].last_seen.is_some());
    assert!(s.revoke_machine("laptop").await.unwrap() && !s.revoke_machine("laptop").await.unwrap());
    assert_eq!(s.machine_of_token("m1").await.unwrap(), None);
    let n = s.add_notification("done", None, "Fix", "fixed").await.unwrap();
    s.mark_seen(n).await.unwrap();
    assert!(s.notifications(10).await.unwrap()[0].seen);
    // apprise channels: the URL kept encrypted, names unique.
    let tg = s.add_notify_channel("telegram", "tgram://bot:token/123", None).await.unwrap();
    s.add_notify_channel("ntfy", "ntfys://topic", Some(&["failed".to_string()])).await.unwrap();
    assert!(s.add_notify_channel("telegram", "tgram://x/1", None).await.unwrap_err().contains("already"));
    assert!(s.add_notify_channel("bad", "no-scheme", None).await.is_err());
    let raw: Vec<u8> = sqlx::query_scalar("select url from notify_channels where id = $1").bind(tg).fetch_one(&s.pool).await.unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("token"), "encrypted");
    assert!(s.set_notify_channel_enabled(tg, false).await.unwrap());
    let c = s.notify_channels().await.unwrap();
    assert_eq!(c.iter().map(|c| (c.name.as_str(), c.url.as_str(), c.enabled, c.events.clone())).collect::<Vec<_>>(), [("ntfy", "ntfys://topic", true, Some(vec!["failed".to_string()])), ("telegram", "tgram://bot:token/123", false, None)]);
    assert!(s.remove_notify_channel(tg).await.unwrap() && !s.remove_notify_channel(tg).await.unwrap());
    let a = s.add_notification("done", None, "A", "").await.unwrap();
    s.add_notification("done", None, "B", "").await.unwrap();
    s.mark_one_seen(a).await.unwrap();
    assert_eq!(s.notifications(10).await.unwrap().iter().map(|n| (n.title.as_str(), n.seen)).collect::<Vec<_>>(), [("B", false), ("A", true), ("Fix", true)]);
}

#[tokio::test]
async fn mcp_servers_are_kept_and_changes_noted() {
    let (s, _d) = store().await;
    let m: McpServer = serde_json::from_value(serde_json::json!({"name": "web", "url": "https://mcp.example/mcp", "credential": {"env": "WEB_TOKEN", "prefix": "Bearer "}})).unwrap();
    assert!(m.lazy && m.enabled, "lazy and on by default");
    s.put_mcp_server(&m).await.unwrap();
    let first = s.setting("mcp_changed").await.unwrap().unwrap();
    let mut m2 = s.mcp_servers().await.unwrap().remove(0);
    assert_eq!(m2.credential.as_ref().unwrap().0.header, "Authorization");
    m2.lazy = false;
    m2.idempotent = Json(vec!["search".into()]);
    s.put_mcp_server(&m2).await.unwrap();
    assert!(!s.mcp_servers().await.unwrap()[0].lazy);
    assert_ne!(s.setting("mcp_changed").await.unwrap().unwrap(), first);
    assert!(s.remove_mcp_server("web").await.unwrap());
    assert!(!s.remove_mcp_server("web").await.unwrap());
    // One project's own: gone with the project.
    s.put_project(&Project::new("site", "Site", "/src/site")).await.unwrap();
    s.put_mcp_server(&McpServer { project: Some("site".into()), ..m }).await.unwrap();
    assert_eq!(s.mcp_servers().await.unwrap()[0].project.as_deref(), Some("site"));
    assert!(s.put_mcp_server(&McpServer { name: "x".into(), project: Some("nope".into()), ..s.mcp_servers().await.unwrap()[0].clone() }).await.is_err(), "only a project there is");
    s.remove_project("site").await.unwrap();
    assert!(s.mcp_servers().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_tasks_todos() {
    let (s, _d) = store().await;
    s.put_project(&Project::new("site", "Site", "/src/site")).await.unwrap();
    let t = s.add_task(&NewTask { project: "site".into(), title: "T".into(), prompt: "p".into(), origin: "ui".into(), cwd: "/".into(), profile: "default".into(), ..Default::default() }).await.unwrap();
    assert_eq!(s.add_todos(&t.id, &["read".into(), "fix".into()]).await.unwrap(), [1, 2]);
    assert_eq!(s.add_todos(&t.id, &["test".into()]).await.unwrap(), [3]);
    assert!(s.update_todo(&t.id, 2, Some("in_progress"), None).await.unwrap());
    assert!(s.update_todo(&t.id, 3, None, Some("run the tests")).await.unwrap());
    assert!(!s.update_todo(&t.id, 9, Some("done"), None).await.unwrap());
    let v = s.todos(&t.id).await.unwrap();
    assert_eq!(v.iter().map(|t| (t.id, t.text.as_str(), t.status.as_str())).collect::<Vec<_>>(), [(1, "read", "pending"), (2, "fix", "in_progress"), (3, "run the tests", "pending")]);
    s.clear_todos(&t.id).await.unwrap();
    assert!(s.todos(&t.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn secrets_are_encrypted_and_a_projects_own_win() {
    let (s, d) = store().await;
    s.put_project(&Project::new("site", "Site", "/src/site")).await.unwrap();
    s.set_secret(None, "GH_TOKEN", "ghp_global").await.unwrap();
    s.set_secret(None, "NPM_TOKEN", "npm_1").await.unwrap();
    s.set_secret(Some("site"), "GH_TOKEN", "ghp_site").await.unwrap();
    s.set_secret(Some("site"), "GH_TOKEN", "ghp_site_2").await.unwrap();
    assert!(s.set_secret(None, "1BAD", "x").await.is_err() && s.set_secret(None, "A-B", "x").await.is_err());
    let all = s.secrets_for("site").await.unwrap();
    assert_eq!(all.iter().map(|x| (x.name.as_str(), x.value.as_str(), x.project.as_deref())).collect::<Vec<_>>(), [("GH_TOKEN", "ghp_site_2", Some("site")), ("NPM_TOKEN", "npm_1", None)]);
    assert_eq!(s.secrets(None).await.unwrap()[0].value, "ghp_global");
    // Not readable in the database file, and the key file is the owner's only.
    let raw = std::fs::read(d.path().join("reagent.db")).unwrap_or_default();
    let wal = std::fs::read(d.path().join("reagent.db-wal")).unwrap_or_default();
    assert!(!String::from_utf8_lossy(&raw).contains("ghp_site_2") && !String::from_utf8_lossy(&wal).contains("ghp_site_2"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(d.path().join("secret.key")).unwrap().permissions().mode() & 0o777, 0o600);
    }
    // The same key next time; another key can't read them.
    let again = Store::open(&d.path().join("reagent.db")).await.unwrap();
    assert_eq!(again.secrets(Some("site")).await.unwrap()[0].value, "ghp_site_2");
    std::fs::write(d.path().join("secret.key"), [7u8; 32]).unwrap();
    let wrong = Store::open(&d.path().join("reagent.db")).await.unwrap();
    assert!(wrong.secrets(None).await.unwrap_err().contains("can't be decrypted"));
    assert!(s.remove_secret(Some("site"), "GH_TOKEN").await.unwrap());
    assert_eq!(s.secrets_for("site").await.unwrap()[0].value, "ghp_global");
    s.remove_project("site").await.unwrap();
}

#[tokio::test]
async fn action_tokens_are_taken_once_and_expire() {
    let (s, _d) = store().await;
    s.put_project(&Project::new("site", "Site", "/src/site")).await.unwrap();
    let t = s.add_task(&NewTask { project: "site".into(), title: "T".into(), prompt: "p".into(), origin: "ui".into(), cwd: "/".into(), profile: "default".into(), ..Default::default() }).await.unwrap();
    s.add_action_token("h1", &t.id, &serde_json::json!({"kind": "approve", "call_id": "c1"}), now() + 60).await.unwrap();
    s.add_action_token("h2", &t.id, &serde_json::json!({"kind": "deny"}), now() - 1).await.unwrap();
    let (task, a) = s.take_action_token("h1").await.unwrap().unwrap();
    assert_eq!((task.as_str(), a["call_id"].as_str()), (t.id.as_str(), Some("c1")));
    assert!(s.take_action_token("h1").await.unwrap().is_none(), "once");
    assert!(s.take_action_token("h2").await.unwrap().is_none(), "expired");
    assert!(s.take_action_token("nope").await.unwrap().is_none());
}

#[tokio::test]
async fn triggers_keys_and_runs() {
    let (s, _d) = store().await;
    s.put_project(&Project::new("site", "Site", "/src/site")).await.unwrap();
    let mut t: Trigger = serde_json::from_value(serde_json::json!({"project": "site", "name": "ci", "mode": "poll", "every": 60, "title": "Fix {{key}}", "prompt": "p", "script": "echo"})).unwrap();
    assert_eq!((t.source.as_str(), t.made_by.as_str(), t.timeout, t.overlap.as_str(), t.enabled), ("db", "person", 60, "skip", true));
    s.put_trigger(&t).await.unwrap();
    let mut st = TriggerState { failures: 2, ..Default::default() };
    st.tasks.insert("t1".into(), "k1".into());
    s.set_trigger_state("site", "ci", &st).await.unwrap();
    // A new definition keeps the state.
    t.prompt = "q".into();
    s.put_trigger(&t).await.unwrap();
    let got = s.trigger("site", "ci").await.unwrap().unwrap();
    assert_eq!((got.prompt.as_str(), got.state.0.failures, got.id()), ("q", 2, "site/ci".to_string()));
    assert!(s.trigger_key_new("site", "ci", "k1").await.unwrap());
    assert!(!s.trigger_key_new("site", "ci", "k1").await.unwrap(), "seen");
    assert!(s.trigger_key_new("site", "ci", "k2").await.unwrap());
    for i in 0..25 {
        s.add_trigger_run("site", "ci", &TriggerRun { id: 0, started: i, ended: Some(i), exit: Some(0), ok: true, events: 0, output: format!("run {i}"), error: None }).await.unwrap();
    }
    let runs = s.trigger_runs("site", "ci").await.unwrap();
    assert_eq!((runs.len(), runs[0].output.as_str()), (20, "run 24"));
    assert!(s.set_trigger_enabled("site", "ci", false).await.unwrap());
    // A project's triggers go with it, and so do their keys and runs.
    s.remove_project("site").await.unwrap();
    assert!(s.triggers(None).await.unwrap().is_empty());
    assert_eq!(sqlx::query_scalar::<_, i64>("select count(*) from trigger_runs").fetch_one(&s.pool).await.unwrap(), 0);
}

#[tokio::test]
async fn reports_are_appended_and_the_last_is_the_tasks() {
    let (s, _d) = store().await;
    s.put_project(&Project::new("site", "Site", "/src/site")).await.unwrap();
    let t = s.add_task(&NewTask { project: "site".into(), title: "T".into(), prompt: "p".into(), origin: "ui".into(), cwd: "/".into(), profile: "default".into(), ..Default::default() }).await.unwrap();
    assert!(s.reports(&t.id).await.unwrap().is_empty());
    s.set_report(&t.id, "first").await.unwrap();
    s.set_report(&t.id, "second").await.unwrap();
    assert_eq!(s.reports(&t.id).await.unwrap().iter().map(|r| r.content.as_str()).collect::<Vec<_>>(), ["first", "second"]);
    assert_eq!(s.task(&t.id).await.unwrap().unwrap().report.as_deref(), Some("second"));
}

#[tokio::test]
async fn queued_messages_are_edited_and_cancelled_until_claimed() {
    let (s, _d) = store().await;
    s.put_project(&Project::new("site", "Site", "/src/site")).await.unwrap();
    let t = s.add_task(&NewTask { project: "site".into(), title: "T".into(), prompt: "p".into(), origin: "ui".into(), cwd: "/".into(), profile: "default".into(), ..Default::default() }).await.unwrap();
    let (a, b, c) = (s.push_outbox(&t.id, "a", true).await.unwrap(), s.push_outbox(&t.id, "b", true).await.unwrap(), s.push_outbox(&t.id, "c", true).await.unwrap());
    let job = s.push_outbox(&t.id, "[job j1 exited with 0]", false).await.unwrap();
    assert!(!s.edit_outbox(&t.id, job, "x").await.unwrap() && s.cancel_outbox(&t.id, Some(job)).await.unwrap() == 0, "reagent's own messages stay as they are");
    assert!(s.claim_outbox(a).await.unwrap() && !s.claim_outbox(a).await.unwrap(), "claimed once");
    assert!(!s.edit_outbox(&t.id, a, "x").await.unwrap(), "being delivered: not editable");
    assert!(s.edit_outbox(&t.id, b, "b2").await.unwrap());
    assert!(!s.edit_outbox("other", c, "x").await.unwrap(), "only the task's own");
    assert_eq!(s.cancel_outbox(&t.id, Some(c)).await.unwrap(), 1);
    s.push_outbox(&t.id, "d", true).await.unwrap();
    assert_eq!(s.cancel_outbox(&t.id, None).await.unwrap(), 2, "all the person's but the one being delivered");
    let left = s.outbox(&t.id).await.unwrap();
    assert_eq!(left.iter().map(|m| (m.text.as_str(), m.sending, m.person)).collect::<Vec<_>>(), [("a", true, true), ("[job j1 exited with 0]", false, false)], "the one being delivered, and reagent's own");
    s.unclaim_outbox().await.unwrap();
    assert!(!s.outbox(&t.id).await.unwrap()[0].sending, "after a restart it's sent again");
}

#[tokio::test]
async fn persistent_worktrees_are_kept_and_count_their_tasks() {
    let (s, _d) = store().await;
    s.put_project(&Project::new("site", "Site", "/src/site")).await.unwrap();
    assert_eq!(s.project("site").await.unwrap().unwrap().worktree_sharing, "shared");
    let w = PersistentWorktree { project: "site".into(), machine: "server".into(), name: "next".into(), path: "/wt/next".into(), branch: "next".into(), base: "main".into(), sharing: None, adopted: false, created: 0 };
    s.add_persistent_worktree(&w).await.unwrap();
    assert!(s.add_persistent_worktree(&w).await.is_err(), "one name per project");
    let there = PersistentWorktree { machine: "laptop".into(), ..w.clone() };
    s.add_persistent_worktree(&there).await.unwrap();
    assert_eq!(s.persistent_worktree("site", "laptop", "next").await.unwrap().unwrap().machine, "laptop", "the same name on another machine");
    assert!(s.remove_persistent_worktree("site", "laptop", "next").await.unwrap());
    assert!(s.set_worktree_sharing("site", "server", "next", Some("exclusive")).await.unwrap());
    assert_eq!(s.persistent_worktree("site", "server", "next").await.unwrap().unwrap().sharing.as_deref(), Some("exclusive"));
    let new = |parent: Option<String>| NewTask { project: "site".into(), parent, title: "T".into(), prompt: "p".into(), origin: "ui".into(), cwd: "/wt/next".into(), profile: "default".into(), home: Some("next".into()), ..Default::default() };
    let t = s.add_task(&new(None)).await.unwrap();
    s.add_task(&new(Some(t.id.clone()))).await.unwrap();
    assert_eq!(t.home.as_deref(), Some("next"));
    assert_eq!(s.tasks_in_home("site", "server", "next").await.unwrap(), 1, "subtasks don't count");
    s.set_state(&t.id, "paused", None).await.unwrap();
    assert_eq!(s.tasks_in_home("site", "server", "next").await.unwrap(), 1, "a paused one still holds it");
    s.set_state(&t.id, "done", None).await.unwrap();
    assert_eq!(s.tasks_in_home("site", "server", "next").await.unwrap(), 0);
    assert_eq!(s.home_tasks("site", "server", "next").await.unwrap().len(), 2);
    assert!(s.remove_persistent_worktree("site", "server", "next").await.unwrap());
    assert!(s.persistent_worktrees("site", "server").await.unwrap().is_empty());
}

#[tokio::test]
async fn services_keep_their_definition_state_and_last_starts() {
    let (s, _d) = store().await;
    s.put_project(&Project::new("site", "Site", "/src/site")).await.unwrap();
    let v: Service = serde_json::from_value(serde_json::json!({"project": "site", "name": "web", "script": "python -m http.server"})).unwrap();
    assert_eq!((v.interval, v.ready_timeout, v.stop_timeout, v.enabled, v.devshell), (30, 60, 10, true, true));
    s.put_service(&v).await.unwrap();
    s.set_service_state("site", "web", &ServiceState { status: "up".into(), failures: 2, ..Default::default() }).await.unwrap();
    s.set_service_enabled("site", "web", false).await.unwrap();
    // A changed definition keeps the state and the switch.
    s.put_service(&Service { script: "python -m http.server 9000".into(), ..v.clone() }).await.unwrap();
    let got = s.service("site", "web").await.unwrap().unwrap();
    assert_eq!((got.script.as_str(), got.state.0.status.as_str(), got.state.0.failures, got.enabled), ("python -m http.server 9000", "up", 2, false));
    for i in 0..22 {
        let id = s.add_service_run("site", "web", &format!("j{i}"), i).await.unwrap();
        s.service_run_ended(id, i + 1, Some(1), Some("exited with 1"), "out").await.unwrap();
    }
    let runs = s.service_runs("site", "web").await.unwrap();
    assert_eq!((runs.len(), runs[0].job.as_deref(), runs[0].exit), (20, Some("j21"), Some(1)));
    assert!(s.remove_service("site", "web").await.unwrap());
    assert!(s.services(Some("site")).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_transactions_on_several_connections_dont_fail() {
    let (s, _d) = store().await;
    s.put_project(&Project::new("site", "Site", "/src/site")).await.unwrap();
    let t = s
        .add_task(&NewTask { project: "site".into(), title: "Fix".into(), prompt: "fix it".into(), origin: "ui".into(), cwd: "/src/site".into(), profile: "default".into(), ..Default::default() })
        .await
        .unwrap();
    // add_todos reads, then writes: deferred, two of these at once fail with SQLITE_BUSY.
    let runs: Vec<_> = (0..32)
        .map(|i| {
            let (s, id) = (s.clone(), t.id.clone());
            tokio::spawn(async move { s.add_todos(&id, &[format!("item {i}")]).await })
        })
        .collect();
    for r in runs {
        r.await.unwrap().unwrap();
    }
    let ids: Vec<i64> = s.todos(&t.id).await.unwrap().iter().map(|t| t.id).collect();
    assert_eq!(ids, (1..=32).collect::<Vec<_>>());
}

#[tokio::test]
async fn locks_are_taken_all_or_none_shared_or_exclusive() {
    let (s, _d) = store().await;
    let l = |n: &str, shared: bool| ("site".to_string(), n.to_string(), shared);
    assert_eq!(s.take_locks("task:a", &[l("db", true), l("deploy", false)]).await.unwrap().unwrap().len(), 2);
    // Shared with shared; an exclusive one is in the way, and nothing is taken then.
    assert!(s.take_locks("task:b", &[l("db", true)]).await.unwrap().is_ok());
    let busy = s.take_locks("task:c", &[l("other", false), l("deploy", false)]).await.unwrap().unwrap_err();
    assert_eq!(busy.iter().map(|b| b.holder.as_str()).collect::<Vec<_>>(), ["task:a"]);
    assert!(s.locks(Some("site")).await.unwrap().iter().all(|x| x.name != "other"));
    // What it holds isn't taken again; making a shared one exclusive waits for the others.
    assert!(s.take_locks("task:a", &[l("deploy", false)]).await.unwrap().unwrap().is_empty());
    assert!(s.take_locks("task:a", &[l("db", false)]).await.unwrap().is_err());
    assert!(s.release_lock("task:b", "site", "db").await.unwrap());
    assert!(s.take_locks("task:a", &[l("db", false)]).await.unwrap().is_ok());
    // Global locks are listed with every project's.
    s.take_locks("sync:x/", &[(String::new(), "staging".into(), false)]).await.unwrap().unwrap();
    assert_eq!(s.locks(Some("site")).await.unwrap().len(), 3);
    assert_eq!(s.break_lock("site", "deploy").await.unwrap(), ["task:a"]);
    assert_eq!(s.release_transient_locks().await.unwrap(), 1);
    assert_eq!(s.release_holder("task:a").await.unwrap(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn locks_are_taken_while_others_write() {
    let d = tempfile::tempdir().unwrap();
    let s = std::sync::Arc::new(Store::open(&d.path().join("reagent.db")).await.unwrap());
    let all: Vec<_> = (0..200)
        .map(|n| {
            let s = s.clone();
            tokio::spawn(async move {
                // Looks, then writes: another writer in between must not make it fail.
                let took = s.take_locks(&format!("task:{n}"), &[("site".into(), format!("l{n}"), false)]).await;
                s.set_setting("x", &n.to_string()).await.unwrap();
                took.map(|r| r.is_ok())
            })
        })
        .collect();
    for t in all {
        assert!(t.await.unwrap().unwrap());
    }
    assert_eq!(s.locks(None).await.unwrap().len(), 200);
}

/// A database as the migrations up to `last` leave it, with a row in every table.
async fn filled_up_to(path: &std::path::Path, last: i64) -> sqlx::SqlitePool {
    use sqlx::Row;
    let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(path).create_if_missing(true).foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect_with(opts).await.unwrap();
    let mut m = sqlx::migrate!("./migrations");
    m.migrations = m.migrations.iter().filter(|m| m.version <= last).cloned().collect::<Vec<_>>().into();
    m.run(&pool).await.unwrap();
    sqlx::query("insert into projects (slug, name, path, env, max_tasks) values ('site', 'Site', '/srv/site', '{\"A\":\"1\"}', 3), ('docs', 'Docs', '/srv/docs', '{}', null)").execute(&pool).await.unwrap();
    sqlx::query("insert into tasks (id, project, title, prompt, origin, cwd, profile) values ('t0', 'site', 'T', 'p', 'ui', '/srv/site', 'default')").execute(&pool).await.unwrap();
    // In any order; every reference must hold once all are there.
    sqlx::query("pragma foreign_keys = off").execute(&pool).await.unwrap();
    for t in tables(&pool).await {
        if ["projects", "tasks"].contains(&t.as_str()) {
            continue;
        }
        let refs: Vec<(String, String, Option<String>)> = sqlx::query(sqlx::AssertSqlSafe(format!("select \"from\", \"table\", \"to\" from pragma_foreign_key_list('{t}') order by \"table\" = 'projects' desc"))).fetch_all(&pool).await.unwrap().iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect();
        let (mut names, mut values) = (vec![], vec![]);
        for c in sqlx::query(sqlx::AssertSqlSafe(format!("select name, type, \"notnull\", dflt_value, pk from pragma_table_info('{t}')"))).fetch_all(&pool).await.unwrap() {
            let (name, ty): (String, String) = (c.get(0), c.get(1));
            let to = refs.iter().find(|(f, ..)| *f == name).map(|(_, t, c)| (t.as_str(), c.as_deref().unwrap_or("id")));
            if to.is_none() && (c.get::<i64, _>(2) == 0 || c.get::<Option<String>, _>(3).is_some()) && c.get::<i64, _>(4) == 0 {
                continue;
            }
            values.push(match (to, ty.to_lowercase().as_str()) {
                (Some(("projects", _) | (_, "project")), _) => "'site'".to_string(),
                (Some(("tasks", _)), _) => "'t0'".into(),
                // Another table's column is filled with its name.
                (Some((_, c)), "text") => format!("'{c}'"),
                (_, "integer" | "boolean" | "real") => "1".into(),
                _ => format!("'{name}'"),
            });
            names.push(format!("\"{name}\""));
        }
        sqlx::query(sqlx::AssertSqlSafe(format!("insert into {t} ({}) values ({})", names.join(", "), values.join(", ")))).execute(&pool).await.unwrap_or_else(|e| panic!("{t}: {e}"));
    }
    assert_eq!(sqlx::query_scalar::<_, i64>("select count(*) from pragma_foreign_key_check").fetch_one(&pool).await.unwrap(), 0);
    pool
}

async fn tables(pool: &sqlx::SqlitePool) -> Vec<String> {
    sqlx::query_scalar("select name from sqlite_master where type = 'table' and name not like 'sqlite\\_%' escape '\\' and name <> '_sqlx_migrations' order by name").fetch_all(pool).await.unwrap()
}

/// Every table's columns (without projects.path, which moves).
type Columns = Vec<(String, Vec<String>)>;

async fn columns(pool: &sqlx::SqlitePool) -> Columns {
    let mut all = vec![];
    for t in tables(pool).await {
        let cols = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("select name from pragma_table_info('{t}') where name <> 'path' or '{t}' <> 'projects' order by name"))).fetch_all(pool).await.unwrap();
        all.push((t, cols));
    }
    all
}

/// Every row of every table in these columns, as text.
async fn contents(pool: &sqlx::SqlitePool, columns: &Columns) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut all = std::collections::BTreeMap::new();
    for (t, cols) in columns {
        let row = cols.iter().map(|c| format!("quote(\"{c}\")")).collect::<Vec<_>>().join(" || '|' || ");
        all.insert(t.clone(), sqlx::query_scalar(sqlx::AssertSqlSafe(format!("select {row} from {t} order by 1"))).fetch_all(pool).await.unwrap());
    }
    all
}

#[tokio::test]
async fn moving_paths_to_checkouts_keeps_everything() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("reagent.db");
    let old = filled_up_to(&path, 33).await;
    let (had, cols) = (tables(&old).await, columns(&old).await);
    let before = contents(&old, &cols).await;
    assert!(before.len() > 20 && before.values().all(|rows| !rows.is_empty()), "a row in every table: {before:?}");
    old.close().await;

    let s = Store::open(&path).await.unwrap();
    let now = tables(&s.pool).await;
    assert_eq!(now.iter().filter(|t| !had.contains(t)).collect::<Vec<_>>(), ["checkouts", "devices"]);
    assert_eq!(contents(&s.pool, &cols).await, before);
    assert_eq!(s.projects().await.unwrap().iter().map(|p| (p.slug.as_str(), p.path.as_str(), p.machine.as_str())).collect::<Vec<_>>(), [("docs", "/srv/docs", "server"), ("site", "/srv/site", "server")]);
    // References hold as before: on every connection, and from the new table too.
    for _ in 0..16 {
        assert_eq!(sqlx::query_scalar::<_, i64>("pragma foreign_keys").fetch_one(&s.pool).await.unwrap(), 1);
    }
    assert!(s.remove_project("site").await.unwrap());
    assert!(s.task("t0").await.unwrap().is_none() && s.checkouts("site").await.unwrap().is_empty());

    // The copy is the database as it was, its owner's only.
    let copy = d.path().join("reagent.db.before-34");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777, 0o600);
    let c = sqlx::SqlitePool::connect(&format!("sqlite://{}", copy.display())).await.unwrap();
    assert_eq!(contents(&c, &cols).await, before);
    assert_eq!(sqlx::query_scalar::<_, String>("select path from projects where slug = 'site'").fetch_one(&c).await.unwrap(), "/srv/site");
    // Opened again: nothing to upgrade, no other copy.
    drop(Store::open(&path).await.unwrap());
    assert_eq!(std::fs::read_dir(d.path()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains("before")).count(), 1);
}

#[tokio::test]
async fn an_upgrade_that_would_break_references_changes_nothing() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("reagent.db");
    let old = filled_up_to(&path, 33).await;
    sqlx::query("pragma foreign_keys = off").execute(&old).await.unwrap();
    sqlx::query("insert into rules (project, pos, tool, action) values ('nobody', 1, 'x', 'ask')").execute(&old).await.unwrap();
    let (had, cols) = (tables(&old).await, columns(&old).await);
    let before = contents(&old, &cols).await;
    old.close().await;
    assert!(Store::open(&path).await.is_err());
    let again = sqlx::SqlitePool::connect(&format!("sqlite://{}", path.display())).await.unwrap();
    assert_eq!((tables(&again).await, contents(&again, &cols).await), (had, before));
}

#[tokio::test]
async fn a_project_has_a_checkout_per_machine() {
    let (s, _d) = store().await;
    s.put_project(&Project::new("site", "Site", "/srv/site")).await.unwrap();
    s.put_checkout("site", "laptop", "/home/me/site", false).await.unwrap();
    let there = s.project_on("site", "laptop").await.unwrap().unwrap();
    assert_eq!((there.path.as_str(), there.machine.as_str()), ("/home/me/site", "laptop"));
    assert_eq!(s.project_on("site", "other").await.unwrap().unwrap().path, "", "none there");
    // Its settings kept from there don't move the server's folder.
    s.put_project(&Project { max_tasks: Some(2), ..there }).await.unwrap();
    let here = s.project("site").await.unwrap().unwrap();
    assert_eq!((here.path.as_str(), here.max_tasks), ("/srv/site", Some(2)));
    s.put_project(&Project::new("docs", "Docs", "")).await.unwrap();
    assert!(s.checkouts("docs").await.unwrap().is_empty());
    assert!(s.put_checkout("docs", "laptop", "/home/me/site", false).await.is_err(), "one project per folder and machine");
    s.put_checkout("site", "laptop", "/home/me/web", true).await.unwrap();
    assert_eq!(s.checkouts("site").await.unwrap().iter().map(|c| (c.machine.as_str(), c.secrets)).collect::<Vec<_>>(), [("server", false), ("laptop", true)]);
    s.put_project(&Project { path: "".into(), ..here }).await.unwrap();
    assert_eq!(s.checkouts("site").await.unwrap().len(), 1, "it left the server");
    assert!(s.remove_checkout("site", "laptop").await.unwrap());
}
