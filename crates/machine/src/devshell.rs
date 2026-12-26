//! Commands in a project's nix dev shell: `nix develop <flake>[#attr]
//! --command …` per command (exact, no cached environment to go stale).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// A project's dev shell settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DevShell {
    /// The project's folder.
    pub project: PathBuf,
    /// off, auto (when there's a flake.nix) or on.
    pub mode: String,
    /// Which one (`devShells.<attr>`; none: the default).
    pub attr: Option<String>,
}

/// Quotes a word for `sh`.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

impl DevShell {
    /// The flake whose dev shell a command in `cwd` runs in: the working
    /// directory's (a worktree has the branch's), else the project's; none
    /// when it's off, or auto and there's no flake.nix.
    fn flake_for(&self, cwd: &Path) -> Option<String> {
        let dir = [cwd, &self.project].into_iter().find(|d| d.join("flake.nix").is_file());
        let dir = match self.mode.as_str() {
            "off" => return None,
            "on" => dir.unwrap_or(&self.project),
            _ => dir?,
        };
        Some(match self.attr.as_deref().map(|a| a.trim().trim_start_matches(".#").trim_start_matches('#')).filter(|a| !a.is_empty()) {
            Some(attr) => format!("{}#{attr}", dir.display()),
            None => dir.display().to_string(),
        })
    }

    /// A command line run in the dev shell (or as it is: no shell).
    pub fn wrap(&self, cwd: &Path, cmd: &str) -> String {
        match self.flake_for(cwd) {
            Some(flake) => format!("nix develop {} --command sh -c {}", sh_quote(&flake), sh_quote(cmd)),
            None => cmd.to_string(),
        }
    }

    /// A terminal's command: the dev shell's (interactive) shell, or a command in it.
    pub fn wrap_terminal(&self, cwd: &Path, cmd: Option<&str>) -> Option<String> {
        match (self.flake_for(cwd), cmd) {
            (Some(_), Some(c)) => Some(self.wrap(cwd, c)),
            (Some(flake), None) => Some(format!("nix develop {}", sh_quote(&flake))),
            (None, c) => c.map(String::from),
        }
    }
}
