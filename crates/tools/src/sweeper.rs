//! The sweeper: a task in no project of the person's (reagent's hidden
//! system project `_reagent`) that runs on the person's schedule, looks
//! through old tasks that never finished cleanly (waiting, failed, paused,
//! queued, or done with work left in their worktree), cancels the ones a
//! newer task superseded or that no longer serve a purpose
//! (`tasks.task_cancel`), and proposes the rest to the person: resume them
//! (with a message) or drop their worktree. The person ticks items in the
//! proposal and they're applied.

use std::path::Path;

use reagent_store::{Project, Task};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app::{App, StartTask};

/// The hidden project the sweeper runs in (`_` is never a project id the person can pick).
pub const PROJECT: &str = "_reagent";
pub const ORIGIN: &str = "sweeper";
const SETTINGS: &str = "sweeper";
const NEXT: &str = "sweeper_next";
const LAST: &str = "sweeper_last";
// ponytail: a cap keeps the first message bounded; the oldest beyond it wait for the next sweep.
const MAX_CANDIDATES: usize = 40;

/// What the person sets (the settings page, `PUT /api/sweeper`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Settings {
    #[serde(default)]
    pub enabled: bool,
    /// A five-field cron expression.
    #[serde(default = "weekly")]
    pub expr: String,
    #[serde(default = "utc")]
    pub tz: String,
    /// A task counts as old after this many days without a change.
    #[serde(default = "three")]
    pub older_than_days: f64,
    /// A profile from reagent.hcl (none: the default).
    #[serde(default)]
    pub profile: Option<String>,
    /// Added to the sweeper's instructions.
    #[serde(default)]
    pub prompt: String,
}

fn weekly() -> String {
    "0 9 * * 1".into()
}
fn utc() -> String {
    "UTC".into()
}
fn three() -> f64 {
    3.0
}

impl Default for Settings {
    fn default() -> Self {
        Settings { enabled: false, expr: weekly(), tz: utc(), older_than_days: three(), profile: None, prompt: String::new() }
    }
}

impl Settings {
    fn older_than(&self) -> i64 {
        (self.older_than_days * 86_400.0) as i64
    }
}

pub async fn settings(app: &App) -> Settings {
    match app.store.setting(SETTINGS).await {
        Ok(Some(s)) => serde_json::from_str(&s).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "the sweeper's settings can't be read: the defaults (off)");
            Settings::default()
        }),
        _ => Settings::default(),
    }
}

async fn stamp(app: &App, key: &str) -> Option<i64> {
    app.store.setting(key).await.ok().flatten().and_then(|v| v.parse().ok())
}

/// The settings with when it runs next and last, and its last sweep.
pub async fn status(app: &App) -> Value {
    let last_task = app.store.tasks(Some(PROJECT), None, false, 1).await.unwrap_or_default().into_iter().next();
    serde_json::json!({"settings": settings(app).await, "next_run": stamp(app, NEXT).await, "last_run": stamp(app, LAST).await, "last_task": last_task.map(|t| serde_json::json!({"id": t.id, "state": t.state, "created": t.created}))})
}

/// Checks and keeps the settings; the next run follows from them.
pub async fn set(app: &App, s: Settings) -> Result<(), String> {
    let next = crate::cron::next_run(&s.expr, &s.tz, chrono::Utc::now().timestamp())?;
    if !s.older_than_days.is_finite() || s.older_than_days <= 0.0 {
        return Err("older_than_days: more than 0".into());
    }
    if let Some(p) = &s.profile {
        app.config.profile(Some(p))?;
    }
    let db = |e: sqlx::Error| e.to_string();
    app.store.set_setting(SETTINGS, &serde_json::to_string(&s).map_err(|e| e.to_string())?).await.map_err(db)?;
    app.store.set_setting(NEXT, &if s.enabled { next.to_string() } else { String::new() }).await.map_err(db)?;
    Ok(())
}

