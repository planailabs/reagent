//! `reagent-local` in a project's folder: its tasks, in the terminal. A client
//! of reagent's web API, as the person; the tasks run on the server and work
//! here through the same machine as any (`serve`, started apart if it isn't).

mod draw;
pub mod state;

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyEventKind};
use ratatui::crossterm::execute;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::api::{Api, sign_in};
use crate::config::Paths;
use crate::{Ended, check, start_apart};
use state::{Action, Ui};

/// Added to a new task's prompt: what a local agent is expected to do.
const HERE: &str = "(Started from a terminal in this folder: work in the checkout as it is, where the person sees it change. Start a worktree of your own only if they ask.)";

fn ask(what: &str) -> anyhow::Result<String> {
    print!("{what}");
    std::io::stdout().flush()?;
    let mut s = String::new();
    anyhow::ensure!(std::io::stdin().read_line(&mut s)? > 0, "nothing was answered");
    Ok(s.trim().to_string())
}

fn why(e: Ended) -> String {
    match e {
        Ended::Lost(e) | Ended::Refused(e) => e,
    }
}

/// Connected as the person: signed in with their password the first time.
async fn person(p: &Paths, server: &str, machine: &str) -> anyhow::Result<(Api, mpsc::UnboundedReceiver<Value>, String)> {
    if let Some(token) = p.device() {
        match Api::connect(server, &token).await {
            Ok((a, rx)) => return Ok((a, rx, token)),
            Err(Ended::Refused(_)) => eprintln!("this terminal isn't signed in any more"),
            Err(Ended::Lost(e)) => anyhow::bail!("{server}: {e}"),
        }
    }
    println!("Signing in here lets this terminal act as you in reagent (its settings list it, to revoke it).");
    let password = rpassword::prompt_password(format!("your password for {server}: "))?;
    let token = sign_in(server, &password, &format!("{machine} (terminal)")).await.map_err(anyhow::Error::msg)?;
    p.keep_device(&token)?;
    let (a, rx) = Api::connect(server, &token).await.map_err(|e| anyhow::anyhow!("{server}: {}", why(e)))?;
    Ok((a, rx, token))
}

/// The nearest folder up from `dir` that's a git repository, else `dir`.
fn repo(dir: &Path) -> PathBuf {
    dir.ancestors().find(|d| d.join(".git").exists()).unwrap_or(dir).to_path_buf()
}

/// A project's id from a folder's name.
pub fn slug(folder: &Path) -> String {
    let name = folder.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let s: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-")
}

/// Which project this folder is of: as it's registered, else as the person says (then it's registered).
async fn project(p: &Paths, api: &Api, dir: &Path) -> anyhow::Result<(PathBuf, String)> {
    if let Some(found) = p.project_of(&p.load()?, dir) {
        return Ok(found);
    }
    let e = anyhow::Error::msg;
    let folder = repo(&std::fs::canonicalize(dir)?);
    let all = api.get("/api/projects").await.map_err(e)?;
    let all: Vec<&str> = all.as_array().into_iter().flatten().filter_map(|p| p["slug"].as_str()).collect();
    println!("{} isn't registered for a reagent project. Reagent may then read and change it, and run commands there. Which project is it?", folder.display());
    for (i, s) in all.iter().enumerate() {
        println!("  {}. {s}", i + 1);
    }
    let own = slug(&folder);
    let said = ask(&format!("a number, or a name for a new project{}: ", if own.is_empty() || all.contains(&own.as_str()) { String::new() } else { format!(" [{own}]") }))?;
    let id = match said.parse::<usize>().ok().and_then(|n| all.get(n.checked_sub(1)?)) {
        Some(s) => s.to_string(),
        None if said.is_empty() && !all.contains(&own.as_str()) => own,
        None => said,
    };
    anyhow::ensure!(!id.is_empty(), "no project");
    if !all.contains(&id.as_str()) {
        // Without a folder on the server: its checkout is here.
        api.put(&format!("/api/projects/{id}"), json!({"name": id, "path": ""})).await.map_err(e)?;
        println!("made the project {id}");
    }
    p.add(&folder, Some(&id))?;
    Ok((folder, id))
}

