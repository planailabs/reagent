//! How the terminal interface looks.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use serde_json::Value;

use super::state::Ui;

/// Messages looked at (the last ones).
const MESSAGES: usize = 400;
/// Lines of a tool's result that show.
const RESULT: usize = 4;

fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

fn strong(c: Color) -> Style {
    Style::new().fg(c).add_modifier(Modifier::BOLD)
}

/// Text from a task: without what would command the terminal.
pub fn clean(s: &str) -> String {
    s.replace('\t', "    ").chars().filter(|c| *c == '\n' || !c.is_control()).collect()
}

/// `text` wrapped to `width`, each line in `style` after its lead.
fn wrapped(out: &mut Vec<Line<'static>>, lead: &'static str, text: &str, style: Style, width: usize) {
    let o = textwrap::Options::new(width.max(10)).initial_indent(lead).subsequent_indent(if lead.is_empty() { "" } else { "  " });
    for l in clean(text).lines() {
        if l.trim().is_empty() {
            out.push(Line::default());
        } else {
            out.extend(textwrap::wrap(l, &o).into_iter().map(|l| Line::styled(l.into_owned(), style)));
        }
    }
}

fn short(s: &str, n: usize) -> String {
    let s = clean(s).replace('\n', " ");
    if s.chars().count() <= n { s } else { format!("{}…", s.chars().take(n).collect::<String>()) }
}

/// A call in a line: the tool, and what it's about.
pub fn call(c: &Value) -> String {
    let name = c["function"]["name"].as_str().unwrap_or_default().replace("__", ".");
    let raw = c["function"]["arguments"].as_str().unwrap_or_default();
    let args: Value = serde_json::from_str(raw).unwrap_or_default();
    let about = ["cmd", "path", "pattern", "title", "question", "name", "text"].iter().find_map(|k| args[*k].as_str()).unwrap_or(if raw == "{}" { "" } else { raw });
    format!("{name} {}", short(about, 300)).trim_end().to_string()
}

/// The shown task's conversation, as lines.
pub fn conversation(u: &Ui, width: usize) -> Vec<Line<'static>> {
    let mut out = vec![];
    let Some(t) = u.task() else {
        let place = if u.machine.is_empty() { "here".into() } else { format!("on {}", u.machine) };
        wrapped(&mut out, "", &format!("A new task in {} {place}: say what to do. It works in this folder as it is.", u.project), dim(), width);
        return out;
    };
    // (Without what was added to it.)
    let prompt = t["prompt"].as_str().unwrap_or_default();
    wrapped(&mut out, "› ", prompt.strip_suffix(super::HERE).unwrap_or(prompt).trim_end(), strong(Color::Cyan), width);
    for m in &u.messages[u.messages.len().saturating_sub(MESSAGES)..] {
        let text = m["content"].as_str().unwrap_or_default();
        match m["role"].as_str() {
            Some("user") => {
                // Its first message (the prompt, above) and what reagent adds to the context aren't the conversation.
                if text.starts_with("Task: ") || text.starts_with("[from hook") {
                    continue;
                }
                out.push(Line::default());
                match text.strip_prefix("[from the person] ") {
                    Some(said) => wrapped(&mut out, "› ", said, strong(Color::Cyan), width),
                    None => wrapped(&mut out, "· ", text, dim(), width),
                }
            }
            Some("assistant") => {
                if !text.trim().is_empty() {
                    out.push(Line::default());
                    wrapped(&mut out, "", text, Style::new(), width);
                }
                for c in m["tool_calls"].as_array().into_iter().flatten() {
                    wrapped(&mut out, "→ ", &call(c), Style::new().fg(Color::Yellow), width);
                }
            }
            Some("tool") => {
                let lines: Vec<&str> = text.lines().collect();
                let head = lines.iter().take(RESULT).map(|l| short(l, width.saturating_sub(4))).collect::<Vec<_>>().join("\n");
                wrapped(&mut out, "  ", &head, dim(), width);
                if lines.len() > RESULT {
                    out.push(Line::styled(format!("  … {} more lines", lines.len() - RESULT), dim()));
                }
            }
            _ => {}
        }
    }
    if !u.streaming.is_empty() {
        out.push(Line::default());
        wrapped(&mut out, "", &u.streaming, Style::new(), width);
    }
    out
}

