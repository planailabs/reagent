//! Command lines as rules see them: piece by piece.

use globset::{Glob, GlobBuilder};

/// A pattern over a command line or a path.
pub fn glob(p: &str) -> Option<globset::GlobMatcher> {
    // `*` crosses `/` in commands and paths alike: `cargo *` fits `cargo test -p a/b`.
    GlobBuilder::new(p).literal_separator(false).build().ok().map(|g: Glob| g.compile_matcher())
}

/// The pieces of a command line, split where another command starts.
pub fn pieces(cmd: &str) -> Vec<String> {
    let mut out = vec![];
    // Substituted commands are commands too.
    let mut subs = vec![];
    let mut rest = cmd;
    while let Some(i) = rest.find("$(") {
        let after = &rest[i + 2..];
        let end = after.find(')').unwrap_or(after.len());
        subs.push(after[..end].to_string());
        rest = &after[end.min(after.len())..];
    }
    for part in cmd.split('`').enumerate().filter(|(i, _)| i % 2 == 1).map(|(_, p)| p.to_string()) {
        subs.push(part);
    }
    let mut cur = String::new();
    let chars: Vec<char> = cmd.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
        if two == "&&" || two == "||" {
            out.push(std::mem::take(&mut cur));
            i += 2;
            continue;
        }
        // `2>&1`, `&>file`, `<&3` are redirections, not a command in the background.
        let redirect = c == '&' && (i > 0 && matches!(chars[i - 1], '>' | '<') || chars.get(i + 1) == Some(&'>'));
        if !redirect && matches!(c, ';' | '|' | '\n' | '&') {
            out.push(std::mem::take(&mut cur));
            i += 1;
            continue;
        }
        cur.push(c);
        i += 1;
    }
    out.push(cur);
    out.extend(subs.into_iter().flat_map(|s| pieces(&s)));
    out.into_iter().map(|p| p.trim().trim_start_matches('(').trim_end_matches(')').trim().to_string()).filter(|p| !p.is_empty()).collect()
}
