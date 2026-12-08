//! Signing in to an added MCP server with OAuth: discovery, client
//! registration and PKCE by rmcp; the person's browser goes to the
//! server's authorization page and comes back to `/oauth/callback`. The
//! tokens land in the server's credentials file, which the node reads and
//! refreshes (subnet's `oauth = { store }`).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rmcp::transport::auth::{AuthorizationManager, AuthorizationRequest, AuthorizationSession};
use subnet::node::mcp::FileCredentialStore;

use crate::app::App;

/// How long the person has to finish signing in.
const PENDING_FOR: Duration = Duration::from_secs(15 * 60);

/// Sign-ins under way, by their `state`.
#[derive(Default)]
pub struct SignIns(Mutex<HashMap<String, (String, AuthorizationSession, Instant)>>);

impl App {
    /// Starts signing in to the added server `name`; `redirect_uri` is
    /// reagent's `/oauth/callback` as the person's browser reaches it. The
    /// URL of the server's authorization page.
    pub async fn oauth_start(&self, name: &str, redirect_uri: &str) -> Result<String, String> {
        let m = self.store.mcp_servers().await.map_err(|e| e.to_string())?.into_iter().find(|m| m.name == name).ok_or_else(|| format!("no server called {name:?}"))?;
        let (Some(url), Some(o)) = (&m.url, &m.oauth) else {
            return Err(format!("{name} doesn't sign in with OAuth"));
        };
        let o = &o.0;
        let mut am = AuthorizationManager::new(url.as_str()).await.map_err(|e| format!("oauth: {e}"))?;
        am.set_credential_store(FileCredentialStore(crate::cluster::oauth_store(&self.paths.data, name)));
        let found = am.resolve_metadata().await.map_err(|e| format!("finding {name}'s authorization server: {e}"))?;
        am.set_metadata(found.metadata);
        let mut req = AuthorizationRequest::new(redirect_uri).with_client_name("reagent");
        if !o.scopes.is_empty() {
            req = req.with_scopes(o.scopes.iter().cloned());
        }
        if let Some(id) = &o.client_id {
            req = req.with_preregistered_client(id.clone());
        }
        if let Some(env) = &o.client_secret_env {
            req = req.with_client_secret(std::env::var(env).map_err(|e| format!("env {env}: {e}"))?);
        }
        let session = AuthorizationSession::new(am, req).await.map_err(|(_, e)| format!("oauth: {e}"))?;
        let auth_url = session.get_authorization_url().to_string();
        let state = reqwest::Url::parse(&auth_url)
            .ok()
            .and_then(|u| u.query_pairs().find(|(k, _)| k == "state").map(|(_, v)| v.into_owned()))
            .ok_or("oauth: the authorization URL has no state")?;
        let mut pending = self.sign_ins.0.lock().unwrap();
        pending.retain(|_, (_, _, at)| at.elapsed() < PENDING_FOR);
        pending.insert(state, (name.to_string(), session, Instant::now()));
        Ok(auth_url)
    }

    /// Drops a sign-in that went wrong.
    pub fn sign_ins_forget(&self, state: &str) {
        self.sign_ins.0.lock().unwrap().remove(state);
    }

    /// Finishes a sign-in (the browser came back with `code` for `state`):
    /// the tokens are kept and the server started. The server's name.
    pub async fn oauth_finish(&self, state: &str, code: &str, issuer: Option<&str>) -> Result<String, String> {
        let (name, session, at) = self.sign_ins.0.lock().unwrap().remove(state).ok_or("no sign-in under way for this (restarted, or done already): sign in again")?;
        if at.elapsed() > PENDING_FOR {
            return Err(format!("signing in to {name} took too long: sign in again"));
        }
        session.handle_callback_with_issuer(code, state, issuer).await.map_err(|e| format!("signing in to {name}: {e}"))?;
        tracing::info!(mcp = %name, "signed in with OAuth");
        // The node tries it again (the cluster didn't change), then it joins the tasks' mixtures.
        let hub = self.hub()?.clone();
        hub.retry_mcps().await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        while !hub.list_nodes().await.iter().all(|n| n.configured) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.apply_cluster().await?;
        Ok(name)
    }
}