/// The hidden project, made the first time (its folder: `<data>/sweeper`).
pub async fn project(app: &App) -> Result<Project, String> {
    if let Some(p) = app.store.project(PROJECT).await.map_err(|e| e.to_string())? {
        return Ok(p);
    }
    let dir = app.paths.data.join("sweeper");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = std::fs::canonicalize(&dir).map_err(|e| e.to_string())?.display().to_string();
    let mut p = Project::new(PROJECT, "reagent", &path);
    // Its task's tools are allowed by the policy hook (`may`); nothing else.
    p.default_action = "deny".into();
    p.devshell = "off".into();
    app.store.put_project(&p).await.map_err(|e| e.to_string())?;
    Ok(p)
}

/// The tools a sweeper task may use: it reads tasks, cancels, asks, plans.
pub fn may(tool: &str) -> bool {
    matches!(tool, "tasks.task_list" | "tasks.search_history" | "tasks.task_cancel" | "tasks.task_title" | "ask.ask" | "memory.memory_read" | "memory.memory_search" | "skills.skill_list" | "skills.skill_load") || tool.starts_with("todo.") || tool.starts_with("wm.")
}

/// A task the sweeper looks at: why it's left over.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub task: Task,
    /// What it waits for, its failure, or the work left in its worktree.
    pub why: String,
}

/// What's left in a finished task's own worktree, if anything.
fn leftover(t: &Task) -> Option<String> {
    let w = &t.worktree.as_ref()?.0;
    let dir = Path::new(&w.path);
    if !dir.is_dir() {
        return None;
    }
    let changed = crate::git::git(dir, &["status", "--porcelain"]).ok()?.lines().count();
    let ahead = crate::git::ahead(dir, &w.base).ok()?;
    (changed + ahead > 0).then(|| format!("its worktree {} ({}) has {changed} uncommitted file(s) and {ahead} commit(s) not in {}", w.path, w.branch, w.base))
}

/// Whether the sweeper considers it at all: a top-level task of a project
/// of the person's, not a sweep, unchanged for `older_than` seconds.
fn in_scope(t: &Task, now: i64, older_than: i64) -> bool {
    t.parent.is_none() && t.project != PROJECT && t.origin != ORIGIN && now - t.updated >= older_than
}

/// The old tasks left over, oldest change first.
pub async fn candidates(app: &App, now: i64, older_than: i64) -> Vec<Candidate> {
    let all = app.store.tasks(None, None, false, 5000).await.unwrap_or_default();
    let mut out = vec![];
    for t in all.into_iter().filter(|t| in_scope(t, now, older_than)) {
        let why = match t.state.as_str() {
            "waiting" => format!("waiting for {}", t.wait.as_ref().and_then(|w| w.0["kind"].as_str().map(str::to_string)).unwrap_or_else(|| "something".into())),
            "failed" | "paused" | "queued" => t.state.clone(),
            "done" | "cancelled" => {
                let t2 = t.clone();
                match tokio::task::spawn_blocking(move || leftover(&t2)).await.ok().flatten() {
                    Some(l) => format!("{}, but {l}", t.state),
                    None => continue,
                }
            }
            _ => continue,
        };
        out.push(Candidate { task: t, why });
    }
    out.sort_by_key(|c| c.task.updated);
    out.truncate(MAX_CANDIDATES);
    out
}

fn cut(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n).collect::<String>()) }
}

