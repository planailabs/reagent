//! The person outside a browser (`reagent-local`'s terminal interface): signed
//! in once with the password for a token of the device's own, then the web
//! API over one WebSocket, as JSON lines: `{"rid", "method", "path", "body"}`
//! answered by `{"rid", "ok"}` or `{"rid", "err"}`, and live events as they come.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use crate::machine::{BUFFER, PING, pump};
use crate::{S, auth, client_ip};

/// Its paths start with this (outside the browser's login).
pub const PREFIX: &str = "/api/device/";
/// An answer is at most this.
const MOST: usize = 64 * 1024 * 1024;

/// On a request made here for a device: the person's. (Nothing from outside can carry it.)
#[derive(Clone)]
pub struct Person;

pub fn routes() -> Router<S> {
    Router::new().route("/api/device/login", get(login)).route("/api/device/connect", get(connect))
}

#[derive(Deserialize)]
struct SignIn {
    password: String,
    name: String,
}

async fn login(State(s): State<S>, ci: ConnectInfo<SocketAddr>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    let ip = client_ip(&ci, &headers);
    ws.on_upgrade(move |mut ws: WebSocket| async move {
        let asked = tokio::time::timeout(Duration::from_secs(30), ws.recv()).await;
        let said = match asked {
            Ok(Some(Ok(Message::Text(t)))) => sign_in(&s, ip, &t).await.map_or_else(|e| json!({"error": e}), |token| json!({"token": token})),
            _ => return,
        };
        let _ = ws.send(Message::Text(said.to_string().into())).await;
        let _ = ws.send(Message::Close(None)).await;
    })
}

async fn sign_in(s: &S, ip: std::net::IpAddr, asked: &str) -> Result<String, String> {
    let a: SignIn = serde_json::from_str(asked).map_err(|e| e.to_string())?;
    let name = a.name.trim();
    if name.is_empty() || name.len() > 60 {
        return Err("a device needs a name".into());
    }
    s.check_password(ip, &a.password).await.map_err(|e| e.1)?;
    let token = format!("rgd_{}", auth::new_token());
    // Signed in again: the device's earlier token ends.
    s.w.app.store.put_device(name, &auth::token_hash(&token)).await.map_err(|e| e.to_string())?;
    tracing::info!(device = name, "a device signed in");
    Ok(token)
}

async fn connect(State(s): State<S>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    let tok = headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or_default();
    let hash = auth::token_hash(tok);
    match s.w.app.store.device_of_token(&hash).await {
        Ok(Some(_)) => {}
        Ok(None) => return (StatusCode::UNAUTHORIZED, "sign in first").into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
    ws.on_upgrade(move |ws| async move {
        let (near, far) = tokio::io::duplex(BUFFER);
        let stop = CancellationToken::new();
        let revoked = async {
            loop {
                tokio::time::sleep(PING).await;
                if matches!(s.w.app.store.device_of_token(&hash).await, Ok(None)) {
                    return;
                }
            }
        };
        tokio::select! {
            _ = pump(ws, far, stop.clone()) => {}
            _ = serve(&s, near) => {}
            _ = revoked => {}
        }
        stop.cancel();
    })
}

/// Answers the device's requests and tells it what happens, until it goes.
async fn serve(s: &S, io: DuplexStream) {
    let (r, mut w) = tokio::io::split(io);
    let (tx, mut rx) = mpsc::channel::<String>(256);
    let mut events = s.w.app.events.subscribe();
    let write = async {
        loop {
            let line = tokio::select! {
                l = rx.recv() => match l { Some(l) => l, None => return },
                e = events.recv() => match e {
                    Ok(e) => json!({"event": e}).to_string(),
                    // Too many at once: it reads everything again.
                    Err(broadcast::error::RecvError::Lagged(_)) => json!({"event": {"kind": "lagged"}}).to_string(),
                    Err(_) => return,
                },
            };
            if w.write_all(line.as_bytes()).await.is_err() || w.write_all(b"\n").await.is_err() {
                return;
            }
        }
    };
    let read = async {
        let mut lines = BufReader::new(r).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
            let (s, tx) = (s.clone(), tx.clone());
            tokio::spawn(async move {
                let rid = v["rid"].clone();
                let out = match ask(&s, &v).await {
                    Ok(v) => json!({"rid": rid, "ok": v}),
                    Err(e) => json!({"rid": rid, "err": e}),
                };
                let _ = tx.send(out.to_string()).await;
            });
        }
    };
    tokio::select! { _ = write => {}, _ = read => {} }
}

/// One request of the web API, made here as the person.
async fn ask(s: &S, v: &Value) -> Result<Value, String> {
    let path = v["path"].as_str().unwrap_or_default();
    // Not the other ways in, nor what streams.
    let not = [PREFIX, crate::machine::PREFIX, "/api/login", "/api/logout", "/api/session", "/api/events", "/api/ptys/"];
    if !path.starts_with("/api/") || not.iter().any(|p| path.starts_with(p)) {
        return Err(format!("not a request for a device: {path}"));
    }
    let body = if v["body"].is_null() { Body::empty() } else { Body::from(v["body"].to_string()) };
    let mut req = Request::builder().method(v["method"].as_str().unwrap_or("GET")).uri(path).header("content-type", "application/json").body(body).map_err(|e| e.to_string())?;
    req.extensions_mut().insert(Person);
    let router = s.router.get().ok_or("starting")?.clone();
    let r = match router.oneshot(req).await {
        Ok(r) => r,
        Err(e) => match e {},
    };
    let ok = r.status().is_success();
    let status = r.status();
    let bytes = axum::body::to_bytes(r.into_body(), MOST).await.map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)));
    if ok { Ok(v) } else { Err(v["error"].as_str().or(v.as_str()).filter(|e| !e.is_empty()).unwrap_or(status.as_str()).to_string()) }
}
