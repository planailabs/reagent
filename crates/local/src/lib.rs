//! reagent-local: serves this machine to a reagent elsewhere. It connects
//! out to it, so nothing here listens.

pub mod api;
pub mod config;
pub mod install;
mod serve;
pub mod tui;
mod update;

use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use reagent_machine::Host;
use reagent_machine::remote::{self, Dial};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UnixStream};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub use serve::{NotLetIn, pid, running, serve, start_apart};
pub use update::update;

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// The server pings every 20 s: this long without a word, it's gone.
const SILENT: Duration = Duration::from_secs(60);

/// Why a connection ended.
#[derive(Debug, PartialEq)]
pub enum Ended {
    /// Lost, or not made: worth trying again.
    Lost(String),
    /// Not let in (the token, the version): trying again doesn't help.
    Refused(String),
}

async fn open(server: &str, token: &str, path: &str) -> Result<Ws, Ended> {
    // Two TLS crypto providers may be built in: rustls wants one picked (picked already: fine).
    let _ = rustls::crypto::ring::default_provider().install_default();
    let base = server.trim_end_matches('/');
    let url = match (base.strip_prefix("https://"), base.strip_prefix("http://")) {
        (Some(h), _) => format!("wss://{h}{path}"),
        (_, Some(h)) => format!("ws://{h}{path}"),
        _ => return Err(Ended::Refused(format!("{server:?}: an http:// or https:// address"))),
    };
    let mut req = url.into_client_request().map_err(|e| Ended::Refused(format!("{server}: {e}")))?;
    req.headers_mut().insert("authorization", format!("Bearer {token}").parse().map_err(|_| Ended::Refused("that isn't a token".into()))?);
    match tokio_tungstenite::connect_async(req).await {
        Ok((ws, _)) => Ok(ws),
        Err(tungstenite::Error::Http(r)) if r.status() == 401 => Err(Ended::Refused("reagent doesn't know this token (revoked?)".into())),
        Err(e) => Err(Ended::Lost(e.to_string())),
    }
}

/// Whether the server takes this token: this machine's name there.
pub async fn check(server: &str, token: &str) -> Result<String, Ended> {
    let mut ws = open(server, token, "/api/machine/name").await?;
    match ws.next().await {
        Some(Ok(Message::Text(name))) => Ok(name.to_string()),
        _ => Err(Ended::Lost("it didn't say this machine's name".into())),
    }
}

/// Serves this machine over one connection, until it ends.
pub async fn connect(server: &str, token: &str, host: Arc<Host>) -> Ended {
    let ws = match open(server, token, "/api/machine/connect").await {
        Ok(ws) => ws,
        Err(e) => return e,
    };
    let (near, far) = tokio::io::duplex(256 * 1024);
    let socket = host.data.join("supervisor.sock");
    let (server, token) = (server.to_string(), token.to_string());
    let dial: Dial = Arc::new(move |id| {
        let (server, token, socket) = (server.clone(), token.clone(), socket.clone());
        Box::pin(async move {
            let sup = UnixStream::connect(&socket).await.map_err(|e| format!("the supervisor here can't be reached: {e}"))?;
            let ws = open(&server, &token, &format!("/api/machine/stream/{id}")).await.map_err(|e| format!("{e:?}"))?;
            tokio::spawn(pump(ws, remote::guarded(Box::new(sup))));
            Ok(())
        })
    });
    // Streams it brought end by themselves: the server closes them with the machine's connection.
    let serving = tokio::spawn(remote::serve(host, Box::new(near), dial));
    pump(ws, far).await;
    match serving.await {
        Ok(Err(why)) => Ended::Refused(why),
        Ok(Ok(())) => Ended::Lost("the connection ended".into()),
        Err(e) => Ended::Lost(e.to_string()),
    }
}

/// Carries `io`'s bytes over the WebSocket, both ways, until either ends or the server is silent too long.
async fn pump(ws: Ws, io: impl AsyncRead + AsyncWrite + Send + Unpin) {
    let (mut tx, mut rx) = ws.split();
    let (mut r, mut w) = tokio::io::split(io);
    let out = async {
        let mut buf = vec![0u8; 64 * 1024];
        while let Ok(n @ 1..) = r.read(&mut buf).await {
            if tx.send(Message::Binary(buf[..n].to_vec().into())).await.is_err() {
                return;
            }
        }
        let _ = tx.send(Message::Close(None)).await;
    };
    let inward = async {
        // Pings are answered by reading.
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
    tokio::select! { _ = out => {}, _ = inward => {} }
}