fn date(t: i64) -> String {
    chrono::DateTime::from_timestamp(t, 0).map(|d| d.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

/// The sweeper's prompt: its instructions, the candidates, and the newer tasks of their projects.
pub fn task_prompt(cands: &[Candidate], newer: &[Task], extra: &str) -> String {
    let mut list = String::new();
    for c in cands {
        let t = &c.task;
        let question = t.wait.as_ref().and_then(|w| w.0["question"].as_str().map(|q| format!("\n  question: {}", cut(q, 300)))).unwrap_or_default();
        list += &format!(
            "- {} \"{}\" in {} [{}], started {}, last change {}\n  why it's here: {}{question}\n  prompt: {}\n  last report: {}\n",
            t.id,
            t.name(),
            t.project,
            t.state,
            date(t.created),
            date(t.updated),
            c.why,
            cut(&t.prompt, 400),
            t.report.as_deref().map(|r| cut(r, 400)).unwrap_or_else(|| "none".into())
        );
    }
    let newer: String = newer.iter().map(|t| format!("- {} \"{}\" in {} [{}], started {}\n", t.id, t.name(), t.project, t.state, date(t.created))).collect();
    let extra = if extra.trim().is_empty() { String::new() } else { format!("\n\nThe person adds:\n\n{}", extra.trim()) };
    format!(
        "You are reagent's sweeper. Below are old tasks that never finished cleanly. Go through each one and decide what it still is:\n\n\
         1. **Superseded**: a newer task (below, or found with tasks.task_list(project: \"all\", all: true)) does or did the same work. Cancel it with tasks.task_cancel(task, why, superseded_by).\n\
         2. **No longer useful**: its work was done some other way, its question no longer matters, or its goal is moot. Cancel it with tasks.task_cancel(task, why).\n\
         3. **Still worth running**: propose it to the person (below). Don't resume anything yourself.\n\n\
         Read before you judge: tasks.search_history(pattern, task) searches a task's whole conversation, and tasks.search_history(pattern, project) searches every task of a project. When you can't tell, propose it rather than cancelling it. A cancelled task's worktree stays. When its work isn't worth keeping, propose `drop_worktree`.\n\n\
         End with a short report: what you cancelled and why (a line each), then a note and the proposal as a ```json block, the last in your answer:\n\
         {{\"note\": \"…\", \"items\": [\n\
           {{\"type\": \"resume\", \"task\": \"<id>\", \"message\": \"what to tell it so it can go on\", \"why\": \"…\"}},\n\
           {{\"type\": \"drop_worktree\", \"task\": \"<id>\", \"why\": \"…\"}}\n\
         ]}}\n\
         How `resume` works: a paused task is resumed, a failed one retried, a queued one started, a done one goes on with the message, and a task waiting for its question gets the message as the answer (so write it as an answer). The message may be empty except for a done task. A task waiting for an approval, a merge, its budget or a lock can't be resumed from here: name it in the note for the person to open. Items always a list, even an empty one.\n\n\
         # The old tasks\n\n{list}\n# Newer tasks in their projects\n\n{}{extra}",
        if newer.is_empty() { "none\n".into() } else { newer }
    )
}

/// Starts a sweep now (refused while one goes on).
pub async fn run(app: &App) -> Result<Task, String> {
    let s = settings(app).await;
    let p = project(app).await?;
    if !app.store.tasks(Some(&p.slug), None, true, 1).await.map_err(|e| e.to_string())?.is_empty() {
        return Err("a sweep is going on already".into());
    }
    let now = chrono::Utc::now().timestamp();
    let cands = candidates(app, now, s.older_than()).await;
    if cands.is_empty() {
        return Err(format!("nothing to sweep: no task older than {} day(s) is left waiting, failed, paused, queued or with work in its worktree", s.older_than_days));
    }
    let oldest = cands.iter().map(|c| c.task.created).min().unwrap_or(now);
    let projects: Vec<&str> = cands.iter().map(|c| c.task.project.as_str()).collect();
    let newer: Vec<Task> = app.store.tasks(None, None, false, 5000).await.unwrap_or_default().into_iter().filter(|t| t.parent.is_none() && t.created >= oldest && projects.contains(&t.project.as_str()) && !cands.iter().any(|c| c.task.id == t.id)).take(60).collect();
    app.start_task(StartTask { project: p.slug, title: format!("Sweep: {} old task(s)", cands.len()), prompt: task_prompt(&cands, &newer, &s.prompt), origin: Some(ORIGIN.into()), profile: s.profile, ..Default::default() }).await
}

/// One look at the schedule (from the cron loop).
pub async fn tick(app: &App, now: i64) {
    let Some(next) = stamp(app, NEXT).await else { return };
    if next > now {
        return;
    }
    let s = settings(app).await;
    if !s.enabled {
        return;
    }
    match run(app).await {
        Ok(t) => tracing::info!(task = %t.id, "sweep started"),
        Err(e) => tracing::info!("sweep not started: {e}"),
    }
    let _ = app.store.set_setting(LAST, &now.to_string()).await;
    let next = crate::cron::next_run(&s.expr, &s.tz, now).map(|n| n.to_string()).unwrap_or_default();
    let _ = app.store.set_setting(NEXT, &next).await;
}

/// Cancels a task for the sweeper `by`: only an old, left-over one; its report says why.
pub async fn cancel(app: &App, by: &Task, id: &str, why: &str, superseded_by: Option<&str>) -> Result<String, String> {
    if by.origin != ORIGIN {
        return Err("only the sweeper cancels tasks this way".into());
    }
    if why.trim().is_empty() {
        return Err("why: say in a line why it goes (the person reads it)".into());
    }
    let t = app.task(id).await?;
    let s = settings(app).await;
    if !in_scope(&t, chrono::Utc::now().timestamp(), s.older_than()) {
        return Err(format!("{} isn't an old top-level task of a project: not yours to cancel", t.name()));
    }
    if !matches!(t.state.as_str(), "waiting" | "failed" | "paused" | "queued") {
        return Err(format!("{} is {}: nothing to cancel (propose drop_worktree for work left in its worktree)", t.name(), t.state));
    }
    let by_line = match superseded_by {
        Some(s) => {
            let n = app.task(s).await.map_err(|_| format!("superseded_by: no task {s:?}"))?;
            format!(" Superseded by {} ({}).", n.name(), n.id)
        }
        None => String::new(),
    };
    app.cancel(&t.id).await?;
    app.store.set_report(&t.id, &format!("Cancelled by the sweeper ({}): {}{by_line}", by.id, why.trim())).await.map_err(|e| e.to_string())?;
    app.task_changed(&t.id).await;
    tracing::info!(task = %t.id, sweeper = %by.id, "cancelled by the sweeper");
    Ok(format!("cancelled {} ({}); its worktree, if any, stays", t.name(), t.id))
}

/// One thing the sweeper proposes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Item {
    /// Let it go on, with a message (the answer, for a question).
    Resume {
        task: String,
        #[serde(default)]
        message: String,
        #[serde(default)]
        why: String,
    },
    /// Remove its worktree and branch, work and all.
    DropWorktree {
        task: String,
        #[serde(default)]
        why: String,
    },
}

/// A sweep's proposal.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub items: Vec<Item>,
    /// The report without the proposal's block.
    #[serde(default, skip_deserializing)]
    pub report: String,
}

