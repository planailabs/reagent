//! The hooks subnet asks (served at `/mcp/hooks`; no mixture lists it, so
//! tasks never see these tools): `policy` before each tool call, `context`
//! before each model call, `checkpoint` before a compaction.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::{schemars, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::App;
use crate::policy::{self, Action, Call};

#[derive(Clone)]
pub struct HookTools(pub Arc<App>);

/// A hook's question, as subnet asks it.
#[derive(Deserialize, schemars::JsonSchema)]
pub struct Question {
    pub agent: HookAgent,
    #[serde(default)]
    pub input: Value,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct HookAgent {
    pub id: String,
}

/// The command line a call runs, for the rules (shell and terminal tools).
pub fn command_of<'a>(tool: &str, args: &'a Value) -> Option<&'a str> {
    let key = match tool {
        "shell.exec" | "shell.exec_bg" => "cmd",
        "shell.job_input" => "text",
        "pty.pty_open" => "cmd",
        "pty.pty_send" => "keys",
        _ => return None,
    };
    args[key].as_str()
}

/// What a call is aimed at, for rules with a `target`: the project a
/// subtask goes to, the path a file tool touches.
pub fn target_of<'a>(tool: &str, args: &'a Value) -> Option<&'a str> {
    match tool {
        "tasks.task_spawn" => args["project"].as_str(),
        t if t.starts_with("fs.") => args["path"].as_str().or(args["pattern"].as_str()),
        _ => None,
    }
}

