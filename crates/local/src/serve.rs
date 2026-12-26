//! Serving: connected as long as it can be, by the config as it is now.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use reagent_machine::Host;

use crate::config::{Config, Paths};
use crate::{Ended, connect};

/// This machine isn't let in: serving again doesn't help.
#[derive(Debug)]
pub struct NotLetIn(String);

impl std::fmt::Display for NotLetIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotLetIn {}

const LONGEST: Duration = Duration::from_secs(30);

/// Taken while one serves.
fn lock(p: &Paths) -> anyhow::Result<std::fs::File> {
    std::fs::create_dir_all(&p.data)?;
    Ok(std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(p.data.join("serve.lock"))?)
}

/// Whether one serves now.
pub fn running(p: &Paths) -> anyhow::Result<bool> {
    Ok(matches!(lock(p)?.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
}

/// The process that serves, if one does.
pub fn pid(p: &Paths) -> anyhow::Result<Option<i32>> {
    if !running(p)? {
        return Ok(None);
    }
    Ok(std::fs::read_to_string(p.data.join("serve.lock")).ok().and_then(|t| t.trim().parse().ok()))
}

/// Starts `exe serve` apart from this process, unless one serves already; what it says goes to a log.
pub async fn start_apart(p: &Paths, exe: &Path) -> anyhow::Result<bool> {
    use std::os::unix::process::CommandExt;
    if running(p)? {
        return Ok(false);
    }
    let log = std::fs::OpenOptions::new().create(true).append(true).open(p.data.join("serve.log"))?;
    std::process::Command::new(exe).arg("serve").env("REAGENT_LOCAL_CONFIG", &p.config).env("REAGENT_LOCAL_DATA", &p.data).stdin(std::process::Stdio::null()).stdout(log.try_clone()?).stderr(log).process_group(0).spawn()?;
    for _ in 0..100 {
        if running(p)? {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    anyhow::bail!("it didn't start serving (see {})", p.data.join("serve.log").display())
}

/// The PATH the user's login shell has: started by the system, this process has a bare one.
async fn login_path() -> Option<String> {
    let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty())?;
    // Marked: a profile may print things too.
    let ask = tokio::process::Command::new(&shell).args(["-l", "-c", "printf '\\n@path@%s@path@\\n' \"$PATH\""]).stdin(std::process::Stdio::null()).kill_on_drop(true).output();
    let out = match tokio::time::timeout(Duration::from_secs(10), ask).await {
        Ok(Ok(o)) => String::from_utf8_lossy(&o.stdout).into_owned(),
        _ => String::new(),
    };
    let path = out.split("@path@").nth(1).filter(|p| !p.is_empty()).map(String::from);
    if path.is_none() {
        tracing::warn!(shell, "the login shell didn't say its PATH: commands get this process's");
    }
    path
}

/// The config, and when its file changed.
fn stamp(p: &Paths) -> Option<std::time::SystemTime> {
    std::fs::metadata(p.file()).and_then(|m| m.modified()).ok()
}

fn apply(p: &Paths, host: &Host, c: &Config) -> anyhow::Result<()> {
    host.set_folders(p.folders(c));
    host.set_limits(p.limits(c).map_err(|e| anyhow::anyhow!("{}: {e}", p.file().display()))?);
    Ok(())
}

/// Serves this machine until it isn't let in any more (or never was). `exe` is started as the supervisor if none runs.
pub async fn serve(p: &Paths, exe: &Path) -> anyhow::Result<()> {
    let one = lock(p)?;
    one.try_lock().map_err(|_| anyhow::anyhow!("another reagent-local serves already (reagent-local status)"))?;
    // Who to stop.
    one.set_len(0)?;
    std::io::Write::write_all(&mut &one, std::process::id().to_string().as_bytes())?;
    let c = p.load()?;
    let server = c.server.clone().ok_or_else(|| anyhow::anyhow!("not signed in: reagent-local login <reagent's URL>"))?;
    let token = p.token()?;
    for d in [p.worktrees(), p.scratch()] {
        std::fs::create_dir_all(&d)?;
    }
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p.data, std::fs::Permissions::from_mode(0o700))?;
    }
    let socket = p.data.join("supervisor.sock");
    let sup = reagent_supervisor::ensure_running(exe, &p.data, &socket).await?;
    let mut host = Host::new(&p.data, &p.scratch(), sup);
    host.path = login_path().await;
    apply(p, &host, &c)?;
    let host = Arc::new(host);
    let mut read = stamp(p);
    let watch = async {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let now = stamp(p);
            if now == read {
                continue;
            }
            read = now;
            // One that can't be read: the limits stay as they were.
            match p.load().and_then(|c| apply(p, &host, &c)) {
                Ok(()) => tracing::info!("the config changed: read again"),
                Err(e) => tracing::error!(error = %e, "the config changed and can't be read: the earlier limits stay"),
            }
        }
    };
    let stay = async {
        let mut wait = Duration::from_secs(1);
        loop {
            let since = Instant::now();
            tracing::info!(server, "connecting");
            match connect(&server, &token, host.clone()).await {
                Ended::Refused(why) => return Err(NotLetIn(format!("{server} doesn't let this machine in: {why}")).into()),
                Ended::Lost(why) => {
                    if since.elapsed() > LONGEST {
                        wait = Duration::from_secs(1);
                    }
                    tracing::warn!(server, why, "not connected; again in {}s", wait.as_secs());
                }
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(LONGEST);
            // Gone meanwhile: a new one (its running jobs are lost, and it says so).
            if let Err(e) = reagent_supervisor::ensure_running(exe, &p.data, &socket).await {
                tracing::error!(error = %e, "the supervisor here doesn't run");
            }
        }
    };
    tokio::select! {
        r = stay => r,
        _ = watch => unreachable!(),
    }
}
