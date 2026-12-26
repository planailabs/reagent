//! reagent's web API for the person at this machine, over one connection.

use std::sync::Arc;

use futures::{SinkExt, StreamExt};
use reagent_supervisor::client::Rpc;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::{Ended, open, pump};

/// Signs this device in with the person's password: its token.
pub async fn sign_in(server: &str, password: &str, name: &str) -> Result<String, String> {
    let lost = |e: Ended| match e {
        Ended::Lost(e) | Ended::Refused(e) => format!("{server}: {e}"),
    };
    let mut ws = open(server, "", "/api/device/login").await.map_err(lost)?;
    ws.send(Message::Text(json!({"password": password, "name": name}).to_string().into())).await.map_err(|e| e.to_string())?;
    let Some(Ok(Message::Text(t))) = ws.next().await else { return Err(format!("{server} didn't answer")) };
    let v: Value = serde_json::from_str(&t).map_err(|e| e.to_string())?;
    v["token"].as_str().map(String::from).ok_or_else(|| v["error"].as_str().unwrap_or("not signed in").to_string())
}

#[derive(Clone)]
pub struct Api(Arc<Rpc>);

impl Api {
    /// Connects; what happens there comes on the receiver.
    pub async fn connect(server: &str, token: &str) -> Result<(Api, mpsc::UnboundedReceiver<Value>), Ended> {
        let ws = open(server, token, "/api/device/connect").await?;
        let (near, far) = tokio::io::duplex(256 * 1024);
        tokio::spawn(pump(ws, far));
        let (tx, rx) = mpsc::unbounded_channel();
        let hear = Box::new(move |e| {
            let _ = tx.send(e);
        });
        Ok((Api(Arc::new(Rpc::new(Box::new(near), Some(hear), "the connection to reagent was lost"))), rx))
    }

    pub async fn ask(&self, method: &str, path: &str, body: Value) -> Result<Value, String> {
        self.0.call(json!({"method": method, "path": path, "body": body})).await
    }

    pub async fn get(&self, path: &str) -> Result<Value, String> {
        self.ask("GET", path, Value::Null).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Result<Value, String> {
        self.ask("POST", path, body).await
    }

    pub async fn put(&self, path: &str, body: Value) -> Result<Value, String> {
        self.ask("PUT", path, body).await
    }

    /// Until the connection ends.
    pub async fn ended(&self) {
        self.0.ended().await
    }
}
