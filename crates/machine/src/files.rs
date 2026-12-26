//! Files: read, write, edit, grep, glob, ls, inside the places a call may reach.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::edit::Edit;
use crate::limits::Limits;

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Read {
    /// Relative to your working directory, or absolute.
    pub path: String,
    /// The first line (default 1).
    pub from: Option<usize>,
    /// The last line (default: 400 lines on).
    pub to: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Write {
    pub path: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct EditArgs {
    pub path: String,
    #[serde(flatten)]
    pub edit: Edit,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Grep {
    /// A regular expression (case-insensitive unless it has capitals).
    pub pattern: String,
    /// A folder or file to search (default: your working directory).
    pub path: Option<String>,
    /// Only files matching this glob (`*.rs`, `src/**/*.ts`).
    pub glob: Option<String>,
    /// Lines around each match (default 0, at most 5).
    pub context: Option<usize>,
    pub page: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GlobArgs {
    /// `**/*.rs`, `src/*/mod.rs`, …
    pub pattern: String,
    /// Where to look (default: your working directory).
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Ls {
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileOp {
    Read(Read),
    Write(Write),
    Edit(EditArgs),
    Grep(Grep),
    Glob(GlobArgs),
    Ls(Ls),
    /// Only where a path really is (a command's working directory).
    Locate(String),
}

impl FileOp {
    fn path(&self) -> &str {
        match self {
            FileOp::Read(a) => &a.path,
            FileOp::Write(a) => &a.path,
            FileOp::Edit(a) => &a.path,
            FileOp::Grep(a) => a.path.as_deref().unwrap_or("."),
            FileOp::Glob(a) => a.path.as_deref().unwrap_or("."),
            FileOp::Ls(a) => a.path.as_deref().unwrap_or("."),
            FileOp::Locate(p) => p,
        }
    }

    /// It changes something.
    pub fn writes(&self) -> bool {
        matches!(self, FileOp::Write(_) | FileOp::Edit(_))
    }
}

/// An operation, where relative paths start, and the places it may reach.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileCall {
    pub cwd: PathBuf,
    pub roots: Vec<PathBuf>,
    pub op: FileOp,
}

/// Why an operation wasn't done.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refused {
    /// Its path (as it really is, symlinks followed) is in none of the places; nothing was touched.
    Outside(PathBuf),
    Failed(String),
}

/// Does it, here, as far as this machine lets it.
pub fn run(c: &FileCall, limits: &Limits) -> Result<String, Refused> {
    let path = locate(&c.cwd, &c.roots, c.op.path()).map_err(Refused::Outside)?;
    limits.path(&path).map_err(Refused::Failed)?;
    match &c.op {
        FileOp::Read(a) => read(&path, a),
        FileOp::Write(a) => write(&path, a),
        FileOp::Edit(a) => edit(&path, a),
        FileOp::Grep(a) => grep(&path, a, limits),
        FileOp::Glob(a) => glob(&path, a, limits),
        FileOp::Ls(_) => ls(&path),
        FileOp::Locate(_) => Ok(path.display().to_string()),
    }
    .map_err(Refused::Failed)
}

/// Where `path` (relative to `cwd`) really is; an error with that when it's in none of `roots`.
fn locate(cwd: &Path, roots: &[PathBuf], path: &str) -> Result<PathBuf, PathBuf> {
    // An absolute path replaces the working directory (join).
    let full = real(&normalize(&cwd.join(path.trim())));
    if roots.iter().any(|r| full.starts_with(real(&normalize(r)))) { Ok(full) } else { Err(full) }
}

/// `p` without `.` and `..` (lexically).
pub(crate) fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

/// Resolves symlinks of the part that exists (so a link can't lead out).
pub(crate) fn real(p: &Path) -> PathBuf {
    let mut existing = p.to_path_buf();
    let mut rest = vec![];
    while !existing.exists() {
        match (existing.file_name().map(|f| f.to_os_string()), existing.parent()) {
            (Some(f), Some(parent)) => {
                rest.push(f);
                existing = parent.to_path_buf();
            }
            _ => return p.to_path_buf(),
        }
    }
    let mut out = std::fs::canonicalize(&existing).unwrap_or(existing);
    for f in rest.into_iter().rev() {
        out.push(f);
    }
    out
}

const READ_LINES: usize = 400;
const MAX_FILE: u64 = 20 * 1024 * 1024;

fn text_of(bytes: &[u8], path: &std::path::Path) -> Result<String, String> {
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return Err(format!("{} looks binary: not shown", path.display()));
    }
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

/// Files under `root` (respecting .gitignore), as paths relative to it.
fn walk(root: &std::path::Path, limits: &Limits) -> impl Iterator<Item = ignore::DirEntry> {
    ignore::WalkBuilder::new(root).hidden(false).filter_entry(|e| e.file_name() != ".git").build().flatten().filter(|e| e.file_type().is_some_and(|t| t.is_file())).filter(move |e| !limits.denied(e.path()))
}

fn read(path: &Path, a: &Read) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", a.path))?;
    if meta.is_dir() {
        return Err(format!("{} is a folder: fs.ls lists it", a.path));
    }
    if meta.len() > MAX_FILE {
        return Err(format!("{} is {} MB: read parts with shell.exec (sed -n, head)", a.path, meta.len() / 1_000_000));
    }
    let text = text_of(&std::fs::read(path).map_err(|e| e.to_string())?, path)?;
    let lines: Vec<&str> = text.lines().collect();
    let from = a.from.unwrap_or(1).max(1);
    if lines.is_empty() {
        return Ok(format!("({} is empty)", a.path));
    }
    if from > lines.len() {
        return Err(format!("{} has {} lines", a.path, lines.len()));
    }
    let to = a.to.unwrap_or(from + READ_LINES - 1).min(lines.len()).max(from);
    let width = to.to_string().len();
    let mut out: String = (from..=to).map(|n| format!("{n:>width$}│{}\n", lines[n - 1])).collect();
    if to < lines.len() {
        out.push_str(&more(format!("lines {from}-{to} of {}; fs.read(path: {:?}, from: {}) reads on", lines.len(), a.path, to + 1)));
    } else {
        out.push_str(&more(format!("lines {from}-{to} of {}: the end", lines.len())));
    }
    Ok(out)
}

fn write(path: &Path, a: &Write) -> Result<String, String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let existed = path.exists();
    std::fs::write(path, &a.text).map_err(|e| e.to_string())?;
    Ok(format!("{} {} ({} lines)", if existed { "replaced" } else { "wrote" }, a.path, a.text.lines().count()))
}

fn edit(path: &Path, a: &EditArgs) -> Result<String, String> {
    let body = text_of(&std::fs::read(path).map_err(|e| format!("{}: {e}", a.path))?, path)?;
    let new = crate::edit::apply(&body, &a.edit)?;
    std::fs::write(path, &new).map_err(|e| e.to_string())?;
    Ok(format!("changed {} ({} lines now)", a.path, new.lines().count()))
}

fn grep(root: &Path, a: &Grep, limits: &Limits) -> Result<String, String> {
    let caseless = !a.pattern.chars().any(|c| c.is_uppercase());
    let re = regex::RegexBuilder::new(&a.pattern).case_insensitive(caseless).size_limit(1 << 22).build().map_err(|e| format!("bad pattern: {e}"))?;
    let glob = a.glob.as_deref().map(|g| globset::GlobBuilder::new(g).literal_separator(false).build().map(|g| g.compile_matcher())).transpose().map_err(|e| e.to_string())?;
    let ctxl = a.context.unwrap_or(0).min(5);
    let (page, per) = (a.page.unwrap_or(1).max(1), 100);
    let mut hits = vec![];
    let base = if root.is_file() { root.parent().unwrap_or(root).to_path_buf() } else { root.to_path_buf() };
    let files: Box<dyn Iterator<Item = std::path::PathBuf>> = if root.is_file() { Box::new(std::iter::once(root.to_path_buf())) } else { Box::new(walk(root, limits).map(|e| e.into_path())) };
    for f in files {
        let rel = f.strip_prefix(&base).unwrap_or(&f).display().to_string();
        if glob.as_ref().is_some_and(|g| !g.is_match(&rel) && !g.is_match(f.file_name().unwrap_or_default())) {
            continue;
        }
        if std::fs::metadata(&f).map(|m| m.len() > MAX_FILE).unwrap_or(true) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&f) else { continue };
        let Ok(text) = text_of(&bytes, &f) else { continue };
        let lines: Vec<&str> = text.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            if re.is_match(l) {
                let mut s = String::new();
                for k in i.saturating_sub(ctxl)..(i + ctxl + 1).min(lines.len()) {
                    let mark = if k == i { ':' } else { '-' };
                    let line: String = lines[k].chars().take(300).collect();
                    s.push_str(&format!("{rel}{mark}{}{mark}{line}\n", k + 1));
                }
                hits.push(s);
            }
        }
    }
    let total = hits.len();
    if total == 0 {
        return Ok(format!("no match for {:?}", a.pattern));
    }
    let pages = total.div_ceil(per);
    let page = page.min(pages);
    let mut out: String = hits.into_iter().skip((page - 1) * per).take(per).collect::<Vec<_>>().join(if ctxl > 0 { "--\n" } else { "" });
    out.push_str(&more(format!("{total} matches, page {page} of {pages}{}", if page < pages { format!("; page: {} for more", page + 1) } else { String::new() })));
    Ok(out)
}

