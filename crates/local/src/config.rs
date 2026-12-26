//! config.hcl: which reagent this machine serves, the folders it may use
//! here, what's denied. The machine's owner's; the server can't change it.
//! The token is in a file of its own next to it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use reagent_machine::limits::Limits;
use serde::Deserialize;

/// Denied to the file tools when the config doesn't say.
pub const DENY: [&str; 3] = ["~/.ssh/**", "~/.gnupg/**", "~/.aws/**"];

const NEW: &str = r#"# This machine, served to a reagent elsewhere. Read again when it changes.
# folder "/path" {}: a folder reagent may use (`reagent-local add` adds one);
# with { project = "site" }, the checkout of that project here.

deny {
  # For the file tools. A command can still read what you can.
  paths    = ["~/.ssh/**", "~/.gnupg/**", "~/.aws/**"]
  # Judged piece by piece: "sudo *" also stops `make && sudo make install`.
  commands = ["sudo *"]
}

"#;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub server: Option<String>,
    #[serde(default)]
    pub folder: BTreeMap<String, Folder>,
    #[serde(default)]
    pub deny: Deny,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Folder {
    /// The reagent project it's a checkout of.
    pub project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deny {
    #[serde(default = "deny_paths")]
    pub paths: Vec<String>,
    #[serde(default)]
    pub commands: Vec<String>,
}

fn deny_paths() -> Vec<String> {
    DENY.map(String::from).to_vec()
}

impl Default for Deny {
    fn default() -> Self {
        Deny { paths: deny_paths(), commands: vec![] }
    }
}

/// Where reagent-local keeps things.
#[derive(Debug, Clone)]
pub struct Paths {
    /// config.hcl and token.
    pub config: PathBuf,
    /// The supervisor's jobs, worktrees, scratchpads.
    pub data: PathBuf,
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// A string as HCL has it.
fn quoted(s: &str) -> String {
    serde_json::to_string(s).unwrap().replace("${", "$${").replace("%{", "%%{")
}

fn write(file: &Path, text: &str) -> anyhow::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::create_dir_all(file.parent().unwrap())?;
    // Whole or not at all, and its owner's only.
    let new = file.with_extension("new");
    let _ = std::fs::remove_file(&new);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&new, file)?;
    Ok(())
}

impl Paths {
    /// `REAGENT_LOCAL_CONFIG` and `REAGENT_LOCAL_DATA`, else the platform's folders.
    pub fn find() -> anyhow::Result<Paths> {
        let dirs = directories::ProjectDirs::from("", "", "reagent-local");
        let dir = |var: &str, d: Option<&Path>| std::env::var_os(var).map(PathBuf::from).or(d.map(Into::into)).ok_or_else(|| anyhow::anyhow!("no home folder: set {var}"));
        Ok(Paths { config: dir("REAGENT_LOCAL_CONFIG", dirs.as_ref().map(|d| d.config_dir()))?, data: dir("REAGENT_LOCAL_DATA", dirs.as_ref().map(|d| d.data_dir()))? })
    }

    pub fn file(&self) -> PathBuf {
        self.config.join("config.hcl")
    }

    pub fn token_file(&self) -> PathBuf {
        self.config.join("token")
    }

    /// The person's own token, for the terminal interface.
    pub fn device_file(&self) -> PathBuf {
        self.config.join("device")
    }

    pub fn device(&self) -> Option<String> {
        std::fs::read_to_string(self.device_file()).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
    }

    pub fn keep_device(&self, token: &str) -> anyhow::Result<()> {
        write(&self.device_file(), token)
    }

    /// The registered folder `dir` is in, and its project.
    pub fn project_of(&self, c: &Config, dir: &Path) -> Option<(PathBuf, String)> {
        let dir = std::fs::canonicalize(dir).ok()?;
        self.folders(c).into_iter().filter(|f| dir.starts_with(&f.path)).max_by_key(|f| f.path.components().count()).and_then(|f| Some((f.path, f.project?)))
    }

    pub fn token(&self) -> anyhow::Result<String> {
        std::fs::read_to_string(self.token_file()).map(|t| t.trim().to_string()).map_err(|_| anyhow::anyhow!("not signed in: reagent-local login <reagent's URL>"))
    }

