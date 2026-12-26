//! reagent's MCP API: another agent signs in with a token and starts and
//! follows tasks.

mod common;

use std::collections::HashMap;

use common::*;
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde_json::{Value, json};

async fn client(url: &str, token: &str) -> Result<rmcp::service::RunningService<rmcp::RoleClient, ()>, String> {
    let mut h = HashMap::new();
    h.insert(axum::http::HeaderName::from_static("authorization"), axum::http::HeaderValue::from_str(&format!("Bearer {token}")).unwrap());
    let cfg = StreamableHttpClientTransportConfig::with_uri(format!("{url}/mcp")).custom_headers(h);
    ().serve(StreamableHttpClientTransport::from_config(cfg)).await.map_err(|e| e.to_string())
}

async fn call(c: &rmcp::service::RunningService<rmcp::RoleClient, ()>, tool: &str, args: Value) -> (bool, String) {
    let mut p = CallToolRequestParams::new(tool.to_string());
    p.arguments = args.as_object().cloned();
    let r = c.call_tool(p).await.unwrap();
    (r.is_error == Some(true), r.content.iter().filter_map(|c| c.as_text().map(|t| t.text.clone())).collect::<Vec<_>>().join("\n"))
}

#[tokio::test]
async fn another_agent_starts_and_follows_a_task_with_a_token() {
    let r = start().await;
    let token = "rgt_test-token";
    r.run.app.store.add_api_token("outside", &reagent_web::auth::token_hash(token)).await.unwrap();
    assert!(client(&r.run.web_url, "wrong").await.is_err(), "no token, no session");

    let c = client(&r.run.web_url, token).await.unwrap();
    let mut tools: Vec<String> = c.list_all_tools().await.unwrap().into_iter().map(|t| t.name.to_string()).collect();
    tools.sort();
    assert!(["projects", "search", "prompt_design", "design_proposal", "design_create", "docs_list", "docs_read", "task_answer", "task_approve", "task_cancel", "task_get", "task_list", "task_merge", "task_message", "task_pause", "task_raise_budget", "task_resume", "task_retry", "task_start", "task_transcript", "task_wait"].iter().all(|t| tools.contains(&t.to_string())), "{tools:?}");
    let (_, p) = call(&c, "projects", json!({})).await;
    assert!(p.contains("\"slug\": \"site\""), "{p}");

    r.push("Outside", |_| call_tool("c1", "ask.ask", json!({"question": "go on?"})));
    r.push("Outside", |b| {
        assert_eq!(last_result(b), "yes");
        text("done for the outside")
    });
    let (err, started) = call(&c, "task_start", json!({"project": "site", "title": "Outside", "prompt": "x"})).await;
    assert!(!err, "{started}");
    let id = serde_json::from_str::<Value>(&started).unwrap()["id"].as_str().unwrap().to_string();
    // It waits for an answer; the outside agent sees why and answers.
    let (_, w) = call(&c, "task_wait", json!({"task": id, "timeout": 20})).await;
    let w: Value = serde_json::from_str(&w).unwrap();
    assert_eq!((w["state"].as_str(), w["waits_for"]["question"].as_str()), (Some("waiting"), Some("go on?")), "{w}");
    assert!(!call(&c, "task_answer", json!({"task": id, "text": "yes"})).await.0);
    let mut done = Value::Null;
    for _ in 0..5 {
        let (_, w) = call(&c, "task_wait", json!({"task": id, "timeout": 20})).await;
        done = serde_json::from_str(&w).unwrap();
        if done["state"] == "done" {
            break;
        }
    }
    assert_eq!(done["report"], "done for the outside", "{done}");
    let (_, tr) = call(&c, "task_transcript", json!({"task": id, "tail": 2})).await;
    assert!(tr.contains("done for the outside"));
    let (_, list) = call(&c, "task_list", json!({"all": true})).await;
    assert!(list.contains(&id));
    let t = r.run.app.task(&id).await.unwrap();
    assert_eq!(t.origin, "mcp");
    let (err, msg) = call(&c, "task_retry", json!({"task": id})).await;
    assert!(err && msg.contains("isn't failed"), "{msg}");
    // The rest of the web API: the same endpoints, typed from path, query and body.
    let (err, w) = call(&c, "memory_write", json!({"scope": "site", "file": "notes.md", "text": "from outside", "about": "x"})).await;
    assert!(!err, "{w}");
    let (err, m) = call(&c, "memory_read", json!({"scope": "site", "file": "notes.md"})).await;
    assert!(!err && m.contains("from outside"), "{m}");
    let (err, m) = call(&c, "project_get", json!({"project": "nope"})).await;
    assert!(err && m.contains("no project"), "{m}");
    // An agent sees secrets' names, never their values; API tokens aren't its to make.
    assert!(!call(&c, "secret_set", json!({"name": "KEY", "value": "hunter2"})).await.0);
    let (_, l) = call(&c, "secret_list", json!({})).await;
    assert!(l.contains("KEY") && !l.contains("hunter2"), "{l}");
    assert!(!tools.iter().any(|t| t.contains("token") || t.contains("machine")), "{tools:?}");
    // Revoked: no more.
    r.run.app.store.revoke_api_token("outside").await.unwrap();
    assert!(client(&r.run.web_url, token).await.is_err());
}

fn call_tool(id: &str, tool: &str, args: Value) -> Vec<String> {
    common::call(id, tool, args)
}

#[tokio::test]
async fn another_agent_manages_services_and_persistent_worktrees() {
    let r = start().await;
    let token = "rgt_svc-token";
    r.run.app.store.add_api_token("outside", &reagent_web::auth::token_hash(token)).await.unwrap();
    let c = client(&r.run.web_url, token).await.unwrap();
    let (err, said) = call(&c, "service_add", json!({"project": "site", "name": "web", "script": "echo hi; exec sleep 600"})).await;
    assert!(!err, "{said}");
    // The project asks: an agent's service waits for the person.
    let mut waiting = false;
    for _ in 0..100 {
        let (_, l) = call(&c, "service_list", json!({"project": "site"})).await;
        if l.contains("[waiting") {
            waiting = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(waiting);
    let v = r.run.app.store.service("site", "web").await.unwrap().unwrap();
    assert_eq!(v.made_by, "mcp");
    let (_, stopped) = call(&c, "service_stop", json!({"project": "site", "name": "web"})).await;
    assert!(stopped.contains("\"enabled\": false"), "{stopped}");
    let (err, _) = call(&c, "service_remove", json!({"project": "site", "name": "web"})).await;
    assert!(!err && r.run.app.store.service("site", "web").await.unwrap().is_none());
    // Persistent worktrees, and a task started in one.
    let (err, said) = call(&c, "worktree_add", json!({"project": "site", "name": "next"})).await;
    assert!(!err && said.contains("\"branch\": \"next\""), "{said}");
    let (_, l) = call(&c, "worktree_list", json!({"project": "site"})).await;
    assert!(l.contains("\"name\": \"next\""), "{l}");
    r.push("There", |b| {
        assert!(all_text(b).contains("Persistent worktree: next"));
        text("ok")
    });
    let (err, said) = call(&c, "task_start", json!({"project": "site", "title": "There", "prompt": "x", "worktree": "next"})).await;
    assert!(!err, "{said}");
    let id = serde_json::from_str::<Value>(&said).unwrap()["id"].as_str().unwrap().to_string();
    let t = r.done(&id).await;
    assert_eq!(t.home.as_deref(), Some("next"));
    let (err, said) = call(&c, "worktree_remove", json!({"project": "site", "name": "next"})).await;
    assert!(!err, "{said}");
}
