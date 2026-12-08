//! MCP servers the person adds: every task gets their tools, lazily or not;
//! one that doesn't run is reported and doesn't stop tasks.

mod common;

use common::*;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager};
use rmcp::{schemars, tool, tool_router};
use serde_json::{Value, json};

#[derive(Clone)]
struct Extra;

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Text {
    text: String,
}

#[tool_router(server_handler)]
impl Extra {
    #[tool(description = "Echo text back")]
    fn echo(&self, Parameters(Text { text }): Parameters<Text>) -> String {
        format!("echo: {text}")
    }
}

async fn extra_server() -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", l.local_addr().unwrap());
    let svc = StreamableHttpService::new(|| Ok(Extra), LocalSessionManager::default().into(), StreamableHttpServerConfig::default());
    let r = axum::Router::new().nest_service("/mcp", svc);
    tokio::spawn(async move { axum::serve(l, r).await.unwrap() });
    url
}

fn server(v: Value) -> reagent_store::McpServer {
    serde_json::from_value(v).unwrap()
}

fn tool_names(body: &Value) -> Vec<String> {
    body["tools"].as_array().map(|t| t.iter().map(|t| t["function"]["name"].as_str().unwrap_or("").to_string()).collect()).unwrap_or_default()
}

#[tokio::test]
async fn an_added_server_gives_every_task_its_tools() {
    let r = start().await;
    r.allow_all().await;
    let url = extra_server().await;
    r.run.app.store.put_mcp_server(&server(json!({"name": "extra", "url": url}))).await.unwrap();
    r.run.app.store.put_mcp_server(&server(json!({"name": "broken", "url": "http://127.0.0.1:9/mcp"}))).await.unwrap();
    r.run.app.apply_cluster().await.unwrap();
    let status = r.run.app.mcp_status.lock().unwrap().clone();
    assert_eq!(status["extra"]["ok"], true, "{status:?}");
    assert_eq!(status["broken"]["ok"], false, "{status:?}");

    // Lazy: the task sees its name, not its schema; a first call loads it.
    r.push("Lazy", |b| {
        let names = tool_names(b);
        assert!(names.contains(&"load_tools".into()) && !names.contains(&"extra__echo".into()), "{names:?}");
        assert!(!names.iter().any(|n| n.starts_with("broken")), "a server that doesn't run isn't given");
        call("c1", "extra.echo", json!({"text": "hi"}))
    });
    r.push("Lazy", |_| call("c2", "extra.echo", json!({"text": "hi"})));
    r.push("Lazy", |b| {
        assert_eq!(last_result(b), "echo: hi");
        text("echoed")
    });
    let t = r.start_task("Lazy", "x").await;
    r.done(&t.id).await;

    // Eager: offered from the start (and through the web API, which applies at once).
    let (c, base) = {
        r.run.app.store.set_setting("password", &reagent_web::auth::hash("secret-pass").unwrap()).await.unwrap();
        let c = reqwest::Client::builder().cookie_store(true).build().unwrap();
        c.post(format!("{}/api/login", r.run.web_url)).json(&json!({"password": "secret-pass"})).send().await.unwrap();
        (c, r.run.web_url.clone())
    };
    let res: Value = c.put(format!("{base}/api/mcp/extra")).json(&json!({"url": url, "lazy": false})).send().await.unwrap().json().await.unwrap();
    assert_eq!(res["status"]["ok"], true, "{res}");
    let bad = c.put(format!("{base}/api/mcp/fs")).json(&json!({"url": url})).send().await.unwrap();
    assert_eq!(bad.status(), 400, "reagent's own names are taken");
    let list: Value = c.get(format!("{base}/api/mcp")).send().await.unwrap().json().await.unwrap();
    assert_eq!(list.as_array().unwrap().len(), 2);
    r.push("Eager", |b| {
        assert!(tool_names(b).contains(&"extra__echo".into()), "{:?}", tool_names(b));
        call("c1", "extra.echo", json!({"text": "now"}))
    });
    r.push("Eager", |b| {
        assert_eq!(last_result(b), "echo: now");
        text("ok")
    });
    let t = r.start_task("Eager", "x").await;
    r.done(&t.id).await;
    assert!(c.delete(format!("{base}/api/mcp/broken")).send().await.unwrap().status().is_success());
    assert!(!r.run.app.mcp_status.lock().unwrap().contains_key("broken"));
}