/// The proposal in a sweep's report (items that aren't one are left out).
pub fn parse_report(report: &str) -> Option<Proposal> {
    let ((note, items), rest) = crate::design::last_block(report, crate::design::shape)?;
    Some(Proposal { note, items: items.into_iter().filter_map(|i| serde_json::from_value(i).ok()).collect(), report: rest })
}

/// A sweep's proposal, once it has one.
pub async fn proposal(app: &App, id: &str) -> Result<Option<Proposal>, String> {
    let t = app.task(id).await?;
    if t.origin != ORIGIN {
        return Err(format!("{} isn't a sweep", t.name()));
    }
    Ok(t.report.as_deref().and_then(parse_report))
}

/// Does what the person ticked; a line (or why not) each.
pub async fn apply(app: &App, items: &[Item]) -> Vec<Result<String, String>> {
    let mut out = vec![];
    for i in items {
        out.push(match i {
            Item::Resume { task, message, .. } => resume(app, task, message).await,
            Item::DropWorktree { task, .. } => drop_worktree(app, task).await,
        });
    }
    out
}

async fn resume(app: &App, id: &str, message: &str) -> Result<String, String> {
    let t = app.task(id).await?;
    let message = message.trim();
    let say = async || if message.is_empty() { Ok(()) } else { app.person_message(id, message).await };
    let done = match (t.state.as_str(), t.wait.as_ref().and_then(|w| w.0["kind"].as_str())) {
        ("waiting", Some("question")) => {
            if message.is_empty() {
                return Err(format!("{} waits for an answer: write it as the message", t.name()));
            }
            app.answer(id, message).await?;
            "answered"
        }
        ("waiting", k) => return Err(format!("{} waits for {}: decide on its page", t.name(), k.unwrap_or("something"))),
        ("paused", _) => {
            say().await?;
            app.resume(id).await?;
            "resumed"
        }
        ("failed", _) => {
            app.retry(id).await?;
            say().await?;
            "retried"
        }
        ("queued", _) => {
            say().await?;
            app.start_now(id).await?;
            "started"
        }
        ("done", _) => {
            if message.is_empty() {
                return Err(format!("{} is done: it goes on only with a message", t.name()));
            }
            say().await?;
            "messaged"
        }
        (s, _) => return Err(format!("{} is {s}: it can't be resumed", t.name())),
    };
    Ok(format!("{} {done}", t.name()))
}

