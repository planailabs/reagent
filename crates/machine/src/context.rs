//! What a checkout says to the task working in it: its `AGENTS.md` files,
//! rules and skills, read at once.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::rules::{self, Rule};
use crate::skills::{self, Skill};

/// Whose context: the working directory, the project's folder, the paths the task touched.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextQuery {
    pub cwd: PathBuf,
    pub project: PathBuf,
    pub touched: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Doc {
    pub path: PathBuf,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Context {
    /// The working directory's `AGENTS.md`, else the project folder's.
    pub agents: Option<Doc>,
    /// Subfolders' over the touched paths, shallowest first.
    pub nested: Vec<Doc>,
    pub rules: Vec<Rule>,
    pub skills: Vec<Skill>,
}

fn doc(path: PathBuf) -> Option<Doc> {
    std::fs::read_to_string(&path).ok().map(|text| Doc { path, text })
}

/// Reads it, here.
pub fn read(q: &ContextQuery) -> Context {
    let (cwd, project): (&Path, &Path) = (&q.cwd, &q.project);
    Context {
        agents: [cwd, project].into_iter().find_map(|d| doc(d.join("AGENTS.md"))),
        nested: rules::nested_agents(&q.touched, cwd, project).into_iter().filter_map(doc).collect(),
        rules: rules::discover(cwd, project, &[]),
        skills: skills::in_checkout(cwd, project),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worktree_s_own_come_first() {
        let t = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let p = t.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        write("proj/AGENTS.md", "project");
        write("proj/.agents/rules/tone.md", "loud");
        write("proj/.agents/rules/more.md", "more");
        write("proj/.agents/skills/ship/SKILL.md", "---\nname: ship\ndescription: old\n---\nx");
        write("wt/ui/AGENTS.md", "ui");
        write("wt/.agents/rules/tone.md", "brief");
        write("wt/.agents/skills/ship/SKILL.md", "---\nname: ship\ndescription: new\n---\nx");
        let q = ContextQuery { cwd: t.path().join("wt"), project: t.path().join("proj"), touched: vec!["ui/app.js".into()] };
        let c = read(&q);
        // As another machine would send it.
        let c: Context = serde_json::from_value(serde_json::to_value(c).unwrap()).unwrap();
        assert_eq!(c.agents.unwrap().text, "project", "the worktree has none");
        assert_eq!(c.nested.iter().map(|d| d.text.as_str()).collect::<Vec<_>>(), ["ui"]);
        assert_eq!(c.rules.iter().map(|r| r.body.as_str()).collect::<Vec<_>>(), ["brief", "more"]);
        assert_eq!((c.skills.len(), c.skills[0].description.as_str(), c.skills[0].source.as_str()), (1, "new", "worktree"));
    }
}
