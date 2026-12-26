//! The tools tasks have, as MCP servers at `/mcp/<name>` (and the hooks at
//! `/mcp/hooks`). Who calls comes with every call (`_meta.subnet/agent`):
//! paths, jobs and terminals are that task's.

pub mod fs;
pub mod git;
pub mod locks;
pub mod misc;
pub mod shell;
pub mod services;
pub mod source;
pub mod triggers;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
pub use reagent_machine::files::more;
use reagent_machine::{FileCall, FileOp, Refused};
use reagent_store::{Project, Task};
use rmcp::RoleServer;
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager};

use crate::app::App;

/// The calling task.
pub async fn caller(app: &App, ctx: &RequestContext<RoleServer>) -> Result<(Task, Project), String> {
    let id = ctx.meta.0.0.get("subnet/agent").and_then(|v| v.as_str()).ok_or("who's calling? (no subnet/agent in the request)")?;
    let t = app.task_of_agent(id).await?;
    let p = app.project_of(&t).await?;
    Ok((t, p))
}

/// Does a file operation where the task's checkout is. Its path is relative
/// to the task's working directory, and inside its places (its working
/// directory, the project, its persistent worktree, the memories, its
/// scratchpad; skills for reading), unless a rule with a matching `target` allows it.
pub async fn file(app: &App, t: &Task, p: &Project, tool: &str, op: FileOp) -> Result<String, String> {
    let m = app.machine(t);
    let mut roots = vec![PathBuf::from(&t.cwd), PathBuf::from(&p.path), m.scratchpad(&t.id).await?];
    let here = t.machine == reagent_store::SERVER;
    // The memories are on the server.
    if here {
        roots.extend([app.project_memory(p).dir, app.global_memory().dir]);
    }
    // Its persistent worktree, also while it works in a worktree of its own.
    if let Some(n) = &t.home
        && let Ok(Some(h)) = app.store.persistent_worktree(&p.slug, &t.machine, n).await
    {
        roots.push(PathBuf::from(h.path));
    }
    let mut call = FileCall { cwd: PathBuf::from(&t.cwd), roots, op };
    let mut done = m.file(call.clone()).await;
    // The skills' folders too, for reading; looked for only when it's in no other place.
    if matches!(done, Err(Refused::Outside(_))) && !call.op.writes() {
        if here {
            call.roots.extend(app.paths.skills.iter().cloned());
        }
        // (Loaded on another machine, the server's are in the scratchpad.)
        call.roots.extend(app.skills_for(&m, Path::new(&t.cwd), p).await?.into_iter().filter(|s| here || matches!(s.source.as_str(), "worktree" | "project")).map(|s| s.dir));
        done = m.file(call.clone()).await;
    }
    let real = match done {
        Ok(out) => return Ok(out),
        Err(Refused::Failed(e)) => return Err(e),
        Err(Refused::Outside(real)) => real,
    };
    let rules = app.store.rules(&p.slug).await.map_err(|e| e.to_string())?;
    let shown = real.display().to_string();
    let d = crate::policy::decide(&rules, crate::policy::Action::Deny, &crate::policy::Call { tool, command: None, target: Some(&shown) });
    let outside = |shown: &str| format!("{shown} is outside the project ({}) and the task's working directory: a rule with a target must allow it", p.path);
    if d.action != crate::policy::Action::Allow || d.rule.is_none_or(|r| r.target.is_none()) {
        return Err(outside(&shown));
    }
    // Only the place the rule allows: a link changed in between is outside again.
    match m.file(FileCall { roots: vec![real], ..call }).await {
        Ok(out) => Ok(out),
        Err(Refused::Failed(e)) => Err(e),
        Err(Refused::Outside(real)) => Err(outside(&real.display().to_string())),
    }
}

/// Only callers with the token.
async fn auth(req: Request, next: Next) -> Response {
    let want = std::env::var(crate::cluster::TOKEN_ENV).unwrap_or_default();
    let got = req.headers().get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or_default();
    if want.is_empty() || got != want {
        return (axum::http::StatusCode::UNAUTHORIZED, "a token is needed").into_response();
    }
    next.run(req).await
}

/// Sessions that live as long as their client: rmcp's default closes one
/// after 5 idle minutes, which ends a call still running in it (a question
/// waiting for the person, a merge, a long command) and leaves the node
/// waiting for an answer that never comes. The node is the only client,
/// on loopback: a connection doesn't silently go away.
pub fn sessions(keep_alive: Option<std::time::Duration>) -> LocalSessionManager {
    let mut m = LocalSessionManager::default();
    m.session_config.keep_alive = keep_alive;
    m
}

fn service<S: rmcp::ServerHandler + Clone + Send + Sync + 'static>(s: S) -> StreamableHttpService<S, LocalSessionManager> {
    StreamableHttpService::new(move || Ok(s.clone()), sessions(None).into(), StreamableHttpServerConfig::default())
}

/// Every server, behind the token.
pub fn router(app: Arc<App>) -> axum::Router {
    axum::Router::new()
        .nest_service("/mcp/fs", service(fs::FsTools(app.clone())))
        .nest_service("/mcp/shell", service(shell::ShellTools(app.clone())))
        .nest_service("/mcp/pty", service(shell::PtyTools(app.clone())))
        .nest_service("/mcp/git", service(git::GitTools(app.clone())))
        .nest_service("/mcp/memory", service(misc::MemoryTools(app.clone())))
        .nest_service("/mcp/skills", service(misc::SkillTools(app.clone())))
        .nest_service("/mcp/tasks", service(misc::TaskTools(app.clone())))
        .nest_service("/mcp/ask", service(misc::AskTools(app.clone())))
        .nest_service("/mcp/todo", service(misc::TodoTools(app.clone())))
        .nest_service("/mcp/wm", service(misc::WorkingMemoryTools(app.clone())))
        .nest_service("/mcp/locks", service(locks::LockTools(app.clone())))
        .nest_service("/mcp/secrets", service(misc::SecretTools(app.clone())))
        .nest_service("/mcp/triggers", service(triggers::TriggerTools(app.clone())))
        .nest_service("/mcp/services", service(services::ServiceTools(app.clone())))
        .nest_service("/mcp/source", service(source::SourceTools(app.clone())))
        .nest_service("/mcp/hooks", service(crate::hooks::HookTools(app)))
        .layer(axum::middleware::from_fn(auth))
}

#[cfg(test)]
mod tests {
    #[test]
    fn sessions_dont_end_under_a_running_call() {
        assert_eq!(super::sessions(None).session_config.keep_alive, None);
        // rmcp's default would: the reason this exists.
        assert!(rmcp::transport::streamable_http_server::session::local::LocalSessionManager::default().session_config.keep_alive.is_some());
    }
}
