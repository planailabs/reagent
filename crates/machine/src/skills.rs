//! Agent skills: `<dir>/<place>/<name>/SKILL.md` with `<place>` one of
//! `.agents/skills`, `.agent/skills`, Claude Code's `.claude/skills` and
//! Codex's `.codex/skills`; frontmatter `name` and `description`, then the
//! instructions; the folder may hold scripts and references.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// The skill's folder.
    pub dir: PathBuf,
    /// Where it was found: worktree, project or global.
    pub source: String,
}

#[derive(serde::Deserialize)]
struct Front {
    name: Option<String>,
    description: Option<String>,
}

/// A `SKILL.md`'s frontmatter and body.
pub fn parse(text: &str) -> (Option<String>, Option<String>, String) {
    let t = text.trim_start_matches('\u{feff}');
    if let Some(rest) = t.strip_prefix("---") {
        let rest = rest.trim_start_matches(['\r', '\n']);
        if let Some(end) = rest.find("\n---") {
            let front: Option<Front> = serde_yaml::from_str(&rest[..end]).ok();
            let body = rest[end + 4..].trim_start_matches(['-']).trim_start_matches(['\r', '\n']).to_string();
            return match front {
                Some(f) => (f.name, f.description, body),
                None => (None, None, body),
            };
        }
    }
    (None, None, t.to_string())
}

fn found_in(base: &Path, source: &str) -> Vec<Skill> {
    let mut out = vec![];
    for sub in [".agents/skills", ".agent/skills", ".claude/skills", ".codex/skills"] {
        let Ok(rd) = std::fs::read_dir(base.join(sub)) else { continue };
        let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.join("SKILL.md").is_file()).collect();
        dirs.sort();
        for dir in dirs {
            let Ok(text) = std::fs::read_to_string(dir.join("SKILL.md")) else { continue };
            let (name, description, body) = parse(&text);
            let name = name.unwrap_or_else(|| dir.file_name().unwrap().to_string_lossy().into_owned());
            let description = description.unwrap_or_else(|| body.lines().find(|l| !l.trim().is_empty() && !l.starts_with('#')).unwrap_or("").chars().take(200).collect());
            out.push(Skill { name, description, dir, source: source.into() });
        }
    }
    out
}

/// The skills of a checkout: the working directory's (a worktree), then the
/// project folder's, the nearer winning on a name.
pub fn in_checkout(cwd: &Path, project: &Path) -> Vec<Skill> {
    let mut out = if cwd == project { vec![] } else { found_in(cwd, "worktree") };
    out.extend(found_in(project, "project"));
    let mut names = std::collections::HashSet::new();
    out.retain(|s| names.insert(s.name.clone()));
    out
}

/// The skills in global places, the first winning on a name.
pub fn in_places(global: &[PathBuf]) -> Vec<Skill> {
    let mut out: Vec<Skill> = vec![];
    for g in global {
        // A global place is the skills folder itself (~/.agents/skills) or holds one.
        let mut here = found_in(g, "global");
        if let Ok(rd) = std::fs::read_dir(g) {
            let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.join("SKILL.md").is_file()).collect();
            dirs.sort();
            for dir in dirs {
                let Ok(text) = std::fs::read_to_string(dir.join("SKILL.md")) else { continue };
                let (name, description, body) = parse(&text);
                let name = name.unwrap_or_else(|| dir.file_name().unwrap().to_string_lossy().into_owned());
                let description = description.unwrap_or_else(|| body.lines().find(|l| !l.trim().is_empty()).unwrap_or("").chars().take(200).collect());
                here.push(Skill { name, description, dir, source: "global".into() });
            }
        }
        for s in here {
            if !out.iter().any(|o| o.name == s.name) {
                out.push(s);
            }
        }
    }
    out
}

/// The instructions of the skill in `dir` and its other files (relative paths).
pub fn load(dir: &Path) -> Result<(String, Vec<String>), String> {
    let text = std::fs::read_to_string(dir.join("SKILL.md")).map_err(|e| e.to_string())?;
    let (_, _, body) = parse(&text);
    let mut files: Vec<String> = ignore::WalkBuilder::new(dir)
        .hidden(false)
        .build()
        .flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .filter_map(|e| e.path().strip_prefix(dir).ok().map(|p| p.display().to_string()))
        .filter(|p| p != "SKILL.md")
        .collect();
    files.sort();
    Ok((body, files))
}

