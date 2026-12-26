//! Where machines connect (`reagent-local`): a WebSocket carrying a byte
//! stream, and one more for each stream to its supervisor it's asked for.
//! With the machine's token; no login.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures::{SinkExt, StreamExt};
use reagent_machine::Remote;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio_util::sync::CancellationToken;

use crate::{S, auth};

/// Its paths start with this (outside the login).
pub const PREFIX: &str = "/api/machine/";
pub(crate) const PING: Duration = Duration::from_secs(20);
/// Without a word for this long, it's away.
const SILENT: Duration = Duration::from_secs(60);
pub(crate) const BUFFER: usize = 256 * 1024;

/// reagent-local for the person's machines, as built with this reagent (`deploy/build.sh`).
#[derive(rust_embed::Embed)]
#[folder = "../../dist/local"]
#[allow_missing = true]
struct Built;

const NAME: &str = "reagent-local-";

/// The targets there's a build for (`x86_64-linux`): those built in, and those in `<data>/local/`.
pub fn builds(data: &std::path::Path) -> Vec<String> {
    let there = std::fs::read_dir(data.join("local")).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
    let mut all: Vec<String> = Built::iter().map(|f| f.to_string()).chain(there).filter_map(|f| f.strip_prefix(NAME).map(String::from)).collect();
    all.sort();
    all.dedup();
    all
}

/// A target's build (`<data>/local/` first).
pub fn build(data: &std::path::Path, target: &str) -> Option<Vec<u8>> {
    // Only what's listed: a name, not a path.
    if !builds(data).iter().any(|t| t == target) {
        return None;
    }
    let name = format!("{NAME}{target}");
    std::fs::read(data.join("local").join(&name)).ok().or_else(|| Built::get(&name).map(|f| f.data.into_owned()))
}

pub fn routes() -> Router<S> {
    Router::new().route("/api/machine/update/{target}", get(update)).route("/api/machine/name", get(name)).route("/api/machine/connect", get(connect)).route("/api/machine/stream/{id}", get(stream))
}

/// The hash of the token a request carries, and whose it is.
async fn machine(s: &S, headers: &HeaderMap) -> Result<(String, String), Response> {
    let tok = headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or_default();
    let hash = auth::token_hash(tok);
    match s.w.app.store.machine_of_token(&hash).await {
        Ok(Some(name)) => Ok((hash, name)),
        Ok(None) => Err((StatusCode::UNAUTHORIZED, "a machine's token is needed (reagent machine add <name>)").into_response()),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()),
    }
}

/// Whose token this is: the machine's name.
async fn name(State(s): State<S>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    match machine(&s, &headers).await {
        Err(r) => r,
        Ok((_, name)) => ws.on_upgrade(move |mut ws| async move {
            let _ = ws.send(Message::Text(name.into())).await;
            let _ = ws.send(Message::Close(None)).await;
        }),
    }
}

async fn connect(State(s): State<S>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    let (hash, name) = match machine(&s, &headers).await {
        Ok(m) => m,
        Err(r) => return r,
    };
    ws.on_upgrade(move |ws| async move {
        let (near, far) = tokio::io::duplex(BUFFER);
        let stop = CancellationToken::new();
        let pump = tokio::spawn(pump(ws, far, stop.clone()));
        let remote = match Remote::greet(&name, Box::new(near), stop.clone()).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(machine = %name, error = %e, "a machine wasn't let in");
                // What it was told goes out first.
                let _ = tokio::time::timeout(Duration::from_secs(5), pump).await;
                stop.cancel();
                return;
            }
        };
        s.w.app.machine_connected(remote.clone());
        // Its token may be revoked by the CLI, another process.
        let watch = async {
            loop {
                tokio::time::sleep(PING).await;
                if matches!(s.w.app.store.machine_of_token(&hash).await, Ok(None)) {
                    tracing::info!(machine = %remote.name, "its token was revoked");
                    return;
                }
            }
        };
        tokio::select! {
            _ = remote.ended() => {}
            _ = stop.cancelled() => {}
            _ = watch => {}
        }
        stop.cancel();
        s.w.app.machine_gone(&remote);
    })
}

async fn stream(State(s): State<S>, headers: HeaderMap, Path(id): Path<String>, ws: WebSocketUpgrade) -> Response {
    let (_, name) = match machine(&s, &headers).await {
        Ok(m) => m,
        Err(r) => return r,
    };
    let Some(remote): Option<Arc<Remote>> = s.w.app.machines.get(&name).filter(|r| r.expects(&id)) else {
        return (StatusCode::NOT_FOUND, "that stream wasn't asked for").into_response();
    };
    ws.on_upgrade(move |ws| async move {
        let (near, far) = tokio::io::duplex(BUFFER);
        if remote.brought(&id, Box::new(near)) {
            // It goes with the machine's connection.
            pump(ws, far, remote.stop.child_token()).await;
        }
    })
}

/// A build of reagent-local for the machine: its sha256, then its bytes.
async fn update(State(s): State<S>, headers: HeaderMap, Path(target): Path<String>, ws: WebSocketUpgrade) -> Response {
    if let Err(r) = machine(&s, &headers).await {
        return r;
    }
    let data = s.w.app.paths.data.clone();
    let Ok(Some(b)) = tokio::task::spawn_blocking(move || build(&data, &target)).await else {
        return (StatusCode::NOT_FOUND, "no reagent-local for that").into_response();
    };
    ws.on_upgrade(move |mut ws| async move {
        use sha2::Digest;
        let sha: String = sha2::Sha256::digest(&b).iter().map(|x| format!("{x:02x}")).collect();
        let _ = ws.send(Message::Text(sha.into())).await;
        for part in b.chunks(64 * 1024) {
            // (It has the same one already: it's gone.)
            if ws.send(Message::Binary(part.to_vec().into())).await.is_err() {
                return;
            }
        }
        let _ = ws.send(Message::Close(None)).await;
    })
}

/// Carries `io`'s bytes over the WebSocket, both ways, until either ends, it's silent too long, or `stop`.
pub(crate) async fn pump(ws: WebSocket, io: DuplexStream, stop: CancellationToken) {
    let (mut tx, mut rx) = ws.split();
    let (mut r, mut w) = tokio::io::split(io);
    let out = async {
        let mut buf = vec![0u8; 64 * 1024];
        let mut ping = tokio::time::interval(PING);
        loop {
            let m = tokio::select! {
                n = r.read(&mut buf) => match n {
                    Ok(n) if n > 0 => Message::Binary(buf[..n].to_vec().into()),
                    _ => break,
                },
                _ = ping.tick() => Message::Ping(Default::default()),
            };
            if tx.send(m).await.is_err() {
                return;
            }
        }
        let _ = tx.send(Message::Close(None)).await;
    };
    let inward = async {
        while let Ok(Some(Ok(m))) = tokio::time::timeout(SILENT, rx.next()).await {
            match m {
                Message::Binary(b) => {
                    if w.write_all(&b).await.is_err() {
                        return;
                    }
                }
                Message::Close(_) => return,
                _ => {}
            }
        }
    };
    tokio::select! { _ = out => {}, _ = inward => {}, _ = stop.cancelled() => {} }
}
