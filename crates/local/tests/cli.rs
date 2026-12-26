//! The binary: folders, and signing in only where it's safe and answered.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn run(root: &Path, args: &[&str], stdin: &str) -> (bool, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_reagent-local"))
        .args(args)
        .env("REAGENT_LOCAL_CONFIG", root.join("config"))
        .env("REAGENT_LOCAL_DATA", root.join("data"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = c.stdin.take().unwrap().write_all(stdin.as_bytes());
    let Output { status, stdout, stderr } = c.wait_with_output().unwrap();
    (status.success(), format!("{}{}", String::from_utf8_lossy(&stdout), String::from_utf8_lossy(&stderr)))
}

#[test]
fn folders_are_registered_and_removed() {
    let t = tempfile::tempdir().unwrap();
    let site = t.path().join("site");
    std::fs::create_dir(&site).unwrap();
    let site = site.canonicalize().unwrap().display().to_string();
    assert!(run(t.path(), &["list"], "").1.contains("no folders"));
    assert!(run(t.path(), &["add", &site], "").1.starts_with("registered /"));
    assert!(run(t.path(), &["add", &site], "").1.starts_with("registered already"));
    assert_eq!(run(t.path(), &["list"], "").1.trim(), site);
    let (_, s) = run(t.path(), &["status"], "");
    assert!(s.contains("not signed in") && s.contains("serving:  no") && s.contains("folders:  1"), "{s}");
    assert!(!run(t.path(), &["add", "/nowhere/at/all"], "").0);
    let (ok, s) = run(t.path(), &["serve"], "");
    assert!(!ok && s.contains("reagent-local login"), "{s}");
    assert!(run(t.path(), &["remove", &site], "").0 && !run(t.path(), &["remove", &site], "").0);
}

#[test]
fn signing_in() {
    let t = tempfile::tempdir().unwrap();
    let login = |url: &str, more: &[&str], token: &str| run(t.path(), &[&["login", url, "--token-stdin"], more].concat(), token);
    let (ok, s) = login("http://reagent.example", &[], "rgm_x\n");
    assert!(!ok && s.contains("isn't encrypted"), "{s}");
    let (ok, s) = login("http://localhost:1", &[], "rgt_x\n");
    assert!(!ok && s.contains("starts with rgm_"), "{s}");
    // Nothing answers; over TLS too (a crypto provider is there: an error, not a panic).
    for url in ["http://127.0.0.1:1", "https://127.0.0.1:1"] {
        let (ok, s) = login(url, &[], "rgm_x\n");
        assert!(!ok && s.contains("can't be reached") && !s.contains("panicked"), "{s}");
    }
    // Something that isn't TLS answers.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("https://{}", l.local_addr().unwrap());
    std::thread::spawn(move || while let Ok((mut s, _)) = l.accept() { let _ = s.write_all(b"HTTP/1.1 400 no\r\n\r\n"); });
    let (ok, s) = login(&url, &[], "rgm_x\n");
    assert!(!ok && s.contains("can't be reached") && !s.contains("panicked"), "{s}");
    assert!(!t.path().join("config/token").exists(), "nothing is kept of a sign-in that failed");
}

#[test]
#[cfg(target_os = "linux")]
fn a_user_unit_is_installed_and_removed() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let root = t.path().canonicalize().unwrap();
    // A systemctl of our own: it only notes what it's asked.
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::write(root.join("bin/systemctl"), format!("#!/bin/sh\necho \"$@\" >> '{}'\n", root.join("asked").display())).unwrap();
    std::fs::set_permissions(root.join("bin/systemctl"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let go = |arg: &str| {
        let o = Command::new(env!("CARGO_BIN_EXE_reagent-local"))
            .arg(arg)
            .env("HOME", &root)
            .env_remove("XDG_CONFIG_HOME")
            .env("PATH", format!("{}:{}", root.join("bin").display(), std::env::var("PATH").unwrap()))
            .env("REAGENT_LOCAL_CONFIG", root.join("config"))
            .env("REAGENT_LOCAL_DATA", root.join("data"))
            .output()
            .unwrap();
        (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    };
    let (ok, s) = go("install");
    assert!(!ok && s.contains("sign in first"), "{s}");
    std::fs::create_dir_all(root.join("config")).unwrap();
    std::fs::write(root.join("config/config.hcl"), "server = \"http://localhost:1\"\n").unwrap();
    std::fs::write(root.join("config/token"), "rgm_x").unwrap();
    assert!(go("install").0);
    let unit = root.join(".config/systemd/user/reagent-local.service");
    let text = std::fs::read_to_string(&unit).unwrap();
    assert!(text.contains("reagent-local\" serve\n") && text.contains(&format!("REAGENT_LOCAL_DATA={}", root.join("data").display())), "{text}");
    assert!(go("uninstall").0 && !unit.exists());
    assert!(go("uninstall").1.contains("wasn't installed"));
    assert_eq!(std::fs::read_to_string(root.join("asked")).unwrap(), "--user daemon-reload\n--user enable reagent-local.service\n--user restart reagent-local.service\n--user disable --now reagent-local.service\n--user daemon-reload\n");
}