async fn drop_worktree(app: &App, id: &str) -> Result<String, String> {
    let t = app.task(id).await?;
    if t.is_active() {
        return Err(format!("{} is {}: only a finished task's worktree is dropped here", t.name(), t.state));
    }
    let w = t.worktree.as_ref().map(|w| w.0.clone()).ok_or_else(|| format!("{} has no worktree", t.name()))?;
    let p = app.project(&t.project).await?;
    let repo = crate::git::top(Path::new(&p.path))?;
    let (path, branch, base) = (w.path.clone(), w.branch.clone(), w.base.clone());
    tokio::task::spawn_blocking(move || crate::git::remove(&repo, Path::new(&path), &branch, &base, true)).await.map_err(|e| e.to_string())??;
    let back = match &t.home {
        Some(n) => app.worktrees().get(&p.slug, n).await.map(|h| h.path).unwrap_or_else(|_| p.path.clone()),
        None => p.path.clone(),
    };
    app.store.set_cwd(&t.id, &back, None).await.map_err(|e| e.to_string())?;
    app.task_changed(&t.id).await;
    Ok(format!("removed {}'s worktree {} and its branch {}", t.name(), w.path, w.branch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sweeps_proposal_is_read() {
        let r = "Cancelled two.\n```json\n{\"note\": \"n\", \"items\": [\
            {\"type\": \"resume\", \"task\": \"a\", \"message\": \"go on\", \"why\": \"w\"},\
            {\"type\": \"nonsense\"},\
            {\"type\": \"drop_worktree\", \"task\": \"b\"}]}\n```\n";
        let p = parse_report(r).unwrap();
        assert_eq!(p.items, vec![Item::Resume { task: "a".into(), message: "go on".into(), why: "w".into() }, Item::DropWorktree { task: "b".into(), why: String::new() }]);
        assert_eq!((p.note.as_str(), p.report.as_str()), ("n", "Cancelled two."));
        assert!(parse_report("no block").is_none());
    }

    #[test]
    fn its_tools_and_settings() {
        assert!(may("tasks.task_cancel") && may("ask.ask") && may("todo.todo_add"));
        assert!(!may("fs.write") && !may("shell.exec") && !may("tasks.task_spawn") && !may("tasks.task_message"));
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!((s.enabled, s.expr.as_str(), s.older_than()), (false, "0 9 * * 1", 3 * 86_400));
    }
}
