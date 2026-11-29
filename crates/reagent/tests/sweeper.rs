//! The sweeper: a sweep in reagent's hidden project looks at old tasks left
//! over, cancels a superseded one, may use only its own tools, and proposes
//! resuming the rest, which the person applies.

mod common;

use common::*;
use serde_json::{Value, json};

#[tokio::test]
async fn a_sweep_cancels_the_superseded_and_proposes_resuming_the_rest() {
    let r = start().await;
    r.allow_all().await;
    r.run.app.store.set_setting("password", &reagent_web::auth::hash("secret-pass").unwrap()).await.unwrap();
    let c = reqwest::Client::builder().cookie_store(true).build().unwrap();
    let base = r.run.web_url.clone();
    c.post(format!("{base}/api/login")).json(&json!({"password": "secret-pass"})).send().await.unwrap();

    // Two old tasks waiting for answers, and a newer one that did B's work.
    for (title, q) in [("Old A", "Which database?"), ("Old B", "Which logo?")] {
        r.push(title, move |_| call("q", "ask.ask", json!({"question": q, "options": ["x", "y"]})));
    }
    let a = r.start_task("Old A", "Set up the database.").await;
    let b = r.start_task("Old B", "Draw a logo.").await;
    for id in [&a.id, &b.id] {
        r.until(id, "its question", |t| t.wait.as_ref().is_some_and(|w| w.0["kind"] == "question")).await;
    }
    r.push("New B", |_| text("logo drawn"));
    let nb = r.start_task("New B", "Draw the logo.").await;
    r.done(&nb.id).await;
    assert_eq!(c.post(format!("{base}/api/sweeper/run")).send().await.unwrap().status(), 409, "nothing old enough yet");

    let s: Value = c.put(format!("{base}/api/sweeper")).json(&json!({"enabled": true, "expr": "0 9 * * 1", "tz": "UTC", "older_than_days": 0.00001})).send().await.unwrap().json().await.unwrap();
    assert!(s["next_run"].as_i64().is_some(), "{s}");
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;

    let (aid, bid, nbid) = (a.id.clone(), b.id.clone(), nb.id.clone());
    r.push("Sweep: 2 old task(s)", move |body| {
        let all = all_text(body);
        assert!(all.contains(&aid) && all.contains("Which database?") && all.contains(&bid) && all.contains("waiting for question"), "{all}");
        assert!(all.contains("# Newer tasks") && all.contains("New B"), "{all}");
        call("c1", "tasks.task_cancel", json!({"task": bid, "why": "the logo was drawn", "superseded_by": nbid}))
    });
    r.push("Sweep: 2 old task(s)", |b| {
        assert!(last_result(b).starts_with("cancelled Old B"), "{}", last_result(b));
        call("c2", "fs.write", json!({"path": "x.txt", "text": "no"}))
    });
    let aid = a.id.clone();
    r.push("Sweep: 2 old task(s)", move |b| {
        assert!(last_result(b).contains("isn't for it"), "{}", last_result(b));
        text(&format!("Cancelled Old B: superseded.\n```json\n{{\"note\": \"one left\", \"items\": [{{\"type\": \"resume\", \"task\": \"{aid}\", \"message\": \"postgres\", \"why\": \"still needed\"}}]}}\n```"))
    });
    let sweep: Value = c.post(format!("{base}/api/sweeper/run")).send().await.unwrap().json().await.unwrap();
    let sid = sweep["id"].as_str().unwrap().to_string();
    assert_eq!((sweep["origin"].as_str(), sweep["project"].as_str()), (Some("sweeper"), Some("_reagent")));
    assert_eq!(c.post(format!("{base}/api/sweeper/run")).send().await.unwrap().status(), 409, "one at a time");
    r.done(&sid).await;

    let ob = r.task(&b.id).await;
    assert_eq!(ob.state, "cancelled");
    assert!(ob.report.as_deref().unwrap().contains("the logo was drawn") && ob.report.as_deref().unwrap().contains("Superseded by New B"), "{:?}", ob.report);
    let p: Value = c.get(format!("{base}/api/tasks/{sid}/sweep")).send().await.unwrap().json().await.unwrap();
    assert_eq!((p["note"].as_str(), p["report"].as_str()), (Some("one left"), Some("Cancelled Old B: superseded.")), "{p}");

    // The person applies it: A gets the answer and goes on.
    r.push("Old A", |b| {
        assert_eq!(last_result(b), "postgres");
        text("set up")
    });
    let out: Value = c.post(format!("{base}/api/sweeper/apply")).json(&json!({"items": p["items"]})).send().await.unwrap().json().await.unwrap();
    assert_eq!(out[0]["ok"], true, "{out}");
    r.done(&a.id).await;

    // Only the sweeper cancels this way; its project isn't listed nor removed.
    let plain = r.task(&nb.id).await;
    assert!(reagent_tools::sweeper::cancel(&r.run.app, &plain, &a.id, "x", None).await.unwrap_err().contains("only the sweeper"));
    let projects: Value = c.get(format!("{base}/api/projects")).send().await.unwrap().json().await.unwrap();
    assert!(projects.as_array().unwrap().iter().all(|p| p["slug"] != "_reagent"), "{projects}");
    assert_eq!(c.delete(format!("{base}/api/projects/_reagent")).send().await.unwrap().status(), 400);
}