/// What the task waits for, and how to answer.
fn waiting(u: &Ui, width: usize) -> Vec<Line<'static>> {
    let mut out = vec![];
    let ask = strong(Color::Magenta);
    match u.waits() {
        Some(("approval", w)) => {
            wrapped(&mut out, "", &format!("may it? {}", call(&w["call"])), ask, width);
            if let Some(why) = w["evaluation"]["reasoning"].as_str() {
                wrapped(&mut out, "", &format!("the evaluator: {why}"), dim(), width);
            }
            out.push(Line::styled("y: once   a: always   n and why: no", dim()));
        }
        Some(("question", w)) => {
            wrapped(&mut out, "", w["question"].as_str().unwrap_or_default(), ask, width);
            for (i, o) in w["options"].as_array().into_iter().flatten().enumerate() {
                wrapped(&mut out, "  ", &format!("{}. {}", i + 1, o.as_str().unwrap_or_default()), Style::new(), width);
            }
        }
        Some(("merge", w)) => {
            wrapped(&mut out, "", &format!("merge {} into {}?", w["branch"].as_str().unwrap_or_default(), w["base"].as_str().unwrap_or_default()), ask, width);
            wrapped(&mut out, "  ", w["stat"].as_str().unwrap_or_default(), dim(), width);
            out.push(Line::styled("y: merge   anything else: sent back with that", dim()));
        }
        Some(("budget", w)) => {
            wrapped(&mut out, "", &format!("over its budget: {} tokens, {:.2}, {} min", w["tokens"], w["cost"].as_f64().unwrap_or_default(), w["minutes"]), ask, width);
            out.push(Line::styled("y: as much again", dim()));
        }
        Some(("machine", w)) => wrapped(&mut out, "", &format!("waits for {}, which isn't connected", w["machine"].as_str().unwrap_or_default()), ask, width),
        _ => {}
    }
    out
}

fn mark(t: &Value) -> (&'static str, Style) {
    match t["state"].as_str().unwrap_or_default() {
        "running" => ("▶", Style::new().fg(Color::Green)),
        "waiting" => ("?", strong(Color::Magenta)),
        "paused" => ("‖", Style::new().fg(Color::Yellow)),
        "queued" => ("…", dim()),
        "failed" => ("✘", Style::new().fg(Color::Red)),
        "cancelled" => ("∅", dim()),
        _ => ("✓", dim()),
    }
}

fn title(t: &Value) -> String {
    t["title"].as_str().filter(|t| !t.is_empty()).map(|t| short(t, 200)).unwrap_or_else(|| format!("“{}”", short(t["prompt"].as_str().unwrap_or_default(), 60)))
}

fn list(f: &mut Frame, u: &Ui, area: Rect) {
    let row = |on: bool, mark: Span<'static>, text: String| {
        let l = Line::from(vec![mark, Span::raw(" "), Span::raw(short(&text, area.width.saturating_sub(4) as usize))]);
        if on { l.style(Style::new().add_modifier(Modifier::REVERSED)) } else { l }
    };
    let mut lines = vec![row(u.shown.is_none(), Span::raw("+"), "new task".into())];
    let mut at = 0;
    for (i, t) in u.tasks.iter().enumerate() {
        let on = t["id"].as_str() == u.shown.as_deref();
        if on {
            at = i + 1;
        }
        let (m, s) = mark(t);
        lines.push(row(on, Span::styled(m, s), title(t)));
    }
    let skip = (at + 1).saturating_sub(area.height as usize);
    f.render_widget(Paragraph::new(lines.split_off(skip)).block(Block::new().borders(Borders::RIGHT).border_style(dim())), area);
}