fn glob(root: &Path, a: &GlobArgs, limits: &Limits) -> Result<String, String> {
    let g = globset::GlobBuilder::new(&a.pattern).literal_separator(true).build().map_err(|e| e.to_string())?.compile_matcher();
    let mut found: Vec<String> = walk(root, limits).filter_map(|e| e.path().strip_prefix(root).ok().map(|r| r.display().to_string())).filter(|r| g.is_match(r)).collect();
    found.sort();
    let total = found.len();
    found.truncate(500);
    let mut out = found.join("\n");
    out.push_str(&more(if total > 500 { format!("{total} files, the first 500 shown: narrow the pattern") } else { format!("{total} files") }));
    Ok(out)
}

fn ls(dir: &Path) -> Result<String, String> {
    let mut v: Vec<(bool, String, u64)> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .map(|e| {
            let m = e.metadata().ok();
            (m.as_ref().is_some_and(|m| m.is_dir()), e.file_name().to_string_lossy().into_owned(), m.map(|m| m.len()).unwrap_or(0))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut out: String = v.iter().map(|(d, n, s)| if *d { format!("{n}/\n") } else { format!("{n}  ({s} B)\n") }).collect();
    out.push_str(&more(format!("{} entries in {}", v.len(), dir.display())));
    Ok(out)
}

/// A paging note for the end of an answer.
pub fn more(note: impl std::fmt::Display) -> String {
    format!("\n[{note}]")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(d: &Path, op: serde_json::Value) -> Result<String, Refused> {
        // As another machine would get it: through JSON.
        run(&FileCall { cwd: d.into(), roots: vec![d.into()], op: serde_json::from_value(op).unwrap() }, &Limits::default())
    }

    #[test]
    fn files_are_written_changed_found_and_listed() {
        let d = tempfile::tempdir().unwrap();
        let d = d.path();
        let j = |s: serde_json::Value| call(d, s);
        assert_eq!(j(serde_json::json!({"write": {"path": "src/a.txt", "text": "one\ntwo\n"}})).unwrap(), "wrote src/a.txt (2 lines)");
        assert_eq!(j(serde_json::json!({"edit": {"path": "src/a.txt", "old": "two", "new": "three"}})).unwrap(), "changed src/a.txt (2 lines now)");
        assert!(j(serde_json::json!({"read": {"path": "src/a.txt"}})).unwrap().starts_with("1│one\n2│three\n"));
        assert!(j(serde_json::json!({"grep": {"pattern": "thr"}})).unwrap().starts_with("src/a.txt:2:three\n"));
        assert!(j(serde_json::json!({"glob": {"pattern": "**/*.txt"}})).unwrap().starts_with("src/a.txt\n"));
        assert!(j(serde_json::json!({"ls": {}})).unwrap().starts_with("src/\n"));
    }

    #[test]
    fn nothing_outside_the_places_is_touched() {
        let (d, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (d, out) = (d.path().canonicalize().unwrap(), out.path().canonicalize().unwrap());
        std::os::unix::fs::symlink(&out, d.join("link")).unwrap();
        for path in ["link/x.txt".to_string(), out.join("x.txt").display().to_string(), format!("..{}/x.txt", "/..".repeat(20))] {
            let r = call(&d, serde_json::json!({"write": {"path": path, "text": "no"}}));
            assert!(matches!(r, Err(Refused::Outside(_))), "{path}: {r:?}");
        }
        assert!(!out.join("x.txt").exists());
        // The real place is named, so a rule can allow it; then it goes.
        let Err(Refused::Outside(real)) = call(&d, serde_json::json!({"write": {"path": "link/x.txt", "text": "yes"}})) else { panic!() };
        assert_eq!(real, out.join("x.txt"));
        let op = serde_json::from_value(serde_json::json!({"write": {"path": "link/x.txt", "text": "yes"}})).unwrap();
        run(&FileCall { cwd: d, roots: vec![real.clone()], op }, &Limits::default()).unwrap();
        assert_eq!(std::fs::read_to_string(real).unwrap(), "yes");
    }
}