/// Makes the folder the project's checkout on this machine (its reagent-local reads the config within a second or so).
async fn checkout(api: &Api, project: &str, machine: &str, folder: &Path) -> anyhow::Result<()> {
    let mut last = String::new();
    for _ in 0..40 {
        match api.put(&format!("/api/projects/{project}/checkouts/{machine}"), json!({"path": folder})).await {
            Ok(_) => return Ok(()),
            Err(e) => last = e,
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    anyhow::bail!("{} can't be {project}'s checkout on {machine}: {last}", folder.display())
}

pub async fn run(p: &Paths, exe: &Path, dir: &Path) -> anyhow::Result<()> {
    let server = p.load()?.server.ok_or_else(|| anyhow::anyhow!("not signed in: reagent-local login <reagent's URL>"))?;
    anyhow::ensure!(std::io::stdin().is_terminal() && std::io::stdout().is_terminal(), "this needs a terminal (reagent-local --help lists the commands)");
    let machine = check(&server, &p.token()?).await.map_err(|e| anyhow::anyhow!("{server}: {}", why(e)))?;
    let (api, events, token) = person(p, &server, &machine).await?;
    let started = start_apart(p, exe).await?;
    let (folder, project) = project(p, &api, dir).await?;
    checkout(&api, &project, &machine, &folder).await?;

    let ui = Ui { project, machine, connected: true, ..Default::default() };
    let mut terminal = ratatui::init();
    let _ = execute!(std::io::stdout(), EnableBracketedPaste);
    let r = live(&mut terminal, ui, api, events, &server, &token).await;
    let _ = execute!(std::io::stdout(), DisableBracketedPaste);
    ratatui::restore();
    if started && r.is_ok() {
        println!("Tasks go on, and this machine stays connected for them (`reagent-local stop` ends that, `reagent-local install` keeps it so).");
    }
    r
}

/// What's read or done meanwhile, coming back.
enum Done {
    Tasks(Result<Value, String>),
    /// A task's messages.
    Messages(String, Result<Value, String>),
    Started(String, Result<Value, String>),
    /// Something asked of a task (what was typed for it, if it failed).
    Asked(String, Result<Value, String>),
    Back(Api, mpsc::UnboundedReceiver<Value>),
    /// Signed out: nothing more can be done.
    Out(String),
}

async fn live(terminal: &mut DefaultTerminal, mut u: Ui, mut api: Api, mut events: mpsc::UnboundedReceiver<Value>, server: &str, token: &str) -> anyhow::Result<()> {
    let (tx, mut done) = mpsc::unbounded_channel::<Done>();
    let (keys_tx, mut keys) = mpsc::unbounded_channel();
    // (It ends with the process: a read can't be interrupted.)
    std::thread::spawn(move || {
        while let Ok(e) = event::read() {
            if keys_tx.send(e).is_err() {
                return;
            }
        }
    });
    let read_tasks = |api: &Api, project: &str| {
        let (api, tx, path) = (api.clone(), tx.clone(), format!("/api/tasks?project={project}&limit=300"));
        tokio::spawn(async move { tx.send(Done::Tasks(api.get(&path).await)) });
    };
    let read_messages = |api: &Api, id: &str| {
        let (api, tx, id) = (api.clone(), tx.clone(), id.to_string());
        tokio::spawn(async move {
            let r = api.get(&format!("/api/tasks/{id}/transcript?full=true&tail=400")).await;
            tx.send(Done::Messages(id, r))
        });
    };
    read_tasks(&api, &u.project);
    let mut page = 10;
    // The shown task changed: read once it's been quiet for a moment.
    let mut stale = false;
    loop {
        let mut height = page;
        terminal.draw(|f| height = draw::draw(f, &mut u))?;
        page = height.saturating_sub(2).max(1);
        tokio::select! {
            k = keys.recv() => {
                let action = match k {
                    Some(Event::Key(k)) if k.kind != KeyEventKind::Release => u.key(k, page),
                    Some(Event::Paste(s)) => { u.input.insert(&s); None }
                    Some(_) => None,
                    None => return Ok(()),
                };
                match action {
                    None => {}
                    Some(Action::Quit) => return Ok(()),
                    Some(Action::Show) => stale = true,
                    Some(Action::Start(prompt)) => {
                        u.note = "starting…".into();
                        let (api, tx) = (api.clone(), tx.clone());
                        let body = json!({"project": u.project, "machine": u.machine, "prompt": format!("{prompt}\n\n{HERE}")});
                        tokio::spawn(async move { tx.send(Done::Started(prompt, api.post("/api/tasks", body).await)) });
                    }
                    Some(Action::Task { id, what, body, typed }) => {
                        let (api, tx) = (api.clone(), tx.clone());
                        tokio::spawn(async move { tx.send(Done::Asked(typed, api.post(&format!("/api/tasks/{id}/{what}"), body).await)) });
                    }
                }
            }
            Some(e) = events.recv() => {
                if e["kind"] == "lagged" {
                    read_tasks(&api, &u.project);
                    stale = true;
                }
                stale |= u.event(&e);
            }
            _ = tokio::time::sleep(Duration::from_millis(80)), if stale => {
                stale = false;
                if let Some(id) = u.shown.clone() && u.connected {
                    read_messages(&api, &id);
                }
            }
            Some(d) = done.recv() => match d {
                Done::Tasks(Ok(v)) => u.tasks = v.as_array().into_iter().flatten().filter(|t| t["parent"].is_null()).cloned().collect(),
                // (A task that hasn't started has none.)
                Done::Messages(id, Ok(v)) if Some(&id) == u.shown.as_ref() => {
                    u.messages = v["messages"].as_array().cloned().unwrap_or_default();
                    u.streaming = v["partial"]["content"].as_str().unwrap_or_default().to_string();
                }
                Done::Messages(..) => {}
                Done::Started(_, Ok(t)) => {
                    u.note.clear();
                    u.heard(&t);
                    u.shown = t["id"].as_str().map(String::from);
                    u.messages.clear();
                    stale = true;
                }
                Done::Asked(_, Ok(_)) => stale = true,
                Done::Started(typed, Err(e)) | Done::Asked(typed, Err(e)) => {
                    if u.input.text.is_empty() {
                        u.input.insert(&typed);
                    }
                    u.note = e;
                }
                Done::Tasks(Err(e)) => u.note = e,
                Done::Back(a, rx) => {
                    (api, events) = (a, rx);
                    u.connected = true;
                    read_tasks(&api, &u.project);
                    stale = true;
                }
                Done::Out(e) => anyhow::bail!("{e}"),
            },
            _ = api.ended(), if u.connected => {
                u.connected = false;
                let (tx, server, token) = (tx.clone(), server.to_string(), token.to_string());
                tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        match Api::connect(&server, &token).await {
                            Ok((a, rx)) => return tx.send(Done::Back(a, rx)),
                            Err(Ended::Refused(_)) => return tx.send(Done::Out("this terminal was signed out of reagent".into())),
                            Err(Ended::Lost(_)) => {}
                        }
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_names_its_project() {
        assert_eq!(slug(Path::new("/x/My Site (2)")), "my-site-2");
        assert_eq!(slug(Path::new("/")), "");
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("a/.git")).unwrap();
        std::fs::create_dir_all(t.path().join("a/b/c")).unwrap();
        assert_eq!(repo(&t.path().join("a/b/c")), t.path().join("a"));
        assert_eq!(repo(t.path()), t.path());
    }
}
