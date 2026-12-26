//! A project's nix dev shell settings, for its commands (`reagent_machine::devshell`).

use std::path::Path;

pub use reagent_machine::devshell::{DevShell, sh_quote};
use reagent_store::Project;

/// The project's dev shell; none when a command opted out (`use_it` false).
pub fn of(p: &Project, use_it: bool) -> Option<DevShell> {
    use_it.then(|| DevShell { project: (&p.path).into(), mode: p.devshell.clone(), attr: p.devshell_attr.clone() })
}

/// A command line of the server's own (a trigger's, a service's) in the dev shell, or as it is.
pub fn wrap(p: &Project, cwd: &Path, cmd: &str, use_it: bool) -> String {
    of(p, use_it).map(|d| d.wrap(cwd, cmd)).unwrap_or_else(|| cmd.to_string())
}

pub fn check(devshell: &str) -> Result<(), String> {
    if ["off", "auto", "on"].contains(&devshell) { Ok(()) } else { Err("devshell: off, auto or on".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_go_into_the_dev_shell_when_it_applies() {
        let d = tempfile::tempdir().unwrap();
        let (proj, wt) = (d.path().join("proj"), d.path().join("wt"));
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        let mut p = Project::new("x", "X", &proj.display().to_string());
        assert_eq!(wrap(&p, &proj, "make", true), "make", "auto without a flake: as it is");
        std::fs::write(proj.join("flake.nix"), "{}").unwrap();
        assert_eq!(wrap(&p, &proj, "echo 'hi'", true), format!("nix develop '{}' --command sh -c 'echo '\\''hi'\\'''", proj.display()));
        assert_eq!(wrap(&p, &proj, "make", false), "make", "opted out");
        // A worktree with its own flake uses that one.
        std::fs::write(wt.join("flake.nix"), "{}").unwrap();
        assert!(wrap(&p, &wt, "make", true).contains(&format!("'{}'", wt.display())));
        p.devshell_attr = Some(".#ci".into());
        assert!(wrap(&p, &proj, "make", true).contains(&format!("'{}#ci'", proj.display())));
        p.devshell = "off".into();
        assert_eq!(wrap(&p, &proj, "make", true), "make");
        assert_eq!(of(&p, true).unwrap().wrap_terminal(&proj, None), None, "off: the user's shell");
        p.devshell = "on".into();
        assert!(of(&p, true).unwrap().wrap_terminal(&proj, None).unwrap().starts_with("nix develop "));
        assert!(check("sometimes").is_err());
        // The quoting holds against sh.
        let out = std::process::Command::new("sh").arg("-c").arg(format!("printf %s {}", sh_quote("it's \"$HOME\" `x`"))).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "it's \"$HOME\" `x`");
    }
}
