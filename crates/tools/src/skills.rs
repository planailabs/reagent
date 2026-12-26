//! The skills a task sees: reagent's own (built in), its checkout's
//! (`reagent_machine::skills`) and the global places'.

use std::path::{Path, PathBuf};

pub use reagent_machine::skills::{Skill, in_checkout, in_places, load, parse};

/// The global skills folders, in order: the generic one, Claude Code's,
/// Codex's (`$CODEX_HOME/skills`, else `~/.codex/skills`), reagent's own.
pub fn global_places(home: Option<&Path>, codex_home: Option<&Path>, data: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    if let Some(h) = home {
        out.push(h.join(".agents/skills"));
        out.push(h.join(".claude/skills"));
    }
    match (codex_home, home) {
        (Some(c), _) => out.push(c.join("skills")),
        (None, Some(h)) => out.push(h.join(".codex/skills")),
        _ => {}
    }
    out.push(data.join("skills"));
    out
}

/// reagent's own documentation, built in (`crates/tools/system-skills`).
#[derive(rust_embed::Embed)]
#[folder = "system-skills"]
struct System;

/// Writes the system skills into `dir` (as they are in this build; what was
/// there before goes), so they're read like any other skill.
pub fn write_system(dir: &Path) -> std::io::Result<()> {
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    for f in System::iter() {
        let path = dir.join(f.as_ref());
        std::fs::create_dir_all(path.parent().unwrap_or(dir))?;
        std::fs::write(&path, System::get(&f).map(|e| e.data).unwrap_or_default())?;
    }
    Ok(())
}

/// A system skill's text (its SKILL.md), from the build.
pub fn system_text(name: &str) -> Option<String> {
    System::get(&format!("{name}/SKILL.md")).map(|f| String::from_utf8_lossy(&f.data).into_owned())
}

/// The system skills: name, description and body.
pub fn system() -> Vec<(String, String, String)> {
    let mut out: Vec<(String, String, String)> = System::iter()
        .filter(|f| f.ends_with("/SKILL.md"))
        .filter_map(|f| {
            let text = String::from_utf8_lossy(&System::get(&f)?.data).into_owned();
            let (name, description, body) = parse(&text);
            Some((name.unwrap_or_else(|| f.trim_end_matches("/SKILL.md").to_string()), description.unwrap_or_default(), body))
        })
        .collect();
    // The overview first, then by name.
    out.sort_by_key(|(n, _, _)| (n != "reagent", n.clone()));
    out
}

/// The skills a task sees, the first winning on a name: reagent's own
/// (system), its checkout's (`own`), then the global places'.
pub fn discover(own: Vec<Skill>, global: &[PathBuf], system_dir: Option<&Path>) -> Vec<Skill> {
    let mut out: Vec<Skill> = vec![];
    if let Some(dir) = system_dir {
        for (name, description, _) in system() {
            out.push(Skill { dir: dir.join(&name), name, description, source: "system".into() });
        }
    }
    for s in own.into_iter().chain(in_places(global)) {
        if !out.iter().any(|o| o.name == s.name) {
            out.push(s);
        }
    }
    out
}

