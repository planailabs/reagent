//! What the terminal interface knows, and what keys and events do to it.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Value, json};

/// A line being typed (it may have several lines), and where in it the cursor is (a byte, at a character's start).
#[derive(Debug, Default)]
pub struct Input {
    pub text: String,
    pub at: usize,
}

impl Input {
    pub fn insert(&mut self, s: &str) {
        let s = s.replace("\r\n", "\n").replace('\r', "\n");
        self.text.insert_str(self.at, &s);
        self.at += s.len();
    }

    fn before(&self) -> usize {
        self.text[..self.at].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn after(&self) -> usize {
        self.text[self.at..].chars().next().map_or(self.at, |c| self.at + c.len_utf8())
    }

    fn take(&mut self) -> String {
        self.at = 0;
        std::mem::take(&mut self.text)
    }
}

/// What the person asked for; done over the API.
#[derive(Debug, PartialEq)]
pub enum Action {
    Quit,
    /// A new task here, with this prompt.
    Start(String),
    /// Something of a task: `POST /api/tasks/{id}/{what}`; the text comes back if it fails.
    Task { id: String, what: &'static str, body: Value, typed: String },
    /// Another task is shown: read it.
    Show,
}

#[derive(Default)]
pub struct Ui {
    pub project: String,
    pub machine: String,
    /// The project's top-level tasks, newest first.
    pub tasks: Vec<Value>,
    /// The one shown (none: a new one is being written).
    pub shown: Option<String>,
    pub messages: Vec<Value>,
    /// What its model is saying now.
    pub streaming: String,
    pub input: Input,
    /// Lines scrolled up from the end.
    pub up: usize,
    /// Said at the bottom: an error, or what a key would do.
    pub note: String,
    pub connected: bool,
    /// Ctrl-X was pressed: once more cancels.
    pub(super) cancelling: bool,
}

impl Ui {
    pub fn task(&self) -> Option<&Value> {
        self.tasks.iter().find(|t| Some(t["id"].as_str().unwrap_or_default()) == self.shown.as_deref())
    }

    /// What the shown task waits for (a kind, and the whole of it).
    pub fn waits(&self) -> Option<(&str, &Value)> {
        let t = self.task().filter(|t| t["state"] == "waiting" || t["wait"]["kind"] == "approval")?;
        Some((t["wait"]["kind"].as_str()?, &t["wait"]))
    }

    /// A task as it is now (a subtask, or another project's, isn't listed).
    pub fn heard(&mut self, t: &Value) {
        if t["project"] != self.project.as_str() || !t["parent"].is_null() {
            return;
        }
        match self.tasks.iter_mut().find(|x| x["id"] == t["id"]) {
            Some(x) => *x = t.clone(),
            None => self.tasks.insert(0, t.clone()),
        }
    }

    /// An event; true: the shown task's messages changed (read them again).
    pub fn event(&mut self, e: &Value) -> bool {
        match e["kind"].as_str() {
            Some("task") => {
                self.heard(&e["task"]);
                self.shown.is_some() && e["task"]["id"].as_str() == self.shown.as_deref()
            }
            Some("agent") => {
                let n = &e["notice"];
                if self.task().is_none_or(|t| t["agent"].is_null() || t["agent"] != n["agent"]) {
                    return false;
                }
                match n["event"]["type"].as_str() {
                    Some("llm_delta") => {
                        self.streaming.push_str(n["event"]["delta"]["content"].as_str().unwrap_or_default());
                        false
                    }
                    Some("llm_done" | "llm_aborted" | "llm_failed") => {
                        self.streaming.clear();
                        true
                    }
                    _ => true,
                }
            }
            _ => false,
        }
    }

    fn show(&mut self, id: Option<String>) -> Option<Action> {
        if id == self.shown {
            return None;
        }
        self.shown = id;
        self.messages.clear();
        self.streaming.clear();
        self.up = 0;
        Some(Action::Show)
    }