#[tokio::test]
async fn a_change_written_by_the_cli_is_applied_by_the_running_reagent() {
    let r = start().await;
    let url = extra_server().await;
    // As `reagent mcp add` does: only the database.
    r.run.app.store.put_mcp_server(&server(json!({"name": "later", "url": url}))).await.unwrap();
    let mut ok = false;
    for _ in 0..100 {
        if r.run.app.mcp_status.lock().unwrap().get("later").is_some_and(|s| s["ok"] == true) {
            ok = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(ok, "applied within seconds");
}

#[tokio::test]
async fn a_projects_own_server_reaches_only_its_tasks() {
    let r = start().await;
    let other = tempfile::tempdir().unwrap();
    r.run.app.put_project(reagent_store::Project::new("other", "Other", &other.path().display().to_string())).await.unwrap();
    let url = extra_server().await;
    r.run.app.store.put_mcp_server(&server(json!({"name": "siteonly", "url": url, "lazy": false, "project": "site"}))).await.unwrap();
    r.run.app.apply_cluster().await.unwrap();
    r.push("Here", |b| {
        assert!(tool_names(b).contains(&"siteonly__echo".into()), "{:?}", tool_names(b));
        text("seen")
    });
    r.push("Elsewhere", |b| {
        assert!(!tool_names(b).iter().any(|n| n.starts_with("siteonly")), "{:?}", tool_names(b));
        assert!(tool_names(b).contains(&"fs__read".into()));
        text("not seen")
    });
    let here = r.start_task("Here", "x").await;
    let elsewhere = r.run.app.start_task(reagent_tools::app::StartTask { project: "other".into(), title: "Elsewhere".into(), prompt: "x".into(), ..Default::default() }).await.unwrap();
    r.done(&here.id).await;
    r.done(&elsewhere.id).await;
    // The project goes, its server with it; tasks start from the shared mixture again.
    r.run.app.store.remove_mcp_server("siteonly").await.unwrap();
    r.run.app.apply_cluster().await.unwrap();
    assert!(!r.run.app.hub().unwrap().cluster().spec.mixtures.contains_key("task-default--site"));
}

#[tokio::test]
async fn a_task_moves_onto_the_new_version_when_its_used() {
    let r = start().await;
    r.allow_all().await;
    r.push("Old", |_| text("first"));
    r.push("Idle", |_| text("idle"));
    let t = r.start_task("Old", "x").await;
    r.done(&t.id).await;
    let idle = r.start_task("Idle", "x").await;
    r.done(&idle.id).await;
    // A server added: every task's agent is of an older version now.
    let url = extra_server().await;
    r.run.app.store.put_mcp_server(&server(json!({"name": "extra", "url": url}))).await.unwrap();
    r.run.app.apply_cluster().await.unwrap();
    let hub = r.run.hub.clone();
    let agent = |t: &reagent_store::Task| t.agent.as_deref().unwrap().parse::<uuid::Uuid>().unwrap();
    // Unused, they stay as they are: nothing is copied.
    for t in [&t, &idle] {
        let now = r.task(&t.id).await;
        assert_eq!(now.agent, t.agent);
        assert!(hub.agent(agent(t)).await.unwrap().outdated);
    }
    // Used: moved first, with its history.
    r.push("Old", |b| {
        assert!(tool_names(b).iter().any(|n| n == "load_tools"), "the new version's tools");
        assert!(b.to_string().contains("first"), "with the history");
        text("second")
    });
    r.run.app.message(&t.id, "again").await.unwrap();
    let moved = r.until(&t.id, "the next report", |t| t.report.as_deref() == Some("second")).await;
    assert_ne!(moved.agent, t.agent, "a new agent");
    assert!(!hub.agent(agent(&moved)).await.unwrap().outdated);
    assert_eq!(r.task(&idle.id).await.agent, idle.agent, "the untouched one stays");
}

/// One server that is an MCP server needing `Bearer good` and its own
/// authorization server (metadata, registration, token); what the token
/// endpoint was sent.
async fn oauth_server() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use axum::routing::{get, post};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let token_forms = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let meta = json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "registration_endpoint": format!("{base}/register"),
        "response_types_supported": ["code"],
        "code_challenge_methods_supported": ["S256"],
    });
    let guard = axum::middleware::from_fn(|req: axum::extract::Request, next: axum::middleware::Next| async move {
        if req.headers().get("authorization").is_some_and(|v| v == "Bearer good") {
            next.run(req).await
        } else {
            axum::response::IntoResponse::into_response(axum::http::StatusCode::UNAUTHORIZED)
        }
    });
    let svc = StreamableHttpService::new(|| Ok(Extra), LocalSessionManager::default().into(), StreamableHttpServerConfig::default());
    let forms = token_forms.clone();
    let r = axum::Router::new()
        .nest_service("/mcp", axum::Router::new().fallback_service(svc).layer(guard))
        .route("/.well-known/oauth-authorization-server", get(move || async move { axum::Json(meta) }))
        .route("/register", post(|axum::Json(b): axum::Json<Value>| async move { (axum::http::StatusCode::CREATED, axum::Json(json!({"client_id": "registered", "redirect_uris": b["redirect_uris"]}))) }))
        .route(
            "/token",
            post(move |body: String| async move {
                forms.lock().unwrap().push(body);
                axum::Json(json!({"access_token": "good", "token_type": "Bearer", "expires_in": 3600, "refresh_token": "r1"}))
            }),
        );
    tokio::spawn(async move { axum::serve(l, r).await.unwrap() });
    (format!("{base}/mcp"), token_forms)
}