fn hash(s: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// What a task should have in view: the memory indexes, the global, the
/// project's and (by touched paths) subfolders' `AGENTS.md`, the
/// rules that apply (`.agents/rules`), its skills (by kind, so only what changed is shown again).
pub async fn context_parts(app: &App, task: &reagent_store::Task) -> Vec<(String, String)> {
    let mut parts = vec![];
    let Ok(p) = app.project_of(task).await else { return parts };
    parts.push(("global".into(), format!("Global memory index ({}):\n\n{}", app.global_memory().dir.display(), app.global_memory().index())));
    let pm = app.project_memory(&p);
    parts.push(("project".into(), format!("Project memory index ({}):\n\n{}", pm.dir.display(), pm.index())));
    let body = |text: String| text.chars().take(20_000).collect::<String>();
    for f in &app.paths.agents {
        if let Ok(text) = std::fs::read_to_string(f) {
            parts.push((format!("agents:{}", f.display()), format!("Your global AGENTS.md ({}), for every project:\n\n{}", f.display(), body(text))));
        }
    }
    let touched = app.touched.lock().unwrap().get(&task.id).cloned().unwrap_or_default();
    let own = app.context_of(task, &p, touched.clone()).await;
    if let Some(d) = own.agents {
        parts.push(("agents".into(), format!("The project's AGENTS.md ({}):\n\n{}", d.path.display(), body(d.text))));
    }
    // A subfolder's AGENTS.md, once the task touched something under it (it adds to the root's; nearer wins).
    for d in own.nested {
        let dir = d.path.parent().unwrap_or(&d.path).display().to_string();
        parts.push((format!("agents:{}", d.path.display()), format!("AGENTS.md for {dir} (applies to files under it; where it differs from an outer one, it wins):\n\n{}", body(d.text))));
    }
    // Rules (.agents/rules): each that applies on its own, those to read when they fit listed.
    let rules = app.rules_with(own.rules);
    let mut described = vec![];
    for r in &rules {
        if r.always || crate::rules::matches(r, &touched, Path::new(&task.cwd), Path::new(&p.path)) {
            let when = if r.always { String::new() } else { format!(", for {}", r.globs.join(", ")) };
            parts.push((format!("rule:{}", r.name), format!("Rule {} ({}{when}):\n\n{}", r.name, r.path.display(), r.body.chars().take(20_000).collect::<String>())));
        } else if let Some(d) = &r.description {
            described.push(format!("- {} ({}) — {d}", r.name, r.path.display()));
        }
    }
    if !described.is_empty() {
        parts.push(("rules".into(), format!("The project's rules to read (fs.read) when they fit:\n{}", described.join("\n"))));
    }
    // The secrets its commands get (names only).
    if let Ok(s) = app.store.secrets_for(&p.slug).await
        && !s.is_empty()
        && app.gets_secrets(task).await
    {
        parts.push(("secrets".into(), format!("Environment variables your commands get (secrets; secrets.secrets_get reads one; values in tool results show as ***): {}", s.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", "))));
    }
    // The todo list, so a summary or a restart never loses the plan.
    let todos = app.store.todos(&task.id).await.unwrap_or_default();
    if !todos.is_empty() {
        parts.push(("todos".into(), format!("Your todo list (todo.todo_update keeps it current):\n{}", crate::mcp::misc::todo_text(&todos))));
    }
    let skills = app.skills_with(own.skills);
    let (system, own): (Vec<_>, Vec<_>) = skills.into_iter().partition(|s| s.source == "system");
    let mut text = String::new();
    if !own.is_empty() {
        text.push_str(&format!("Skills you have (load one with skills.skill_load):\n{}\n\n", crate::skills::listing(&own)));
    }
    if !system.is_empty() {
        text.push_str(&format!("reagent's own documentation, as skills (skills.skill_load when you need to know how reagent works: start with `reagent`): {}", system.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")));
    }
    if !text.is_empty() {
        parts.push(("skills".into(), text.trim_end().to_string()));
    }
    parts
}

#[tool_router(server_handler)]
impl HookTools {
    #[tool(description = "pre_tool: the project's policy for this call (allow, ask, deny).")]
    async fn policy(&self, Parameters(q): Parameters<Question>) -> Result<String, String> {
        let t = self.0.task_of_agent(&q.agent.id).await?;
        let p = self.0.project(&t.project).await?;
        let rules = self.0.store.rules(&p.slug).await.map_err(|e| e.to_string())?;
        let tool = q.input["tool"].as_str().unwrap_or_default().replace("__", ".");
        let args = &q.input["args"];
        let default = Action::parse(&p.default_action).unwrap_or(Action::Ask);
        // Delegation is reagent's subtasks (of a kind), not subnet's in-task agents.
        if tool == "spawn_agent" {
            let kinds = self.0.config.kind.iter().map(|(n, k)| format!("{n} ({})", k.description)).collect::<Vec<_>>().join("; ");
            return Ok(json!({"decision": "deny", "reason": format!("spawn_agent isn't used here: start a subtask with tasks.task_spawn(prompt, kind?, title?) instead; its report comes to you as a message (tasks.task_wait waits for it). Kinds: {kinds}")}).to_string());
        }
        // Subnet's own tools (search_history, grep_result, …) read the task's own history.
        if !tool.contains('.') {
            return Ok(json!({"decision": "allow"}).to_string());
        }
        // A design task only reads (and asks).
        if t.origin == "design" && !crate::design::design_task_may(&tool) {
            return Ok(json!({"decision": "deny", "reason": format!("a design task only reads and asks: {tool} isn't for it")}).to_string());
        }
        // A sweep reads tasks, cancels old ones and asks: its tools, nothing else (its project has no rules).
        if t.origin == crate::sweeper::ORIGIN {
            return Ok(if crate::sweeper::may(&tool) { json!({"decision": "allow"}) } else { json!({"decision": "deny", "reason": format!("the sweeper reads tasks, cancels old ones and proposes the rest: {tool} isn't for it")}) }.to_string());
        }
        // The files it works on, for rules with globs.
        if tool.starts_with("fs.")
            && let Some(path) = args["path"].as_str()
        {
            let mut touched = self.0.touched.lock().unwrap();
            let seen = touched.entry(t.id.clone()).or_default();
            if !seen.iter().any(|s| s == path) {
                seen.push(path.to_string());
            }
        }
        // A task of a kind with a tool list (explore, review, research) keeps to it.
        let added = tool.split_once('.').is_some_and(|(server, _)| !crate::cluster::SERVERS.iter().any(|(n, _)| *n == server));
        if !self.0.config.kind_may(t.kind.as_deref(), &tool, added) {
            let k = t.kind.as_deref().unwrap_or_default();
            return Ok(json!({"decision": "deny", "reason": format!("{} {k} task doesn't use {tool} ({}); report what needs doing instead, or what you found", if k.starts_with(['a', 'e', 'i', 'o', 'u']) { "an" } else { "a" }, self.0.config.kind.get(k).map(|k| k.description.as_str()).unwrap_or_default())}).to_string());
        }
        // A subtask without a project is in this one.
        let target = target_of(&tool, args).or((tool == "tasks.task_spawn").then_some(p.slug.as_str()));
        let d = policy::decide(&rules, default, &Call { tool: &tool, command: command_of(&tool, args), target });
        let why = match (&d.rule, &d.piece) {
            (Some(r), Some(piece)) => format!("the rule {} {}{} (for `{piece}`)", r.tool, r.command.as_deref().map(|c| format!("`{c}` ")).unwrap_or_default(), r.action),
            (Some(r), None) => format!("the rule {} {}{}", r.tool, r.command.as_deref().map(|c| format!("`{c}` ")).unwrap_or_default(), r.action),
            (None, _) => format!("the project's default ({})", p.default_action),
        };
        if d.action == Action::Deny {
            return Ok(json!({"decision": "deny", "reason": format!("not allowed in {}: {why}", p.name)}).to_string());
        }
        let ev = crate::evaluator::Call::new(&self.0, &t, &p, &tool, args, &q.input, added).await;
        // A loop, a duplicate, a destructive call before any read (calls that change something).
        if let Some(refused) = ev.static_check(&self.0).await {
            return Ok(json!({"decision": "deny", "reason": refused}).to_string());
        }
        // Throwing a worktree's work away is the person's call, whatever the rules allow.
        if tool == "git.worktree_drop" && (args["discard"] == true || args["force"] == true) {
            ev.made(&self.0);
            return Ok(json!({"decision": "ask", "reason": "discards the worktree's work not in its base: the person decides"}).to_string());
        }
        // So is a subtask on another machine than the task's own.
        if tool == "tasks.task_spawn"
            && let Some(m) = args["machine"].as_str().map(str::trim).filter(|m| !m.is_empty() && *m != t.machine)
        {
            ev.made(&self.0);
            return Ok(json!({"decision": "ask", "reason": format!("starts a subtask on {m} (this task is on {}): the person decides", t.machine)}).to_string());
        }
        Ok(match d.action {
            Action::Allow => {
                ev.made(&self.0);
                json!({"decision": "allow"})
            }
            // What the rules would ask the person about goes to the evaluator first.
            _ => match ev.judge(&self.0, &why).await {
                crate::evaluator::Judged::Allow => {
                    ev.made(&self.0);
                    json!({"decision": "allow"})
                }
                crate::evaluator::Judged::Refuse(why) => json!({"decision": "deny", "reason": why}),
                crate::evaluator::Judged::Ask(why) => {
                    ev.made(&self.0);
                    json!({"decision": "ask", "reason": why})
                }
            },
        }
        .to_string())
    }

    #[tool(description = "post_tool: secret values in a result become *** (the secrets tools' own results stay).")]
    async fn mask(&self, Parameters(q): Parameters<Question>) -> Result<String, String> {
        let tool = q.input["tool"].as_str().unwrap_or_default().replace("__", ".");
        let Ok(t) = self.0.task_of_agent(&q.agent.id).await else {
            return Ok(json!({"decision": "allow"}).to_string());
        };
        let result = q.input["result"].as_str().unwrap_or_default();
        // A static check set to warn let the call run: the task reads why with its result.
        let note = q.input["call_id"].as_str().and_then(|id| self.0.call_notes.lock().unwrap().remove(id)).map(|n| format!("[evaluator] {n}"));
        if tool.starts_with("secrets.") || result.is_empty() {
            return Ok(match note {
                Some(n) => json!({"decision": "allow", "note": n}),
                None => json!({"decision": "allow"}),
            }
            .to_string());
        }
        let masked = self.0.mask(&t.project, result).await;
        Ok(match (masked == result, note) {
            (true, None) => json!({"decision": "allow"}),
            (true, Some(n)) => json!({"decision": "allow", "note": n}),
            (false, None) => json!({"decision": "rewrite", "text": masked}),
            (false, Some(n)) => json!({"decision": "rewrite", "text": format!("{masked}\n\n{n}")}),
        }
        .to_string())
    }

    #[tool(description = "pre_model: the memory indexes, AGENTS.md, the rules that apply and the skills list, when they're new to the task.")]
    async fn context(&self, Parameters(q): Parameters<Question>) -> Result<String, String> {
        let Ok(t) = self.0.task_of_agent(&q.agent.id).await else {
            return Ok(json!({"decision": "allow"}).to_string());
        };
        // The messages so far are in this call: only later ones wake a sleep.
        self.0.forget_waker(&t.id);
        // Over budget: paused before this call (and the person hears it).
        self.0.check_budget(&t).await;
        let parts = context_parts(&self.0, &t).await;
        let mut inject = vec![];
        {
            let mut shown = self.0.shown.lock().unwrap();
            let seen: &mut HashMap<String, u64> = shown.entry(t.id.clone()).or_default();
            for (kind, text) in parts {
                let h = hash(&text);
                if seen.get(&kind) != Some(&h) {
                    seen.insert(kind, h);
                    inject.push(text);
                }
            }
        }
        Ok(json!({"decision": "allow", "inject": inject}).to_string())
    }

    #[tool(description = "pre_compact: how to write the summary (it becomes a checkpoint in the project's memory).")]
    async fn checkpoint(&self, Parameters(_q): Parameters<Question>) -> Result<String, String> {
        Ok(json!({"decision": "allow", "text": "Write the summary as a checkpoint someone could pick the work up from: the goal, what's done (with branches, commits, files), what's next, decisions made and why, open questions, and commands that matter (how to build, test, run). It is also kept in the project's memory."}).to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_and_targets_of_calls() {
        let a = json!({"cmd": "cargo test", "keys": "ls<enter>", "project": "site", "path": "src/a.rs"});
        assert_eq!(command_of("shell.exec", &a), Some("cargo test"));
        assert_eq!(command_of("pty.pty_send", &a), Some("ls<enter>"));
        assert_eq!(command_of("fs.read", &a), None);
        assert_eq!(target_of("tasks.task_spawn", &a), Some("site"));
        assert_eq!(target_of("fs.write", &a), Some("src/a.rs"));
    }
}