/// Draws it; how many lines of the conversation fit.
pub fn draw(f: &mut Frame, u: &mut Ui) -> usize {
    let area = f.area();
    let width = area.width as usize;
    let waits = waiting(u, width.saturating_sub(2));
    let most = (area.height / 3).max(1);
    let typed = clean(&u.input.text);
    let rows = |s: &str| s.split('\n').map(|l| textwrap::core::display_width(l) / width.saturating_sub(2).max(1) + 1).sum::<usize>();
    let input_rows = (rows(&typed) as u16).clamp(1, most);
    let wait_rows = (waits.len() as u16).min(most);
    let [head, main, wait, line, input, foot] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(1), Constraint::Length(wait_rows), Constraint::Length(1), Constraint::Length(input_rows), Constraint::Length(1)]).areas(area);

    let state = u.task().map(|t| {
        let on = t["machine"].as_str().unwrap_or("server");
        format!("{} · {}{}", title(t), t["state"].as_str().unwrap_or_default(), if on == u.machine { String::new() } else { format!(" · on {on}") })
    });
    let mut top = vec![Span::styled(format!("{} ", u.project), strong(Color::Cyan)), Span::styled(format!("on {}  ", u.machine), dim()), Span::raw(state.unwrap_or_default())];
    if !u.connected {
        top.push(Span::styled("  not connected: trying again", strong(Color::Red)));
    }
    f.render_widget(Line::from(top), head);

    let talk = if width >= 80 {
        let [left, right] = Layout::horizontal([Constraint::Length(30), Constraint::Min(1)]).spacing(1).areas(main);
        list(f, u, left);
        right
    } else {
        main
    };
    let mut lines = conversation(u, talk.width as usize);
    let height = talk.height as usize;
    u.up = u.up.min(lines.len().saturating_sub(height));
    let end = lines.len() - u.up;
    lines.truncate(end);
    let start = end.saturating_sub(height);
    f.render_widget(Paragraph::new(lines.split_off(start)), talk);

    f.render_widget(Paragraph::new(waits), wait);
    f.render_widget(Block::new().borders(Borders::TOP).border_style(dim()), line);

    // The typed text, wrapped by column so the cursor is where it's typed.
    let inner = width.saturating_sub(2).max(1);
    let before = clean(&u.input.text[..u.input.at]);
    let (mut shown, mut cursor) = (vec![String::new()], (0usize, 0usize));
    let mut column = 0;
    let marks: Vec<char> = typed.chars().collect();
    let at = before.chars().count();
    for (i, c) in marks.iter().copied().chain(['\n']).enumerate() {
        let w = textwrap::core::display_width(c.encode_utf8(&mut [0; 4]));
        if c != '\n' && column + w > inner {
            shown.push(String::new());
            column = 0;
        }
        if i == at {
            cursor = (shown.len() - 1, column);
        }
        if i == marks.len() {
            break;
        }
        if c == '\n' {
            shown.push(String::new());
            column = 0;
        } else {
            shown.last_mut().unwrap().push(c);
            column += w;
        }
    }
    let skip = (cursor.0 + 1).saturating_sub(input.height.max(1) as usize);
    f.render_widget(Paragraph::new(shown.iter().skip(skip).map(|l| Line::raw(format!("  {l}"))).collect::<Vec<_>>()), input);
    f.render_widget(Span::styled(">", strong(Color::Cyan)), Rect { width: 1, height: 1, ..input }.intersection(input));
    // (A window too small for it has no line to type on.)
    let at = (input.x + 2 + cursor.1 as u16, input.y + (cursor.0 - skip) as u16);
    if area.contains(at.into()) {
        f.set_cursor_position(at);
    }

    let help = if u.note.is_empty() { Line::styled("Enter send · Tab tasks · Ctrl-T new · Esc pause · Ctrl-R resume · Ctrl-X cancel · PgUp/Dn · Ctrl-C leave", dim()) } else { Line::styled(clean(&u.note), strong(Color::Yellow)) };
    f.render_widget(help, foot);
    height
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::json;

    use super::super::state::tests::{task, ui};
    use super::*;

    fn screen(u: &mut Ui, w: u16, h: u16) -> (Vec<String>, (u16, u16)) {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| {
            draw(f, u);
        })
        .unwrap();
        let at = t.get_cursor_position().unwrap();
        let b = t.backend().buffer();
        let rows = (0..h).map(|y| (0..w).map(|x| b[(x, y)].symbol()).collect::<String>().trim_end().to_string()).collect();
        (rows, (at.x, at.y))
    }

    #[test]
    fn a_conversation_and_what_it_waits_for() {
        let w = json!({"kind": "approval", "call": {"id": "c", "function": {"name": "shell__exec", "arguments": "{\"cmd\": \"git push\"}"}}});
        let mut u = ui(vec![task("1", "waiting", w), task("0", "done", json!(null))]);
        u.messages = vec![
            json!({"role": "user", "content": "Task: Task 1\nProject: x\n\ndo it"}),
            json!({"role": "user", "content": "[from hook context]\nlots"}),
            json!({"role": "assistant", "content": "Looking.", "tool_calls": [{"function": {"name": "fs__read", "arguments": "{\"path\": \"a.txt\"}"}}]}),
            json!({"role": "tool", "content": "1\n2\n3\n4\n5\n6"}),
            json!({"role": "user", "content": "[from the person] and push"}),
        ];
        let (s, _) = screen(&mut u, 100, 24);
        let all = s.join("\n");
        for want in ["site on laptop  Task 1 · waiting", "› do it", "Looking.", "→ fs.read a.txt", "… 2 more lines", "› and push", "may it? shell.exec git push", "y: once", "? Task 1", "✓ Task 0"] {
            assert!(all.contains(want), "{want:?} in\n{all}");
        }
        assert!(!all.contains("lots") && !all.contains("Project: x"), "{all}");
        u.tasks[0]["prompt"] = json!(format!("do it\n\n{}", super::super::HERE));
        assert!(!screen(&mut u, 100, 24).0.join("\n").contains("Started from a terminal"));
        // Narrow: without the list. Tiny: it doesn't panic.
        assert!(!screen(&mut u, 60, 24).0.join("\n").contains("✓ Task 0"));
        for (w, h) in [(1, 1), (5, 3), (12, 6)] {
            screen(&mut u, w, h);
        }
    }

    #[test]
    fn a_task_can_t_command_the_terminal() {
        let mut u = ui(vec![task("1", "running", json!(null))]);
        u.messages = vec![json!({"role": "tool", "content": "\u{1b}]52;c;ZXZpbA==\u{7}ok\u{1b}[2J\u{9b}31m"})];
        u.tasks[0]["title"] = json!("a\u{1b}[31mb");
        let all = screen(&mut u, 100, 12).0.join("");
        assert!(!all.chars().any(char::is_control), "{all:?}");
        assert!(all.contains("ok"));
    }

    #[test]
    fn scrolling_stops_at_the_ends_and_the_cursor_follows_what_is_typed() {
        let mut u = ui(vec![task("1", "running", json!(null))]);
        u.messages = (0..50).map(|i| json!({"role": "assistant", "content": format!("line {i}")})).collect();
        assert!(screen(&mut u, 100, 20).0.join("\n").contains("line 49"));
        u.up = 100_000;
        let s = screen(&mut u, 100, 20).0.join("\n");
        assert!(s.contains("› do it") && !s.contains("line 49") && u.up < 200, "{s}");
        u.input.insert("ab\nwörld");
        let (s, at) = screen(&mut u, 100, 20);
        assert!(s[17].ends_with("ab") && s[18].contains("wörld"), "{s:?}");
        assert_eq!(at, (7, 18));
        u.input.insert(&"x".repeat(2000));
        let (_, at) = screen(&mut u, 40, 20);
        assert!(at.0 < 40 && at.1 < 19);
    }
}
