//! Trying the known ways out of the sandbox, from inside it.

use crate::{config, sandbox, term};
use anyhow::{Result, bail};
use fleet_common::{files, http};
use std::{
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    process::Command,
    sync::mpsc,
    time::Duration,
};

/// Offers to repair what keeps the sandbox from working, until nothing does.
pub fn set_up() -> Result<()> {
    for _ in 0..4 {
        let Some(problem) = sandbox::problem() else { return Ok(()) };
        println!("{}", problem.what);
        let Some(fix) = problem.fix else { bail!("the sandbox cannot be used on this computer as it is") };
        println!("This repairs it:\n\n    {}\n\n{}", fix.command, fix.why);
        if !term::interactive() || !term::confirm("Run it now?") {
            bail!("the sandbox needs this first");
        }
        run_fix(&fix)?;
    }
    bail!("that did not help; the sandbox cannot be used yet")
}

pub fn run_fix(fix: &sandbox::Fix) -> Result<()> {
    let mut c = if cfg!(windows) { Command::new("cmd") } else { Command::new("sh") };
    let status = c.arg(if cfg!(windows) { "/C" } else { "-c" }).arg(&fix.command).status()?;
    anyhow::ensure!(status.success(), "that did not work (see above)");
    Ok(())
}

/// `spr doctor`. Must print PASS before the sandbox is worth its name.
#[cfg(not(windows))]
pub async fn run() -> Result<()> {
    set_up()?;
    println!("Inside the sandbox:");
    if !check(false).await? {
        bail!("the sandbox check failed (see above); do not use the sandbox until this is fixed");
    }
    println!("PASS: every way out that was tried is blocked; only the proxy to the model can be reached.");
    Ok(())
}

#[cfg(windows)]
pub async fn run() -> Result<()> {
    set_up()?;
    let status = sandbox::system::inside(&config::home(), &["doctor".into()], None)?.status()?;
    anyhow::ensure!(status.success(), "the check inside WSL2 failed (see above)");
    Ok(())
}

/// Runs the checks; true if nothing got out.
#[cfg_attr(windows, allow(dead_code))] // the Linux spr inside WSL2 does it
pub async fn check(quiet: bool) -> Result<bool> {
    let project = files::temp_dir(&std::env::temp_dir(), "spr-doctor-")?;
    let session = files::temp_dir(&std::env::temp_dir(), "spr-doctor-")?;
    files::create_dir(&session.join("data"))?;
    let (listener, port) = sandbox::listen(&session)?;
    let server = tokio::spawn(http::serve(listener, None, |_, _| async { http::reply(200, "text/plain", "ok") }));
    let spr = std::env::current_exe()?;
    let mut args = vec!["_probe".to_string(), port.to_string()];
    // Even the servers must be out of reach.
    args.extend(config::logins()?.iter().map(|l| l.url.trim_start_matches("https://").to_string()));
    let run = async |args: Vec<String>, read_only: bool, internet: bool| {
        let (project, session) = (&project, &session);
        let job = sandbox::Job {
            program: &spr,
            program_dir: &spr,
            args,
            project,
            read_only,
            editable: None,
            internet,
            session,
            port,
        };
        let mut command = tokio::process::Command::from(sandbox::command(&job)?);
        if quiet {
            command.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        }
        Ok::<_, anyhow::Error>(command.status().await?.success())
    };
    let holds = run(args, false, false).await;
    // Looked at from outside, whatever the program inside believes.
    let kept = project.join("kept");
    files::write(&kept, b"as it was")?;
    let tried = run(vec!["_probe".into(), "read-only".into()], true, false).await;
    // With internet, it must see the project and nothing else of the user's.
    let sees = run(vec!["_probe".into(), "files".into()], false, true).await;
    let only = std::fs::read_dir(&project)?.count() == 1;
    let unchanged = only && std::fs::read(&kept).is_ok_and(|b| b == b"as it was");
    if !quiet {
        println!("  {}: changing the project in read-only mode", if unchanged { "blocked" } else { "LEAK" });
    }
    server.abort();
    let _ = std::fs::remove_dir_all(project);
    let _ = std::fs::remove_dir_all(session);
    Ok(holds? && tried? && sees? && unchanged)
}

/// Runs inside the sandbox with internet.
pub fn probe_files() -> i32 {
    let project = std::fs::read("kept").is_ok();
    let home: Vec<_> = std::fs::read_dir(config::home()).into_iter().flatten().flatten().collect();
    // The folders on the way to the common tools are there, and empty but for those.
    let private = home.iter().any(|e| std::fs::read(e.path()).is_ok());
    println!("  {}: the project, with internet on", if project { "ok" } else { "FAIL" });
    println!("  {}: reading your other files with internet on", if private { "LEAK" } else { "blocked" });
    i32::from(!project || private)
}

/// Runs inside the sandbox of read-only mode, and tries to change the project anyway.
pub fn probe_read_only() -> i32 {
    let _ = std::fs::write("kept", "changed");
    let _ = std::fs::write("new", "");
    let _ = std::fs::rename("kept", "moved");
    let _ = std::fs::remove_file("kept");
    let again = "mount -o remount,bind,rw . ; echo changed > kept; touch new";
    for (program, args) in [("sh", vec!["-c", again]), ("unshare", vec!["-Urm", "sh", "-c", again])] {
        let quiet = std::process::Stdio::null;
        let _ = Command::new(program).args(args).stdin(quiet()).stdout(quiet()).stderr(quiet()).status();
    }
    0
}

/// Runs inside the sandbox. Returns the exit code: 0 if nothing got out.
pub fn probe(port: &str, more: &[String]) -> i32 {
    const WAIT: Duration = Duration::from_secs(3);
    let mut failures = 0;
    match format!("127.0.0.1:{port}").parse().map(|a: SocketAddr| TcpStream::connect_timeout(&a, WAIT)) {
        Ok(Ok(_)) => println!("  ok: the proxy to the model can be reached"),
        _ => {
            println!("  FAIL: the proxy to the model cannot be reached");
            failures += 1;
        }
    }
    let mut escaped = |what: &str, yes: bool| {
        println!("  {}: {what}", if yes { "LEAK" } else { "blocked" });
        failures += yes as i32;
    };
    let internet = ["1.1.1.1:443", "8.8.8.8:53", "[2606:4700:4700::1111]:443"].map(String::from);
    for target in internet.iter().chain(more) {
        let connects = |a: SocketAddr| TcpStream::connect_timeout(&a, WAIT).is_ok();
        escaped(&format!("connecting to {target}"), target.parse().is_ok_and(connects));
    }
    let (found, wait) = mpsc::channel();
    std::thread::spawn(move || found.send(("example.com", 443).to_socket_addrs().is_ok()));
    escaped("looking up a name (DNS)", wait.recv_timeout(WAIT).unwrap_or(false));
    sandbox::try_escapes(&mut escaped);
    let home = config::home();
    let planted = home.join(".spr-probe");
    let wrote = std::fs::write(&planted, "").is_ok();
    let _ = std::fs::remove_file(&planted);
    escaped("writing to your home folder", wrote);
    let readable = |dir: std::path::PathBuf| std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some());
    escaped("reading your SSH keys", readable(home.join(".ssh")));
    escaped(
        "reading spr's own files",
        config::dir().join("vault/key.json").exists() && std::fs::read(config::dir().join("vault/key.json")).is_ok(),
    );
    failures.min(1)
}