    /// The next (or previous) in the list; before the first: a new one.
    fn step(&mut self, by: isize) -> Option<Action> {
        let now = self.tasks.iter().position(|t| t["id"].as_str() == self.shown.as_deref()).map_or(0, |i| i as isize + 1);
        let next = (now + by).rem_euclid(self.tasks.len() as isize + 1);
        let id = (next > 0).then(|| self.tasks[next as usize - 1]["id"].as_str().unwrap_or_default().to_string());
        self.show(id)
    }

    pub fn key(&mut self, k: KeyEvent, page: usize) -> Option<Action> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let cancelling = std::mem::take(&mut self.cancelling);
        self.note.clear();
        let id = self.shown.clone();
        let of = |what, body| id.clone().map(|id| Action::Task { id, what, body, typed: String::new() });
        match k.code {
            KeyCode::Char('c') if ctrl => return Some(Action::Quit),
            KeyCode::Char('t') if ctrl => return self.show(None),
            KeyCode::Char('r') if ctrl => return of("resume", json!({})),
            KeyCode::Char('x') if ctrl => {
                if self.task().is_none_or(|t| ["done", "cancelled"].contains(&t["state"].as_str().unwrap_or_default())) {
                    self.note = "nothing to cancel".into();
                } else if cancelling {
                    return of("cancel", json!({}));
                } else {
                    self.cancelling = true;
                    self.note = "cancel this task and its commands? Ctrl-X again".into();
                }
            }
            KeyCode::Char('u') if ctrl => {
                self.input.take();
            }
            KeyCode::Char('j') if ctrl => self.input.insert("\n"),
            KeyCode::Char(_) if ctrl => {}
            KeyCode::Tab => return self.step(1),
            KeyCode::BackTab => return self.step(-1),
            KeyCode::PageUp => self.up += page,
            KeyCode::PageDown => self.up = self.up.saturating_sub(page),
            KeyCode::Esc if self.input.text.is_empty() => {
                if self.task().is_some_and(|t| t["state"] == "running") {
                    return of("pause", json!({"mode": "quick"}));
                }
            }
            KeyCode::Esc => {
                self.input.take();
            }
            KeyCode::Enter if k.modifiers.contains(KeyModifiers::ALT) || k.modifiers.contains(KeyModifiers::SHIFT) => self.input.insert("\n"),
            KeyCode::Enter => return self.enter(),
            KeyCode::Backspace if self.input.at > 0 => {
                let i = self.input.before();
                self.input.text.replace_range(i..self.input.at, "");
                self.input.at = i;
            }
            KeyCode::Delete => {
                let i = self.input.after();
                self.input.text.replace_range(self.input.at..i, "");
            }
            KeyCode::Left => self.input.at = self.input.before(),
            KeyCode::Right => self.input.at = self.input.after(),
            KeyCode::Home => self.input.at = 0,
            KeyCode::End => self.input.at = self.input.text.len(),
            KeyCode::Char(c) => self.input.insert(&c.to_string()),
            _ => {}
        }
        None
    }

