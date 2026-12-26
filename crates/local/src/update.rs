//! The server's build of reagent-local for this machine, in place of this one.

use std::path::Path;

use futures::StreamExt;
use sha2::Digest;
use tokio_tungstenite::tungstenite::Message;

use crate::{Ended, open};

/// More than any build.
const MOST: usize = 200 * 1024 * 1024;

fn sha(b: &[u8]) -> String {
    sha2::Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// Puts the server's build in `exe`'s place; false: it's the same.
pub async fn update(server: &str, token: &str, exe: &Path) -> anyhow::Result<bool> {
    let target = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);
    let mut ws = match open(server, token, &format!("/api/machine/update/{target}")).await {
        Ok(ws) => ws,
        Err(Ended::Lost(e)) if e.contains("404") => anyhow::bail!("{server} has no reagent-local for {target}"),
        Err(Ended::Lost(e) | Ended::Refused(e)) => anyhow::bail!("{server}: {e}"),
    };
    let Some(Ok(Message::Text(want))) = ws.next().await else { anyhow::bail!("{server} didn't say what it sends") };
    let exe = std::fs::canonicalize(exe)?;
    if sha(&std::fs::read(&exe)?) == want.as_str() {
        return Ok(false);
    }
    let mut new = vec![];
    while let Some(m) = ws.next().await {
        match m? {
            Message::Binary(b) => new.extend_from_slice(&b),
            Message::Close(_) => break,
            _ => {}
        }
        anyhow::ensure!(new.len() <= MOST, "that's no reagent-local: more than {} MB", MOST / 1024 / 1024);
    }
    anyhow::ensure!(sha(&new) == want.as_str(), "it didn't arrive whole: nothing was changed");
    // Next to it (the same disk), tried, then in its place at once.
    let next = exe.with_file_name(format!(".{}.new", exe.file_name().unwrap_or_default().to_string_lossy()));
    let _ = std::fs::remove_file(&next);
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o755).open(&next)?;
        f.write_all(&new)?;
        f.sync_all()
    };
    write().map_err(|e| anyhow::anyhow!("{} can't be replaced: {e}", exe.display()))?;
    let runs = tokio::process::Command::new(&next).arg("--version").output().await;
    if !runs.as_ref().is_ok_and(|o| o.status.success()) {
        let _ = std::fs::remove_file(&next);
        anyhow::bail!("the server's build doesn't run here: nothing was changed");
    }
    std::fs::rename(&next, &exe)?;
    Ok(true)
}