/// One line per skill, for the context.
pub fn listing(skills: &[Skill]) -> String {
    skills.iter().map(|s| format!("- {} — {}", s.name, s.description.lines().next().unwrap_or(""))).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(base: &Path, sub: &str, name: &str, desc: &str) {
        let d = base.join(sub).join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("SKILL.md"), format!("---\nname: {name}\ndescription: {desc}\n---\n\n# {name}\n\nDo the {name} thing.\n")).unwrap();
    }

    #[test]
    fn nearest_wins_and_all_places_count() {
        let t = tempfile::tempdir().unwrap();
        let (wt, proj, global) = (t.path().join("wt"), t.path().join("proj"), t.path().join("home/.agents/skills"));
        skill(&proj, ".agents/skills", "deploy", "ship it (project)");
        skill(&proj, ".agent/skills", "lint", "check style");
        skill(&proj, ".claude/skills", "rebase", "rebase the fork");
        skill(&proj, ".codex/skills", "triage", "sort issues");
        skill(&wt, ".agents/skills", "deploy", "ship it (worktree)");
        std::fs::create_dir_all(&global).unwrap();
        skill(&global, "", "deploy", "ship it (global)");
        skill(&global, "", "review", "review code");
        let found = discover(in_checkout(&wt, &proj), &[global.clone()], None);
        let by = |n: &str| found.iter().find(|s| s.name == n).unwrap().clone();
        assert_eq!(found.len(), 5, "{found:?}");
        assert_eq!(by("triage").source, "project", ".codex/skills count too");
        assert_eq!(by("rebase").source, "project", ".claude/skills count too");
        assert_eq!((by("deploy").description.as_str(), by("deploy").source.as_str()), ("ship it (worktree)", "worktree"));
        assert_eq!(by("lint").source, "project");
        assert_eq!(by("review").source, "global");
        std::fs::write(by("deploy").dir.join("run.sh"), "echo hi").unwrap();
        let (body, files) = load(&by("deploy").dir).unwrap();
        assert!(body.starts_with("# deploy") && body.contains("Do the deploy thing."), "{body}");
        assert_eq!(files, ["run.sh"]);
        assert!(listing(&found).contains("- review — review code"));
    }

    #[test]
    fn system_skills_are_built_in_and_win() {
        let t = tempfile::tempdir().unwrap();
        let sys = t.path().join("system-skills");
        write_system(&sys).unwrap();
        skill(t.path(), ".agents/skills", "reagent-tasks", "a project's own of that name");
        let found = discover(in_checkout(t.path(), t.path()), &[], Some(&sys));
        assert_eq!(found[0].name, "reagent", "the overview first");
        let tasks = found.iter().find(|s| s.name == "reagent-tasks").unwrap();
        assert_eq!(tasks.source, "system", "a system skill's name is taken");
        let (body, _) = load(&tasks.dir).unwrap();
        assert!(body.contains("# Tasks"));
        for (name, description, body) in system() {
            assert!(name.starts_with("reagent") && !description.is_empty() && body.len() > 200, "{name}");
            // Every skill another names exists.
            for r in regex::Regex::new(r"`(reagent-[a-z-]+)`").unwrap().captures_iter(&body) {
                // (reagent-local is the program on another machine.)
                assert!(&r[1] == "reagent-local" || system_text(&r[1]).is_some(), "{name} names {}", &r[1]);
            }
        }
        assert!(system_text("nope").is_none());
    }

    #[test]
    fn global_places_include_claude_and_codex() {
        let (h, d) = (Path::new("/home/u"), Path::new("/data"));
        assert_eq!(global_places(Some(h), None, d), ["/home/u/.agents/skills", "/home/u/.claude/skills", "/home/u/.codex/skills", "/data/skills"].map(PathBuf::from));
        assert_eq!(global_places(Some(h), Some(Path::new("/opt/codex")), d)[2], PathBuf::from("/opt/codex/skills"), "CODEX_HOME wins");
        assert_eq!(global_places(None, None, d), [PathBuf::from("/data/skills")]);
        // A skill in Claude Code's global folder is found.
        let t = tempfile::tempdir().unwrap();
        let places = global_places(Some(t.path()), None, &t.path().join("data"));
        skill(&t.path().join(".claude/skills"), "", "review", "review code");
        let found = discover(vec![], &places, None);
        assert_eq!((found[0].name.as_str(), found[0].source.as_str()), ("review", "global"));
    }

    #[test]
    fn frontmatter_is_optional() {
        assert_eq!(parse("---\nname: x\ndescription: \"y: z\"\n---\nbody\n"), (Some("x".into()), Some("y: z".into()), "body\n".into()));
        assert_eq!(parse("# Plain\ntext"), (None, None, "# Plain\ntext".into()));
    }
}