    /// What was typed: a new task, an answer to what the task waits for, or a message to it.
    fn enter(&mut self) -> Option<Action> {
        if self.input.text.trim().is_empty() {
            return None;
        }
        if !self.connected {
            self.note = "not connected: it's kept here".into();
            return None;
        }
        let Some(id) = self.shown.clone() else { return Some(Action::Start(self.input.take())) };
        let said = self.input.text.trim().to_string();
        let (first, rest) = said.split_once(char::is_whitespace).map_or((said.as_str(), ""), |(a, b)| (a, b.trim()));
        let first = first.trim_end_matches([',', ':', '.']).to_lowercase();
        let yes = ["y", "yes"].contains(&first.as_str()) && rest.is_empty();
        let no = ["n", "no"].contains(&first.as_str());
        let (what, body) = match self.waits() {
            Some(("approval", w)) => {
                let call = &w["call"]["id"];
                let always = ["a", "always"].contains(&first.as_str()) && rest.is_empty();
                if yes || always {
                    ("approve", json!({"call_id": call, "approved": true, "always": always}))
                } else if no {
                    ("approve", json!({"call_id": call, "approved": false, "reason": rest}))
                } else {
                    self.note = "it waits for your approval: y (once), a (always), or n and why".into();
                    return None;
                }
            }
            Some(("question", w)) => {
                let option = said.parse::<usize>().ok().and_then(|n| w["options"].get(n.checked_sub(1)?)).and_then(|o| o.as_str());
                ("answer", json!({"text": option.unwrap_or(&said)}))
            }
            Some(("merge", _)) if yes => ("merge", json!({"merge": true})),
            Some(("merge", _)) => ("merge", json!({"merge": false, "message": if no { rest } else { &said }})),
            Some(("budget", w)) => {
                if !yes {
                    self.note = "over its budget: y gives it as much again".into();
                    return None;
                }
                let b = &w["budget"];
                ("raise", json!({"tokens": b["tokens"], "cost": b["cost"], "minutes": b["minutes"]}))
            }
            _ => ("message", json!({"text": said})),
        };
        self.up = 0;
        Some(Action::Task { id, what, body, typed: self.input.take() })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn task(id: &str, state: &str, wait: Value) -> Value {
        json!({"id": id, "project": "site", "parent": null, "agent": format!("a-{id}"), "title": format!("Task {id}"), "prompt": "do it", "state": state, "wait": wait, "machine": "laptop", "cwd": "/home/me/site"})
    }

    pub fn ui(tasks: Vec<Value>) -> Ui {
        Ui { project: "site".into(), machine: "laptop".into(), shown: tasks.first().map(|t| t["id"].as_str().unwrap().to_string()), tasks, connected: true, ..Default::default() }
    }

    fn press(u: &mut Ui, code: KeyCode) -> Option<Action> {
        u.key(KeyEvent::new(code, KeyModifiers::NONE), 10)
    }

    fn ctrl(u: &mut Ui, c: char) -> Option<Action> {
        u.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL), 10)
    }

    fn say(u: &mut Ui, s: &str) -> Option<Action> {
        for c in s.chars() {
            press(u, KeyCode::Char(c));
        }
        press(u, KeyCode::Enter)
    }

    fn body(a: Option<Action>) -> (&'static str, Value) {
        let Some(Action::Task { what, body, .. }) = a else { panic!("{a:?}") };
        (what, body)
    }

    #[test]
    fn what_is_typed_goes_where_the_task_is() {
        let mut u = ui(vec![]);
        assert_eq!(say(&mut u, "fix it"), Some(Action::Start("fix it".into())));
        assert!(u.input.text.is_empty() && say(&mut u, "  ").is_none());
        let mut u = ui(vec![task("1", "running", json!(null))]);
        assert_eq!(body(say(&mut u, "faster")), ("message", json!({"text": "faster"})));

        let w = json!({"kind": "approval", "call": {"id": "c9"}});
        let mut u = ui(vec![task("1", "waiting", w)]);
        assert!(say(&mut u, "yes please").is_none() && u.note.contains("y (once)"), "only a plain yes allows");
        assert_eq!(u.input.text, "yes please", "kept");
        ctrl(&mut u, 'u');
        assert_eq!(body(say(&mut u, "y")), ("approve", json!({"call_id": "c9", "approved": true, "always": false})));
        assert_eq!(body(say(&mut u, "a")).1["always"], true);
        assert_eq!(body(say(&mut u, "n, use make")), ("approve", json!({"call_id": "c9", "approved": false, "reason": "use make"})));

        let w = json!({"kind": "question", "question": "Which?", "options": ["red", "blue"]});
        let mut u = ui(vec![task("1", "waiting", w)]);
        assert_eq!(body(say(&mut u, "2")), ("answer", json!({"text": "blue"})));
        assert_eq!(body(say(&mut u, "3")), ("answer", json!({"text": "3"})), "not an option: as it's typed");

        let mut u = ui(vec![task("1", "waiting", json!({"kind": "merge"}))]);
        assert_eq!(body(say(&mut u, "y")), ("merge", json!({"merge": true})));
        assert_eq!(body(say(&mut u, "yes but rename it")), ("merge", json!({"merge": false, "message": "yes but rename it"})));
        let mut u = ui(vec![task("1", "waiting", json!({"kind": "budget", "budget": {"tokens": 5}}))]);
        assert_eq!(body(say(&mut u, "y")), ("raise", json!({"tokens": 5, "cost": null, "minutes": null})));
        // Away: nothing is lost.
        u.connected = false;
        assert!(say(&mut u, "hello").is_none());
        assert_eq!(u.input.text, "hello");
    }

