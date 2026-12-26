//! reagent-local: serves this machine to a reagent elsewhere, so its tasks
//! can work here.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use reagent_local::config::{Config, Paths, expand};
use reagent_local::{Ended, NotLetIn, check, install, pid, running, serve, update};

#[derive(Parser)]
#[command(name = "reagent-local", version, about = "Serves this machine to your reagent, so its tasks can work here. Alone, in a project's folder: its tasks, in the terminal")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Sign in to a reagent (asks for this machine's token: made in reagent's settings, or with `reagent machine add`).
    Login {
        /// Its address (https://reagent.example).
        url: String,
        /// Read the token from standard input.
        #[arg(long)]
        token_stdin: bool,
        /// Allow http:// to another computer: the token and everything else go unencrypted.
        #[arg(long)]
        insecure: bool,
    },
    /// Let reagent use a folder (default: this one).
    Add {
        folder: Option<PathBuf>,
        /// The reagent project (its id) this is a checkout of: its tasks can then work here.
        #[arg(long)]
        project: Option<String>,
    },
    /// Don't any more.
    Remove { folder: Option<PathBuf> },
    /// The folders reagent may use.
    List,
    /// Signed in where, and whether it's serving.
    Status,
    /// Serve this machine (stays, and reconnects).
    Serve,
    /// Stop serving (what tasks run here goes on; they wait).
    Stop,
    /// Have it served always: a systemd user unit (Linux) or a launchd agent (macOS).
    Install,
    /// Undo `install`.
    Uninstall,
    /// Take the server's build of reagent-local in place of this one.
    Update,
    /// Owns the commands and terminals; started by `serve`.
    #[command(hide = true)]
    Supervisor {
        #[arg(long)]
        stop: bool,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let p = Paths::find()?;
    let Some(cmd) = cli.cmd else { return reagent_local::tui::run(&p, &std::env::current_exe()?, &std::env::current_dir()?).await };
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())).with_writer(std::io::stderr).init();
    let here = |f: Option<PathBuf>| f.map_or_else(std::env::current_dir, Ok);
    match cmd {
        Cmd::Login { url, token_stdin, insecure } => login(&p, url.trim_end_matches('/'), token_stdin, insecure).await,
        Cmd::Add { folder, project } => {
            let (f, new) = p.add(&here(folder)?, project.as_deref())?;
            println!("{} {}", if new { "registered" } else { "registered already:" }, f.display());
            Ok(())
        }
        Cmd::Remove { folder } => {
            println!("removed {} (its files stay)", p.remove(&here(folder)?)?.display());
            Ok(())
        }
        Cmd::List => {
            let c = p.load()?;
            if c.folder.is_empty() {
                println!("no folders: `reagent-local add` in one registers it");
            }
            for (f, c) in &c.folder {
                println!("{f}{}{}", c.project.as_deref().map(|p| format!("  (project {p})")).unwrap_or_default(), if expand(f).is_dir() { "" } else { "  (gone)" });
            }
            Ok(())
        }
        Cmd::Status => {
            let Config { server, folder, .. } = p.load()?;
            println!("reagent:  {}", server.as_deref().unwrap_or("not signed in"));
            println!("serving:  {}", if running(&p)? { "yes" } else { "no" });
            println!("folders:  {}", folder.len());
            println!("config:   {}", p.file().display());
            println!("data:     {}", p.data.display());
            Ok(())
        }
        Cmd::Serve => {
            let exe = std::env::current_exe()?;
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
            // Commands go on: the supervisor owns them.
            tokio::select! {
                r = serve(&p, &exe) => match r {
                    Err(e) if e.is::<NotLetIn>() => {
                        eprintln!("Error: {e}");
                        std::process::exit(install::NOT_LET_IN);
                    }
                    r => r,
                },
                _ = tokio::signal::ctrl_c() => Ok(()),
                _ = term.recv() => Ok(()),
            }
        }
        Cmd::Stop => {
            let Some(pid) = pid(&p)? else {
                println!("it isn't serving");
                return Ok(());
            };
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGTERM)?;
            println!("stopped serving (installed, the system starts it again: reagent-local uninstall)");
            Ok(())
        }
        Cmd::Install => {
            anyhow::ensure!(p.load()?.server.is_some() && p.token().is_ok(), "sign in first: reagent-local login <reagent's URL>");
            let f = install::install(&std::fs::canonicalize(std::env::current_exe()?)?, &p.data)?;
            println!("serving this machine from now on ({})", f.display());
            if cfg!(target_os = "linux") {
                println!("it runs while you're logged in; `loginctl enable-linger` keeps it running after");
            }
            Ok(())
        }
        Cmd::Uninstall => {
            println!("{}", if install::uninstall()? { "it doesn't serve by itself any more" } else { "it wasn't installed" });
            Ok(())
        }
        Cmd::Update => {
            let server = p.load()?.server.ok_or_else(|| anyhow::anyhow!("not signed in: reagent-local login <reagent's URL>"))?;
            if !update(&server, &p.token()?, &std::env::current_exe()?).await? {
                println!("it's the server's already");
            } else if install::restart()? {
                println!("updated, and serving with the new one");
            } else {
                println!("updated{}", if running(&p)? { ": start `reagent-local serve` again to use it" } else { "" });
            }
            Ok(())
        }
        Cmd::Supervisor { stop } => {
            let socket = p.data.join("supervisor.sock");
            if stop {
                return reagent_supervisor::Client::new(&socket).shutdown().await.map_err(anyhow::Error::msg);
            }
            // `ensure_running` says where.
            let data = std::env::var_os("REAGENT_DATA").map(PathBuf::from).unwrap_or(p.data);
            std::fs::create_dir_all(&data)?;
            reagent_supervisor::server::Supervisor::new(&data)?.serve(&data.join("supervisor.sock")).await
        }
    }
}

async fn login(p: &Paths, url: &str, token_stdin: bool, insecure: bool) -> anyhow::Result<()> {
    if let Some(rest) = url.strip_prefix("http://") {
        let host = rest.split('/').next().unwrap_or_default();
        let loopback = ["localhost", "127.0.0.1", "[::1]"].iter().any(|l| host == *l || host.starts_with(&format!("{l}:")));
        anyhow::ensure!(loopback || insecure, "{url} isn't encrypted: whoever is in between could take the token and run commands here. Use https://, or --insecure if you know the network");
    }
    let token = if token_stdin {
        let mut t = String::new();
        std::io::stdin().read_line(&mut t)?;
        t
    } else {
        rpassword::prompt_password("this machine's token: ")?
    };
    let token = token.trim();
    anyhow::ensure!(token.starts_with("rgm_"), "a machine's token starts with rgm_ (reagent's settings, machines)");
    match check(url, token).await {
        Ok(_) => {}
        Err(Ended::Refused(e)) => anyhow::bail!("{e}"),
        Err(Ended::Lost(e)) => anyhow::bail!("{url} can't be reached: {e}"),
    }
    p.sign_in(url, token)?;
    println!("signed in to {url}. `reagent-local add` in a folder lets reagent use it; `reagent-local serve` serves this machine");
    Ok(())
}
