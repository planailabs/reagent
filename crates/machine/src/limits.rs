//! What a machine lets the server do there, whatever the server says: only
//! in the folders its owner registered, not to the paths and commands they
//! denied. Against accidents: a command can still reach what its user can.

use std::path::{Path, PathBuf};

use globset::GlobMatcher;

use crate::commands::{glob, pieces};
use crate::files::{normalize, real};

/// Without any (the default): everything goes.
#[derive(Debug, Clone, Default)]
pub struct Limits {
    folders: Option<Vec<PathBuf>>,
    paths: Vec<GlobMatcher>,
    commands: Vec<(String, GlobMatcher)>,
}

impl Limits {
    /// `~/` in a denied path is `home`.
    pub fn new(folders: &[PathBuf], paths: &[String], commands: &[String], home: Option<&Path>) -> Result<Limits, String> {
        let matcher = |p: &str| glob(p).ok_or_else(|| format!("{p:?} isn't a pattern"));
        let mut denied = vec![];
        for p in paths {
            let full = match (p.strip_prefix("~/"), home) {
                // As it really is: paths are compared with their links followed.
                (Some(rest), Some(h)) => format!("{}/{rest}", globset::escape(&real(h).display().to_string())),
                (Some(_), None) => return Err(format!("{p:?}: there's no home folder")),
                (None, _) => p.clone(),
            };
            // `x/**` is x too.
            if let Some(dir) = full.strip_suffix("/**") {
                denied.push(matcher(dir)?);
            }
            denied.push(matcher(&full)?);
        }
        let commands = commands.iter().map(|c| Ok((c.clone(), matcher(c)?))).collect::<Result<_, String>>()?;
        Ok(Limits { folders: Some(folders.iter().map(|f| real(&normalize(f))).collect()), paths: denied, commands })
    }

    /// Denied by its path, wherever it is.
    pub fn denied(&self, real: &Path) -> bool {
        self.paths.iter().any(|g| g.is_match(real))
    }

    /// May this path (as it really is) be touched?
    pub fn path(&self, real: &Path) -> Result<(), String> {
        if self.denied(real) {
            return Err(format!("{} is denied on this machine (its reagent-local config)", real.display()));
        }
        match &self.folders {
            Some(all) if !all.iter().any(|f| real.starts_with(f)) => Err(format!("{} is in none of the folders registered on this machine (`reagent-local add` there registers one)", real.display())),
            _ => Ok(()),
        }
    }

    /// The same for a path as it's written.
    pub fn place(&self, p: &Path) -> Result<(), String> {
        self.path(&real(&normalize(p)))
    }

    /// May this command line run (each piece of it)?
    pub fn command(&self, cmd: &str) -> Result<(), String> {
        for p in std::iter::once(cmd.trim().to_string()).chain(pieces(cmd)) {
            if let Some((rule, _)) = self.commands.iter().find(|(_, g)| g.is_match(&p)) {
                return Err(format!("`{p}` is denied on this machine (its reagent-local config: {rule:?})"));
            }
        }
        Ok(())
    }
}

/// A task's or a job's id, as part of a path: nothing that leads elsewhere.
pub fn id(id: &str) -> Result<(), String> {
    if !id.is_empty() && id.len() <= 100 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') { Ok(()) } else { Err(format!("{id:?} isn't an id")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_denied_paths_and_commands() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().canonicalize().unwrap();
        for d in ["code/site", ".ssh", "code2"] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        std::os::unix::fs::symlink(home.join(".ssh"), home.join("code/site/keys")).unwrap();
        let l = Limits::new(&[home.join("code")], &["~/.ssh/**".into(), "**/.env".into()], &["sudo *".into()], Some(&home)).unwrap();
        assert!(l.place(&home.join("code/site/new/file")).is_ok());
        assert!(l.place(&home.join("code2")).unwrap_err().contains("none of the folders"), "not by its first letters");
        assert!(l.place(&home.join("code/../code2")).is_err());
        assert!(l.place(&home.join("code/site/keys/id")).unwrap_err().contains("denied"), "a link into a denied folder");
        assert!(l.denied(&home.join(".ssh")) && !l.denied(&home.join(".sshx")));
        assert!(l.place(&home.join("code/site/.env")).is_err());
        assert!(l.command("make test").is_ok());
        assert!(l.command("make && sudo rm x").unwrap_err().contains("sudo rm x"));
        assert!(l.command("echo $(sudo id)").is_err());
        let all = Limits::default();
        assert!(all.place(Path::new("/etc")).is_ok() && all.command("sudo x").is_ok());
        assert!(id("j12").is_ok() && id("../j1").is_err() && id("a/b").is_err() && id("").is_err());
    }
}