    #[test]
    fn editing_moving_and_cancelling() {
        let mut u = ui(vec![task("2", "running", json!(null)), task("1", "done", json!(null))]);
        for c in "añb".chars() {
            press(&mut u, KeyCode::Char(c));
        }
        press(&mut u, KeyCode::Left);
        press(&mut u, KeyCode::Backspace);
        assert_eq!((u.input.text.as_str(), u.input.at), ("ab", 1));
        u.input.insert("x\r\ny");
        assert_eq!(u.input.text, "ax\nyb");
        press(&mut u, KeyCode::Home);
        press(&mut u, KeyCode::Delete);
        press(&mut u, KeyCode::Left);
        assert_eq!((u.input.text.as_str(), u.input.at), ("x\nyb", 0));
        assert!(press(&mut u, KeyCode::Esc).is_none() && u.input.text.is_empty(), "first what's typed goes");
        assert_eq!(body(press(&mut u, KeyCode::Esc)).0, "pause");
        assert!(ctrl(&mut u, 'x').is_none() && press(&mut u, KeyCode::Left).is_none() && ctrl(&mut u, 'x').is_none(), "twice in a row");
        assert_eq!(body(ctrl(&mut u, 'x')).0, "cancel");
        assert_eq!(press(&mut u, KeyCode::Tab), Some(Action::Show));
        assert_eq!(u.shown.as_deref(), Some("1"));
        assert!(ctrl(&mut u, 'x').is_none() && u.note.contains("nothing"));
        press(&mut u, KeyCode::Tab);
        assert_eq!(u.shown, None, "after the last: a new one");
        press(&mut u, KeyCode::BackTab);
        assert_eq!(u.shown.as_deref(), Some("1"));
        assert_eq!(ctrl(&mut u, 'c'), Some(Action::Quit));
    }

    #[test]
    fn events_change_the_list_and_the_shown_task() {
        let mut u = ui(vec![task("1", "running", json!(null))]);
        assert!(!u.event(&json!({"kind": "task", "task": task("2", "running", json!(null))})));
        assert_eq!(u.tasks[0]["id"], "2");
        let mut sub = task("3", "running", json!(null));
        sub["parent"] = json!("1");
        u.event(&json!({"kind": "task", "task": sub}));
        assert_eq!(u.tasks.len(), 2, "a subtask isn't listed");
        assert!(u.event(&json!({"kind": "task", "task": task("1", "done", json!(null))})));
        let agent = |a: &str, e: Value| json!({"kind": "agent", "notice": {"agent": a, "event": e}});
        assert!(!u.event(&agent("a-1", json!({"type": "llm_delta", "delta": {"content": "hel"}}))));
        u.event(&agent("a-1", json!({"type": "llm_delta", "delta": {"content": "lo"}})));
        assert!(!u.event(&agent("a-2", json!({"type": "llm_delta", "delta": {"content": "x"}}))), "another's");
        assert_eq!(u.streaming, "hello");
        assert!(u.event(&agent("a-1", json!({"type": "llm_done"}))) && u.streaming.is_empty());
    }
}