#[tokio::test]
async fn an_oauth_server_runs_once_the_person_signs_in() {
    let r = start().await;
    r.allow_all().await;
    let (url, token_forms) = oauth_server().await;
    r.run.app.store.put_mcp_server(&server(json!({"name": "gh", "url": url, "oauth": {}, "lazy": false}))).await.unwrap();
    r.run.app.apply_cluster().await.unwrap();
    let status = r.run.app.mcp_status.lock().unwrap()["gh"].clone();
    assert!(status["error"].as_str().unwrap().contains("not signed in"), "{status}");

    r.run.app.store.set_setting("password", &reagent_web::auth::hash("secret-pass").unwrap()).await.unwrap();
    let c = reqwest::Client::builder().cookie_store(true).redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let base = r.run.web_url.clone();
    c.post(format!("{base}/api/login")).json(&json!({"password": "secret-pass"})).send().await.unwrap();
    let list: Value = c.get(format!("{base}/api/mcp")).send().await.unwrap().json().await.unwrap();
    assert_eq!(list[0]["signed_in"], false);

    let started: Value = c.post(format!("{base}/api/mcp/gh/oauth")).send().await.unwrap().json().await.unwrap();
    let auth = reqwest::Url::parse(started["url"].as_str().unwrap_or_else(|| panic!("{started}"))).unwrap();
    assert!(auth.path().ends_with("/authorize"), "{auth}");
    let q: std::collections::HashMap<String, String> = auth.query_pairs().into_owned().collect();
    assert_eq!(q["client_id"], "registered", "registered dynamically");
    assert_eq!(q["code_challenge_method"], "S256");
    assert!(q["redirect_uri"].ends_with("/oauth/callback"), "{q:?}");

    // A made-up state is refused; the real one (the browser coming back, without the session cookie) signs in.
    let bad = reqwest::get(format!("{base}/oauth/callback?code=x&state=forged")).await.unwrap();
    assert_eq!(bad.status(), 400);
    let back = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let res = back.get(reqwest::Url::parse_with_params(&format!("{base}/oauth/callback"), [("code", "the-code"), ("state", q["state"].as_str())]).unwrap()).send().await.unwrap();
    assert_eq!(res.status(), 303, "{}", res.text().await.unwrap());
    assert_eq!(res.headers()["location"], "/#/mcp");
    let form = token_forms.lock().unwrap()[0].clone();
    assert!(form.contains("code=the-code") && form.contains("code_verifier="), "{form}");
    assert_eq!(r.run.app.mcp_status.lock().unwrap()["gh"]["ok"], true);
    let list: Value = c.get(format!("{base}/api/mcp")).send().await.unwrap().json().await.unwrap();
    assert_eq!(list[0]["signed_in"], true);

    r.push("Signed", |_| call("c1", "gh.echo", json!({"text": "in"})));
    r.push("Signed", |b| {
        assert_eq!(last_result(b), "echo: in");
        text("ok")
    });
    let t = r.start_task("Signed", "x").await;
    r.done(&t.id).await;

    // Removing it forgets the tokens.
    assert!(c.delete(format!("{base}/api/mcp/gh")).send().await.unwrap().status().is_success());
    assert!(!reagent_tools::cluster::oauth_store(&r.run.app.paths.data, "gh").exists());
}
