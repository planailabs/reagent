//! Serving always: a systemd user unit on Linux, a launchd agent on macOS.

use std::path::{Path, PathBuf};
use std::process::Command;

/// What `serve` exits with when this machine isn't let in: starting it again doesn't help.
pub const NOT_LET_IN: i32 = 3;

const UNIT: &str = "reagent-local.service";
const AGENT: &str = "ai.plan.reagent-local";
/// Kept for the service when they're set now.
const VARS: [&str; 2] = ["REAGENT_LOCAL_CONFIG", "REAGENT_LOCAL_DATA"];

fn vars() -> Vec<(&'static str, String)> {
    VARS.iter().filter_map(|v| Some((*v, std::env::var(v).ok()?))).collect()
}

/// A word of a unit file.
fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%").replace('$', "$$"))
}

fn unit(exe: &str, vars: &[(&str, String)]) -> String {
    let env: String = vars.iter().map(|(k, v)| format!("Environment={}\n", quoted(&format!("{k}={v}")).replace("$$", "$"))).collect();
    format!(
        "[Unit]\nDescription=reagent-local: serves this machine to reagent\n\n[Service]\nExecStart={} serve\n{env}Restart=always\nRestartSec=10\n# Not let in (its token, its version): again doesn't help.\nRestartPreventExitStatus={NOT_LET_IN}\n# The commands tasks run here (its supervisor's) go on when it's restarted.\nKillMode=process\n\n[Install]\nWantedBy=default.target\n",
        quoted(exe)
    )
}

fn plist(exe: &str, vars: &[(&str, String)], log: &str) -> String {
    let x = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let env: String = vars.iter().map(|(k, v)| format!("<key>{k}</key><string>{}</string>", x(v))).collect();
    // launchd has no exit code to stop at: not let in, it tries once a minute.
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n<key>Label</key><string>{AGENT}</string>\n<key>ProgramArguments</key><array><string>{}</string><string>serve</string></array>\n<key>EnvironmentVariables</key><dict>{env}</dict>\n<key>RunAtLoad</key><true/>\n<key>KeepAlive</key><true/>\n<key>ThrottleInterval</key><integer>60</integer>\n<key>AbandonProcessGroup</key><true/>\n<key>StandardErrorPath</key><string>{}</string>\n</dict></plist>\n",
        x(exe),
        x(log)
    )
}

fn home() -> anyhow::Result<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| anyhow::anyhow!("no home folder"))
}

fn file() -> anyhow::Result<PathBuf> {
    if cfg!(target_os = "macos") {
        return Ok(home()?.join("Library/LaunchAgents").join(format!("{AGENT}.plist")));
    }
    let config = std::env::var_os("XDG_CONFIG_HOME").filter(|d| !d.is_empty()).map(PathBuf::from).map_or_else(|| home().map(|h| h.join(".config")), Ok)?;
    Ok(config.join("systemd/user").join(UNIT))
}

fn run(program: &str, args: &[&str]) -> anyhow::Result<()> {
    let o = Command::new(program).args(args).output().map_err(|e| anyhow::anyhow!("{program}: {e}"))?;
    anyhow::ensure!(o.status.success(), "{program} {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim());
    Ok(())
}

fn domain() -> String {
    format!("gui/{}", nix::unistd::getuid())
}

/// Has the system run `exe serve` from now on; the file that says so.
pub fn install(exe: &Path, data: &Path) -> anyhow::Result<PathBuf> {
    let exe = exe.to_str().ok_or_else(|| anyhow::anyhow!("{} isn't UTF-8", exe.display()))?;
    let f = file()?;
    std::fs::create_dir_all(f.parent().unwrap())?;
    if cfg!(target_os = "macos") {
        std::fs::create_dir_all(data)?;
        std::fs::write(&f, plist(exe, &vars(), &data.join("serve.log").display().to_string()))?;
        // Not there yet, the first time.
        let _ = run("launchctl", &["bootout", &format!("{}/{AGENT}", domain())]);
        run("launchctl", &["bootstrap", &domain(), &f.display().to_string()])?;
    } else {
        std::fs::write(&f, unit(exe, &vars()))?;
        run("systemctl", &["--user", "daemon-reload"])?;
        run("systemctl", &["--user", "enable", UNIT])?;
        run("systemctl", &["--user", "restart", UNIT])?;
    }
    Ok(f)
}

/// Stops it and has the system forget it; false: it wasn't installed.
pub fn uninstall() -> anyhow::Result<bool> {
    let f = file()?;
    if !f.exists() {
        return Ok(false);
    }
    if cfg!(target_os = "macos") {
        let _ = run("launchctl", &["bootout", &format!("{}/{AGENT}", domain())]);
        std::fs::remove_file(&f)?;
    } else {
        run("systemctl", &["--user", "disable", "--now", UNIT])?;
        std::fs::remove_file(&f)?;
        run("systemctl", &["--user", "daemon-reload"])?;
    }
    Ok(true)
}

/// After an update: the service runs the new one. False: it isn't installed.
pub fn restart() -> anyhow::Result<bool> {
    if !file()?.exists() {
        return Ok(false);
    }
    if cfg!(target_os = "macos") {
        run("launchctl", &["kickstart", "-k", &format!("{}/{AGENT}", domain())])?;
    } else {
        run("systemctl", &["--user", "restart", UNIT])?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_files_quote_what_they_name() {
        let u = unit("/home/me/100% \"mine\"/reagent-local", &[("REAGENT_LOCAL_DATA", "/a b".into())]);
        assert!(u.contains("ExecStart=\"/home/me/100%% \\\"mine\\\"/reagent-local\" serve\n"), "{u}");
        assert!(u.contains("Environment=\"REAGENT_LOCAL_DATA=/a b\"\n") && u.contains("KillMode=process") && u.contains("RestartPreventExitStatus=3"));
        let p = plist("/a&b/reagent-local", &[], "/log");
        assert!(p.contains("<string>/a&amp;b/reagent-local</string><string>serve</string>"), "{p}");
    }
}
