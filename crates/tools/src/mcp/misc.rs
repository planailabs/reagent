//! Memory, skills, tasks (subtasks, other tasks' histories, cron) and asking.

use std::path::Path;
use std::sync::Arc;

use reagent_store::{Budget, Cron, CronOptions};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::service::RequestContext;
use rmcp::{RoleServer, schemars, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::types::Json;

use super::{caller, more};
use crate::app::{App, StartTask};
use crate::edit::Edit;
use crate::memory::Memory;

#[derive(Clone)]
pub struct MemoryTools(pub Arc<App>);
#[derive(Clone)]
pub struct SkillTools(pub Arc<App>);
#[derive(Clone)]
pub struct TaskTools(pub Arc<App>);
#[derive(Clone)]
pub struct AskTools(pub Arc<App>);
#[derive(Clone)]
pub struct TodoTools(pub Arc<App>);
#[derive(Clone)]
pub struct SecretTools(pub Arc<App>);
#[derive(Clone)]
pub struct WorkingMemoryTools(pub Arc<App>);

#[derive(Deserialize, schemars::JsonSchema)]
pub struct WmSet {
    /// The slot's name (overwrites what's there).
    pub key: String,
    /// Any JSON: a string, a number, a list, an object.
    pub value: Value,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct WmKey {
    pub key: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Design {
    /// What the work should achieve, roughly, and what you know that matters.
    pub goal: String,
    /// Another project (default: this one).
    pub project: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct SecretName {
    pub name: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct SecretSet {
    /// An environment variable's name (letters, digits, _).
    pub name: String,
    pub value: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct TodoAdd {
    /// The items, in order (each a short line).
    pub items: Vec<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct TodoUpdate {
    pub id: i64,
    /// pending, in_progress, done or cancelled.
    pub status: Option<String>,
    /// A new text for it.
    pub text: Option<String>,
}

/// A todo list as text: `[ ] 1 …`, `[~]` in progress, `[x]` done, `[-]` cancelled.
pub fn todo_text(todos: &[reagent_store::Todo]) -> String {
    if todos.is_empty() {
        return "(the list is empty)".into();
    }
    let open = todos.iter().filter(|t| t.status == "pending" || t.status == "in_progress").count();
    let lines: Vec<String> = todos
        .iter()
        .map(|t| {
            let mark = match t.status.as_str() {
                "in_progress" => "[~]",
                "done" => "[x]",
                "cancelled" => "[-]",
                _ => "[ ]",
            };
            format!("{mark} {} {}", t.id, t.text)
        })
        .collect();
    format!("{}\n({open} open of {})", lines.join("\n"), todos.len())
}

#[derive(Deserialize, schemars::JsonSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// What holds for all projects.
    Global,
    /// This project's.
    Project,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct MemRead {
    pub scope: Scope,
    /// A file (topics/build.md); none: the index.
    pub file: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct MemWrite {
    pub scope: Scope,
    /// topics/<name>.md, folders/<path>.md, or any .md path.
    pub file: String,
    pub text: String,
    /// One line saying what's in it, for the index.
    pub about: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct MemEdit {
    pub scope: Scope,
    pub file: String,
    /// A new index line for it (default: it keeps its own).
    pub about: Option<String>,
    #[serde(flatten)]
    pub edit: Edit,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct MemSearch {
    /// A regex (case-insensitive).
    pub pattern: String,
    /// Default: both.
    pub scope: Option<Scope>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct MemFile {
    pub scope: Scope,
    pub file: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct SkillName {
    pub name: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct TemplateList {
    /// Another project (default: this one).
    pub project: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Title {
    pub title: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Spawn {
    /// A few words (default: it names itself, or the template's).
    #[serde(default)]
    pub title: String,
    /// What it should do: everything it needs to know (it doesn't see your conversation). With a template: its rendered prompt unless given.
    #[serde(default)]
    pub prompt: String,
    /// A prompt template to start from (template_list shows them): the prompt, title, skills, limits it gives.
    pub template: Option<String>,
    /// The template's field values.
    #[serde(default)]
    pub values: serde_json::Map<String, Value>,
    /// Another project (by id; default: this one).
    pub project: Option<String>,
    pub profile: Option<String>,
    /// Skills loaded into its first message.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Limits: {tokens?, cost?, minutes?}. Tokens count all it reads and writes, every turn: its first turn alone reads its whole context (some 50k), so a few thousand stop it at once; cost or minutes say better what you mean. Over one it pauses and you hear it (task_raise_budget).
    pub budget: Option<Value>,
    /// What kind of helper: explore (find and read, changes nothing), review (check a change, runs tests, fixes nothing), code (make a change with its tests), research (the web, with sources), or one of reagent.hcl's; default: by origin.
    pub kind: Option<String>,
    /// A persistent worktree of its project to work in (default: yours, in this project; "": the project folder).
    pub worktree: Option<String>,
    /// The machine it works on, one its project has a checkout on (default: yours). Another than yours: the person is asked first.
    pub machine: Option<String>,
    /// Locks it takes when it starts (`deploy`, `db:shared`, `global:staging`): your task tree's, so what you hold it has already.
    #[serde(default)]
    pub locks: Vec<String>,
    /// When one is busy: wait (it's queued until free), skip (not started) or fail (default: the project's).
    pub on_busy: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct TaskList {
    /// A project (default: this one); "all" for every project.
    pub project: Option<String>,
    /// Finished ones too.
    #[serde(default)]
    pub all: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct RaiseBudget {
    /// One of your subtasks.
    pub task: String,
    /// Added to its budget.
    pub tokens: Option<u64>,
    pub cost: Option<f64>,
    pub minutes: Option<u64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct TaskMessage {
    pub task: String,
    pub text: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct TaskCancel {
    pub task: String,
    /// Why it goes, in a line (its report says so; the person reads it).
    pub why: String,
    /// The newer task that does its work, if one does.
    #[serde(default)]
    pub superseded_by: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct TaskWait {
    pub task: String,
    /// Seconds (default 600, at most 3600).
    pub timeout: Option<u64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Search {
    /// A regex (case-insensitive).
    pub pattern: String,
    /// One task (all of it, paged); none: every task of the project, a few hits each.
    pub task: Option<String>,
    /// A project (default: this one); "all" for every project.
    pub project: Option<String>,
    pub page: Option<u32>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct CronAdd {
    /// Five fields: minute hour day month weekday (`0 3 * * *`, `*/30 * * * 1-5`).
    pub expr: String,
    pub title: String,
    pub prompt: String,
    /// A time zone (default UTC), like Europe/Vienna.
    pub tz: Option<String>,
    /// While the last run goes: skip (default), queue or parallel.
    pub overlap: Option<String>,
    pub profile: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    /// Locks its tasks take when they start (`deploy`, `db:shared`, `global:staging`), held until they end.
    #[serde(default)]
    pub locks: Vec<String>,
    /// When one is busy: wait, skip or fail (default: the project's).
    pub on_busy: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Escalate {
    /// Why: what you're stuck on (the person sees it).
    pub why: String,
    /// A profile (default: your kind's escalation profile).
    pub profile: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct CronId {
    pub id: i64,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Ask {
    /// What you need to know, with what the person needs to decide.
    pub question: String,
    /// Answers to choose from (they can still write their own).
    #[serde(default)]
    pub options: Vec<String>,
}

async fn memory(app: &App, ctx: &RequestContext<RoleServer>, scope: Scope) -> Result<Memory, String> {
    let (_, p) = caller(app, ctx).await?;
    Ok(match scope {
        Scope::Global => app.global_memory(),
        Scope::Project => app.project_memory(&p),
    })
}

fn regex(p: &str) -> Result<regex::Regex, String> {
    regex::RegexBuilder::new(p).case_insensitive(true).size_limit(1 << 20).build().map_err(|e| format!("bad pattern: {e}"))
}

#[tool_router(server_handler)]
impl MemoryTools {
    #[tool(description = "Read a memory's index, or one of its files.")]
    async fn memory_read(&self, Parameters(a): Parameters<MemRead>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let m = memory(&self.0, &ctx, a.scope).await?;
        match a.file {
            Some(f) => m.read(&f),
            None => Ok(m.index()),
        }
    }

    #[tool(description = "Write a memory file (made or replaced), with a one-line `about` for the index.")]
    async fn memory_write(&self, Parameters(a): Parameters<MemWrite>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        memory(&self.0, &ctx, a.scope).await?.write(&a.file, &a.text, &a.about)
    }

    #[tool(description = "Change part of a memory file: replace (old → new), append, insert, delete (as fs.edit).")]
    async fn memory_edit(&self, Parameters(a): Parameters<MemEdit>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        memory(&self.0, &ctx, a.scope).await?.edit(&a.file, &a.edit, a.about.as_deref())
    }

    #[tool(description = "Search the memories' files for a regex: file, line, text.")]
    async fn memory_search(&self, Parameters(a): Parameters<MemSearch>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let re = regex(&a.pattern)?;
        let mut hits = vec![];
        for s in [Scope::Project, Scope::Global] {
            if a.scope.is_none_or(|x| x == s) {
                let name = if s == Scope::Global { "global" } else { "project" };
                for mut h in memory(&self.0, &ctx, s).await?.search(&re) {
                    h["scope"] = json!(name);
                    hits.push(h);
                }
            }
        }
        if hits.is_empty() {
            return Ok(format!("nothing matches {:?}", a.pattern));
        }
        Ok(hits.iter().map(|h| format!("{} {}:{}: {}", h["scope"].as_str().unwrap_or(""), h["file"].as_str().unwrap_or(""), h["line"], h["text"].as_str().unwrap_or(""))).collect::<Vec<_>>().join("\n"))
    }

    #[tool(description = "Remove a memory file (and its index line).")]
    async fn memory_remove(&self, Parameters(a): Parameters<MemFile>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        memory(&self.0, &ctx, a.scope).await?.remove(&a.file)
    }
}

#[tool_router(server_handler)]
impl SkillTools {
    #[tool(description = "The skills you have: name, description, where it's from.")]
    async fn skill_list(&self, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, p) = caller(&self.0, &ctx).await?;
        let s = self.0.skills_for(&self.0.machine(&t), Path::new(&t.cwd), &p).await?;
        Ok(if s.is_empty() { "no skills (they live in .agents/skills/<name>/SKILL.md)".into() } else { s.iter().map(|s| format!("{} ({}) — {}", s.name, s.source, s.description)).collect::<Vec<_>>().join("\n") })
    }

    #[tool(description = "Load a skill: its instructions, its folder and the files in it (read them with fs.read, run its scripts with shell.exec).")]
    async fn skill_load(&self, Parameters(a): Parameters<SkillName>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, p) = caller(&self.0, &ctx).await?;
        let skills = self.0.skills_for(&self.0.machine(&t), Path::new(&t.cwd), &p).await?;
        let s = skills.iter().find(|s| s.name == a.name).ok_or_else(|| format!("no skill {:?} (skills.skill_list lists them)", a.name))?;
        let (body, files, dir) = self.0.load_skill(&t, s).await?;
        Ok(format!("# Skill {} (in {})\n\n{body}{}", s.name, dir.display(), if files.is_empty() { String::new() } else { format!("\n\nFiles: {}", files.join(", ")) }))
    }
}

fn task_line(t: &reagent_store::Task) -> String {
    format!("{}  {}  [{}]  {}{}", &t.id, t.title, t.state, t.project, t.parent.as_deref().map(|p| format!("  (subtask of {})", &p[..8.min(p.len())])).unwrap_or_default())
}

#[tool_router(server_handler)]
impl TaskTools {
    #[tool(description = "Have reagent's designer work out a subtask's work with the person before you start it: a design task reads the project, asks the person what it can't find out, and reports a proposal (tasks, cron entries, triggers, repo skills, each with a clear prompt). Its report comes to you as a message; start what fits with task_spawn, cron_add, trigger_add. Worth it when the work is big, unclear, or the person's to shape.")]
    async fn prompt_design(&self, Parameters(a): Parameters<Design>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, p) = caller(&self.0, &ctx).await?;
        let d = self.0.start_design_task(a.project.as_deref().unwrap_or(&p.slug), "subtask", &a.goal, Some(&t)).await?;
        Ok(format!("design task {} started ({}); its proposal comes to you as a message when it's done", d.id, d.title))
    }

    #[tool(description = "Name this task: a few words saying what it's about (shown in the task list and notifications). A task started without a title does this first; rename it when its work turns out to be something else.")]
    async fn task_title(&self, Parameters(a): Parameters<Title>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, _) = caller(&self.0, &ctx).await?;
        self.0.set_title(&t.id, &a.title).await?;
        Ok(format!("this task is called \"{}\" now", a.title.trim()))
    }

    #[tool(description = "Prompt templates this project's tasks start from (or another project's): each one's name, what it's for, its fields (a form to fill: task_spawn's values) or none (its prompt is a starting point), and what it sets (title, skills, limits, profile, kind).")]
    async fn template_list(&self, Parameters(a): Parameters<TemplateList>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (_, p) = caller(&self.0, &ctx).await?;
        let list = self.0.templates(Some(a.project.as_deref().unwrap_or(&p.slug))).await?;
        Ok(serde_json::to_string_pretty(&crate::templates::summaries(&list)).unwrap_or_default())
    }

    #[tool(description = "Start a subtask: another task working on its own (in this project, or another: project = its slug; it works there under that project's rules), of a kind: explore (find and read code, answers with file:line), review (check a change, runs tests), code (make a change completely), research (look things up on the web). Its report comes to you as a message when it ends; start several to work in parallel, tasks.task_wait waits for one.")]
    async fn task_spawn(&self, Parameters(a): Parameters<Spawn>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, p) = caller(&self.0, &ctx).await?;
        let budget: Option<Budget> = a.budget.map(serde_json::from_value).transpose().map_err(|e| format!("budget: {e}"))?;
        let sub = self
            .0
            .start_task(StartTask {
                project: a.project.unwrap_or(p.slug),
                title: a.title,
                prompt: a.prompt,
                profile: a.profile,
                budget,
                skills: a.skills,
                parent: Some(t.id.clone()),
                origin: Some(format!("task:{}", t.id)),
                kind: a.kind,
                template: a.template,
                values: a.values,
                unlimited: vec![],
                worktree: a.worktree,
                machine: a.machine,
                locks: a.locks,
                on_busy: a.on_busy,
                cwd: None,
            })
            .await?;
        Ok(format!("started subtask {} ({}); its report comes as a message, tasks.task_wait waits for it", sub.id, sub.name()))
    }

    #[tool(description = "Tasks: of this project (or another, or all), going on or (all = true) finished too.")]
    async fn task_list(&self, Parameters(a): Parameters<TaskList>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (_, p) = caller(&self.0, &ctx).await?;
        let project = match a.project.as_deref() {
            Some("all") => None,
            Some(x) => Some(x.to_string()),
            None => Some(p.slug),
        };
        let v = self.0.store.tasks(project.as_deref(), None, !a.all, 100).await.map_err(|e| e.to_string())?;
        Ok(if v.is_empty() { "no tasks".into() } else { v.iter().map(task_line).collect::<Vec<_>>().join("\n") })
    }

    #[tool(description = "Add to one of your subtasks' budget: it goes on if it was paused over it.")]
    async fn task_raise_budget(&self, Parameters(a): Parameters<RaiseBudget>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, _) = caller(&self.0, &ctx).await?;
        let sub = self.0.task(&a.task).await?;
        if sub.parent.as_deref() != Some(t.id.as_str()) {
            return Err(format!("{} isn't your subtask", sub.name()));
        }
        let raised = self.0.raise_budget(&sub.id, &Budget { tokens: a.tokens, cost: a.cost, minutes: a.minutes, daily_cost: None }).await?;
        Ok(format!("{}: budget {} now, {}", raised.name(), serde_json::to_string(&raised.budget.0).unwrap_or_default(), raised.state))
    }

    #[tool(description = "The sweeper's: cancel an old task that a newer one superseded or that no longer serves a purpose (its worktree stays). Its report says why.")]
    async fn task_cancel(&self, Parameters(a): Parameters<TaskCancel>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, _) = caller(&self.0, &ctx).await?;
        crate::sweeper::cancel(&self.0, &t, &a.task, &a.why, a.superseded_by.as_deref()).await
    }

    #[tool(description = "Send a message to another task (one of your subtasks, say).")]
    async fn task_message(&self, Parameters(a): Parameters<TaskMessage>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, _) = caller(&self.0, &ctx).await?;
        self.0.message(&a.task, &format!("[from task {} ({})] {}", t.title, &t.id[..8], a.text)).await?;
        Ok("sent".into())
    }

    #[tool(description = "Wait until a task ends (or the timeout): its state and report.")]
    async fn task_wait(&self, Parameters(a): Parameters<TaskWait>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        caller(&self.0, &ctx).await?;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(a.timeout.unwrap_or(600).clamp(1, 3600));
        let mut rx = self.0.events.subscribe();
        loop {
            let t = self.0.task(&a.task).await?;
            if !t.is_active() {
                return Ok(format!("{} [{}]\n{}", t.title, t.state, t.report.unwrap_or_default()));
            }
            if tokio::time::timeout_at(deadline, rx.recv()).await.is_err() {
                return Ok(format!("{} is still {}", t.title, t.state));
            }
        }
    }

    #[tool(description = "Search other tasks' whole conversations (the parts summarised away too) for a regex: in one task (paged), or across the project's (or all projects') tasks, a few hits each.")]
    async fn search_history(&self, Parameters(a): Parameters<Search>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (me, p) = caller(&self.0, &ctx).await?;
        let project = match a.project.as_deref() {
            Some("all") => None,
            Some(x) => Some(x.to_string()),
            None => Some(p.slug.clone()),
        };
        let v = self.0.search(&a.pattern, a.task.as_deref(), project.as_deref(), Some(&me.id), a.page.unwrap_or(1)).await?;
        let hit = |h: &Value| format!("#{} {}{}: {}", h["n"], h["role"].as_str().unwrap_or(""), if h["summarised"] == true { " (summarised)" } else { "" }, h["text"].as_str().unwrap_or("").chars().take(300).collect::<String>());
        if a.task.is_some() {
            let hits: Vec<String> = v["hits"].as_array().into_iter().flatten().map(hit).collect();
            let note = format!("{} matches in task {} ({}), page {} of {}{}", v["matches"], v["task"]["title"].as_str().unwrap_or(""), v["task"]["id"].as_str().unwrap_or(""), v["page"], v["pages"], v["next_page"].as_u64().map(|n| format!("; page: {n} for more")).unwrap_or_default());
            return Ok(format!("{}{}", hits.join("\n"), more(note)));
        }
        let tasks = v["tasks"].as_array().cloned().unwrap_or_default();
        if tasks.is_empty() {
            return Ok(format!("no other task's conversation matches {:?}", a.pattern));
        }
        let out: Vec<String> = tasks
            .iter()
            .map(|t| {
                let mut s = format!("task {} ({}, {}) — {} matches:", t["task"]["title"].as_str().unwrap_or(""), t["task"]["id"].as_str().unwrap_or(""), t["task"]["state"].as_str().unwrap_or(""), t["matches"]);
                for h in t["hits"].as_array().into_iter().flatten() {
                    s.push_str(&format!("\n  {}", hit(h)));
                }
                s
            })
            .collect();
        Ok(format!("{}{}", out.join("\n\n"), more(format!("{} tasks match; search_history(pattern, task: <id>) shows all of one", out.len()))))
    }

    #[tool(description = "Move yourself onto a stronger model (your kind's escalation profile, or one named) when you're stuck: your conversation goes on there from your next step.")]
    async fn task_escalate(&self, Parameters(a): Parameters<Escalate>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, _) = caller(&self.0, &ctx).await?;
        let to = a.profile.clone().or_else(|| self.0.escalation_for(&t)).ok_or("there's no profile to escalate to (your kind has no escalate; name one)")?;
        let (to, p) = self.0.config.profile(Some(&to))?;
        if to == t.profile {
            return Err(format!("you're on {to} already"));
        }
        let (app, id, to_name, why) = (self.0.clone(), t.id.clone(), to.to_string(), a.why);
        // After this call's result is in: the switch copies a settled history.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            if let Err(e) = app.switch_profile(&id, &to_name, &format!("the task asked: {why}")).await {
                tracing::warn!(task = %id, error = %e, "couldn't escalate");
            }
        });
        Ok(format!("moving onto {to} ({}): your next step runs there, with this whole conversation", p.model))
    }

    #[tool(description = "This project's cron entries: schedule, task, next run.")]
    async fn cron_list(&self, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (_, p) = caller(&self.0, &ctx).await?;
        let v = self.0.store.crons(Some(&p.slug)).await.map_err(|e| e.to_string())?;
        Ok(if v.is_empty() {
            "no cron entries".into()
        } else {
            v.iter()
                .map(|c| format!("{}  `{}` {}  {}  {}next: {}", c.id, c.expr, c.tz, c.title, if c.enabled { "" } else { "(disabled) " }, c.next_run.and_then(|n| chrono::DateTime::from_timestamp(n, 0)).map(|d| d.to_rfc3339()).unwrap_or("-".into())))
                .collect::<Vec<_>>()
                .join("\n")
        })
    }

    #[tool(description = "Add a cron entry to this project: on its schedule a task starts with this title and prompt.")]
    async fn cron_add(&self, Parameters(a): Parameters<CronAdd>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (_, p) = caller(&self.0, &ctx).await?;
        let mut c = Cron {
            id: 0,
            project: p.slug.clone(),
            expr: a.expr,
            tz: a.tz.unwrap_or_else(|| "UTC".into()),
            title: a.title,
            prompt: a.prompt,
            options: Json(CronOptions { profile: a.profile, kind: None, budget: None, skills: a.skills, locks: a.locks, on_busy: a.on_busy }),
            overlap: a.overlap.unwrap_or_else(|| "skip".into()),
            catch_up: true,
            enabled: true,
            last_run: None,
            next_run: None,
            queued: false,
        };
        crate::cron::prepare(&mut c, chrono::Utc::now().timestamp())?;
        let id = self.0.store.put_cron(&c).await.map_err(|e| e.to_string())?;
        Ok(format!("cron entry {id}; first run {}", c.next_run.and_then(|n| chrono::DateTime::from_timestamp(n, 0)).map(|d| d.to_rfc3339()).unwrap_or_default()))
    }

    #[tool(description = "Remove one of this project's cron entries.")]
    async fn cron_remove(&self, Parameters(a): Parameters<CronId>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (_, p) = caller(&self.0, &ctx).await?;
        let c = self.0.store.cron(a.id).await.map_err(|e| e.to_string())?.filter(|c| c.project == p.slug).ok_or_else(|| format!("no cron entry {} in this project", a.id))?;
        self.0.store.remove_cron(c.id).await.map_err(|e| e.to_string())?;
        Ok(format!("removed cron entry {}", c.id))
    }
}

#[tool_router(server_handler)]
impl AskTools {
    #[tool(description = "Ask the person and wait for the answer (they get a notification).")]
    async fn ask(&self, Parameters(a): Parameters<Ask>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, _) = caller(&self.0, &ctx).await?;
        self.0.ask(&t.id, &a.question, &a.options).await
    }
}

#[tool_router(server_handler)]
impl TodoTools {
    #[tool(description = "Your todo list: each item with its id and state ([ ] pending, [~] in progress, [x] done, [-] cancelled).")]
    async fn todo_list(&self, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, _) = caller(&self.0, &ctx).await?;
        Ok(todo_text(&self.0.store.todos(&t.id).await.map_err(|e| e.to_string())?))
    }

    #[tool(description = "Add items to your todo list (at the end): plan multi-step work here and keep it current. It's kept across restarts and summaries, and the person sees it.")]
    async fn todo_add(&self, Parameters(a): Parameters<TodoAdd>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, _) = caller(&self.0, &ctx).await?;
        let items: Vec<String> = a.items.iter().map(|i| i.trim().to_string()).filter(|i| !i.is_empty()).collect();
        if items.is_empty() {
            return Err("nothing to add".into());
        }
        self.0.store.add_todos(&t.id, &items).await.map_err(|e| e.to_string())?;
        self.0.todos_changed(&t.id).await;
        Ok(todo_text(&self.0.store.todos(&t.id).await.map_err(|e| e.to_string())?))
    }

    #[tool(description = "Change an item: its state (pending, in_progress, done, cancelled) and/or its text. Mark one in_progress when you start it, done when it's done.")]
    async fn todo_update(&self, Parameters(a): Parameters<TodoUpdate>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, _) = caller(&self.0, &ctx).await?;
        if let Some(s) = &a.status
            && !reagent_store::TODO_STATES.contains(&s.as_str())
        {
            return Err(format!("{s:?}: pending, in_progress, done or cancelled"));
        }
        if !self.0.store.update_todo(&t.id, a.id, a.status.as_deref(), a.text.as_deref()).await.map_err(|e| e.to_string())? {
            return Err(format!("there's no item {} (todo_list shows them)", a.id));
        }
        self.0.todos_changed(&t.id).await;
        Ok(todo_text(&self.0.store.todos(&t.id).await.map_err(|e| e.to_string())?))
    }

    #[tool(description = "Empty your todo list (to plan afresh).")]
    async fn todo_clear(&self, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, _) = caller(&self.0, &ctx).await?;
        self.0.store.clear_todos(&t.id).await.map_err(|e| e.to_string())?;
        self.0.todos_changed(&t.id).await;
        Ok("emptied".into())
    }
}

#[tool_router(server_handler)]
impl WorkingMemoryTools {
    #[tool(description = "Your working memory, all of it: a JSON object of your slots (key: value). Read it now and then, and always after your history was summarised.")]
    async fn wm_get(&self, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, _) = caller(&self.0, &ctx).await?;
        let m = self.0.store.working_memory(&t.id).await.map_err(|e| e.to_string())?;
        serde_json::to_string(&m).map_err(|e| e.to_string())
    }

    #[tool(description = "Put a value in a slot of your working memory (this task's alone, kept across restarts and summaries): facts you'll need again, ids, paths, decisions, where you are.")]
    async fn wm_set(&self, Parameters(a): Parameters<WmSet>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, _) = caller(&self.0, &ctx).await?;
        let key = a.key.trim();
        if key.is_empty() {
            return Err("a slot needs a key".into());
        }
        self.0.store.set_working_memory(&t.id, key, &a.value).await.map_err(|e| e.to_string())?;
        self.0.wm_changed(&t.id).await;
        Ok(format!("{key} set"))
    }

    #[tool(description = "Empty a slot of your working memory.")]
    async fn wm_remove(&self, Parameters(a): Parameters<WmKey>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, _) = caller(&self.0, &ctx).await?;
        if !self.0.store.remove_working_memory(&t.id, &a.key).await.map_err(|e| e.to_string())? {
            return Err(format!("there's no slot {:?}", a.key));
        }
        self.0.wm_changed(&t.id).await;
        Ok(format!("{} removed", a.key))
    }
}

#[tool_router(server_handler)]
impl SecretTools {
    #[tool(description = "The secrets your commands get as environment variables (names, and whether they're the project's own or every project's). Values: secrets_get.")]
    async fn secrets_list(&self, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (_, p) = caller(&self.0, &ctx).await?;
        let s = self.0.store.secrets_for(&p.slug).await?;
        Ok(if s.is_empty() { "no secrets (the person sets them in reagent's web UI)".into() } else { s.iter().map(|s| format!("{} ({})", s.name, if s.project.is_some() { "this project's" } else { "every project's" })).collect::<Vec<_>>().join("\n") })
    }

    #[tool(description = "Set one of this project's secrets (a token, a key): your commands (and the project's other tasks') get it as $NAME from now on, and its value shows as *** in results. Replaces the project's own secret of that name; the person is told.")]
    async fn secrets_set(&self, Parameters(a): Parameters<SecretSet>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, p) = caller(&self.0, &ctx).await?;
        let had = self.0.store.secrets(Some(&p.slug)).await?.iter().any(|s| s.name == a.name);
        self.0.store.set_secret(Some(&p.slug), &a.name, &a.value).await?;
        self.0.notify("secret", Some(&t), &format!("{} {} the secret {}", t.title, if had { "changed" } else { "set" }, a.name), &format!("for {} (the value is on the project's secrets tab)", p.name)).await;
        Ok(format!("{} {} for this project (commands get it as ${})", a.name, if had { "changed" } else { "set" }, a.name))
    }

    #[tool(description = "Remove one of this project's own secrets (every project's secrets are the person's to change). The person is told.")]
    async fn secrets_remove(&self, Parameters(a): Parameters<SecretName>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (t, p) = caller(&self.0, &ctx).await?;
        if !self.0.store.remove_secret(Some(&p.slug), &a.name).await.map_err(|e| e.to_string())? {
            return Err(format!("this project has no secret {:?} of its own (secrets_list shows whose each is)", a.name));
        }
        self.0.notify("secret", Some(&t), &format!("{} removed the secret {}", t.title, a.name), &format!("from {}", p.name)).await;
        Ok(format!("removed {}", a.name))
    }

    #[tool(description = "A secret's value. Your commands already get it as an environment variable (use $NAME there); a value appearing in other tool results is shown as ***.")]
    async fn secrets_get(&self, Parameters(a): Parameters<SecretName>, ctx: RequestContext<RoleServer>) -> Result<String, String> {
        let (_, p) = caller(&self.0, &ctx).await?;
        self.0.store.secrets_for(&p.slug).await?.into_iter().find(|s| s.name == a.name).map(|s| s.value).ok_or_else(|| format!("no secret {:?} (secrets_list lists them)", a.name))
    }
}