    fn text(&self) -> anyhow::Result<String> {
        match std::fs::read_to_string(self.file()) {
            Ok(t) => Ok(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(NEW.into()),
            Err(e) => Err(anyhow::anyhow!("{}: {e}", self.file().display())),
        }
    }

    pub fn load(&self) -> anyhow::Result<Config> {
        self.parse(&self.text()?)
    }

    fn parse(&self, text: &str) -> anyhow::Result<Config> {
        hcl::from_str(text).map_err(|e| anyhow::anyhow!("{}: {e}", self.file().display()))
    }

    /// What the server may do here: the config's folders, and reagent-local's own.
    pub fn limits(&self, c: &Config) -> Result<Limits, String> {
        let mut folders: Vec<PathBuf> = c.folder.keys().map(|f| expand(f)).collect();
        folders.extend([self.worktrees(), self.scratch()]);
        let mut paths = c.deny.paths.clone();
        // Never these, whatever is registered.
        let own = |p: PathBuf| globset::escape(&std::fs::canonicalize(&p).unwrap_or(p).display().to_string());
        paths.extend([own(self.file()), own(self.token_file()), own(self.device_file())]);
        // The device's token acts as the person: a command that names its folder isn't run (one that means to find it can).
        let mut commands = c.deny.commands.clone();
        commands.push(format!("*{}*", globset::escape(&self.config.display().to_string())));
        Limits::new(&folders, &paths, &commands, home().as_deref())
    }

    pub fn worktrees(&self) -> PathBuf {
        self.data.join("worktrees")
    }

    pub fn scratch(&self) -> PathBuf {
        self.data.join("scratch")
    }

    /// Signs in: the server's address and the token.
    pub fn sign_in(&self, server: &str, token: &str) -> anyhow::Result<()> {
        let text = self.text()?;
        let line = format!("server = {}", quoted(server));
        let is = |l: &str| l.split_once('=').is_some_and(|(k, _)| k.trim() == "server");
        let new = if text.lines().any(is) { text.lines().map(|l| if is(l) { line.as_str() } else { l }).collect::<Vec<_>>().join("\n") + "\n" } else { format!("{line}\n{text}") };
        anyhow::ensure!(self.parse(&new)?.server.as_deref() == Some(server), "{} has its server written in a way this can't change: edit it", self.file().display());
        write(&self.token_file(), token)?;
        write(&self.file(), &new)
    }

    /// The folders, as reagent is told of them.
    pub fn folders(&self, c: &Config) -> Vec<reagent_machine::Folder> {
        c.folder
            .iter()
            .map(|(k, f)| {
                let p = expand(k);
                reagent_machine::Folder { path: std::fs::canonicalize(&p).unwrap_or(p), project: f.project.clone() }
            })
            .collect()
    }

    /// Registers a folder (as a project's checkout); false: it was already.
    pub fn add(&self, folder: &Path, project: Option<&str>) -> anyhow::Result<(PathBuf, bool)> {
        let f = std::fs::canonicalize(folder).map_err(|e| anyhow::anyhow!("{}: {e}", folder.display()))?;
        anyhow::ensure!(f.is_dir(), "{} isn't a folder", f.display());
        anyhow::ensure!(f.parent().is_some(), "not the whole disk: register the folders it's about");
        let name = f.to_str().ok_or_else(|| anyhow::anyhow!("{} isn't UTF-8", f.display()))?;
        let mut text = self.text()?;
        if let Some((_, old)) = self.parse(&text)?.folder.iter().find(|(k, _)| same(k, &f)) {
            if project.is_none() || old.project.as_deref() == project {
                return Ok((f, false));
            }
            self.remove(&f)?;
            text = self.text()?;
        }
        let body = project.map(|p| format!(" project = {} ", quoted(p))).unwrap_or_default();
        let new = format!("{}{}folder {} {{{body}}}\n", text, if text.ends_with('\n') { "" } else { "\n" }, quoted(name));
        self.parse(&new)?;
        write(&self.file(), &new)?;
        Ok((f, true))
    }

    pub fn remove(&self, folder: &Path) -> anyhow::Result<PathBuf> {
        // It may be gone from the disk.
        let f = std::fs::canonicalize(folder).or_else(|_| std::path::absolute(folder))?;
        let text = self.text()?;
        let old = self.parse(&text)?;
        let Some(key) = old.folder.keys().find(|k| same(k, &f)) else { anyhow::bail!("{} isn't registered (reagent-local list)", f.display()) };
        let start = format!("folder {}", quoted(key));
        let new: String = text.lines().filter(|l| !l.trim_start().starts_with(&start)).map(|l| format!("{l}\n")).collect();
        let left = self.parse(&new).ok().filter(|c| c.folder.len() + 1 == old.folder.len() && !c.folder.contains_key(key));
        anyhow::ensure!(left.is_some(), "{} has it written in a way this can't change: edit it", self.file().display());
        write(&self.file(), &new)?;
        Ok(f)
    }
}

/// A folder as the config names it.
pub fn expand(f: &str) -> PathBuf {
    match (f.strip_prefix("~/"), home()) {
        (Some(rest), Some(h)) => h.join(rest),
        (None, Some(h)) if f == "~" => h,
        _ => PathBuf::from(f),
    }
}

fn same(key: &str, f: &Path) -> bool {
    let k = expand(key);
    k == f || std::fs::canonicalize(&k).is_ok_and(|k| k == f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_config_is_made_changed_and_kept() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let p = Paths { config: root.join("config"), data: root.join("data") };
        let site = root.join("a \"b\" ${c}");
        std::fs::create_dir_all(&site).unwrap();
        assert!(p.token().is_err());
        p.sign_in("https://one.example", "rgm_1").unwrap();
        assert_eq!(p.token().unwrap(), "rgm_1");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(p.token_file()).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(p.add(&site, None).unwrap().1 && !p.add(&site, None).unwrap().1, "once");
        assert!(p.add(&site, Some("site")).unwrap().1 && !p.add(&site, None).unwrap().1, "it says of which project now");
        assert_eq!(p.folders(&p.load().unwrap()), [reagent_machine::Folder { path: site.clone(), project: Some("site".into()) }]);
        let by_hand = std::fs::read_to_string(p.file()).unwrap() + "# mine\n";
        std::fs::write(p.file(), by_hand).unwrap();
        p.sign_in("https://two.example", "rgm_2").unwrap();
        let c = p.load().unwrap();
        assert_eq!((c.server.as_deref(), c.folder.len(), c.deny.commands.as_slice()), (Some("https://two.example"), 1, &["sudo *".to_string()][..]));
        assert_eq!(c.deny.paths, DENY);
        let l = p.limits(&c).unwrap();
        assert!(l.place(&site.join("x")).is_ok() && l.place(&p.worktrees().join("site/x")).is_ok());
        assert!(l.place(&root).is_err() && l.place(&p.file()).is_err());
        std::fs::remove_dir(&site).unwrap();
        p.remove(&site).unwrap();
        assert!(p.load().unwrap().folder.is_empty() && p.remove(&site).is_err());
        assert!(std::fs::read_to_string(p.file()).unwrap().contains("# mine"), "what was written by hand stays");
        // The config and the token stay denied when the folder they're in is registered.
        p.add(&root, None).unwrap();
        let l = p.limits(&p.load().unwrap()).unwrap();
        assert!(l.place(&root.join("else")).is_ok() && l.place(&p.token_file()).is_err() && l.place(&p.file()).is_err());
        p.keep_device("rgd_1").unwrap();
        assert!(p.limits(&p.load().unwrap()).unwrap().place(&p.device_file()).is_err());
        assert!(l.command(&format!("cat {}", p.device_file().display())).is_err() && l.command("cat x").is_ok());
        std::fs::create_dir_all(root.join("in/sub")).unwrap();
        p.add(&root.join("in"), Some("inner")).unwrap();
        assert_eq!(p.project_of(&p.load().unwrap(), &root.join("in/sub")), Some((root.join("in"), "inner".into())));
        assert_eq!(p.project_of(&p.load().unwrap(), &root), None, "registered, for no project");
        assert!(p.add(Path::new("/"), None).is_err());
        assert!(p.parse("servr = \"x\"").is_err(), "a typo is an error");
    }
}
