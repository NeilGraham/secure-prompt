//! Windows itself cannot sandbox an agent properly (firewall rules are per program, do
//! not follow child processes, cannot stop DNS, and would affect the program's normal
//! use too), so the sandbox always runs the Linux version of spr inside WSL2, with the
//! same settings folder. There is deliberately no weaker Windows variant.

use super::{Fix, Job, Problem};
use crate::{config, term};
use anyhow::{Context, Result, bail, ensure};
use fleet_common::http::Listener;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn distribution() -> String {
    std::env::var("SPR_WSL_DISTRO").unwrap_or_else(|_| "Ubuntu".into())
}

fn wsl(args: &[&str]) -> Command {
    let mut c = Command::new("wsl.exe");
    c.args(["-d", &distribution()]).args(args);
    c
}

pub fn problem() -> Option<Problem> {
    let runs = |mut c: Command| {
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    };
    if runs(wsl(&["-e", "true"])) {
        // /proc/version of the old WSL 1 says so; it has no real Linux kernel to rely on.
        let version = wsl(&["-e", "uname", "-r"]).output().map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase());
        if version.is_ok_and(|v| v.contains("wsl2") || v.contains("microsoft-standard")) {
            return None;
        }
        let what = format!("{} uses WSL 1, which cannot run the sandbox.", distribution());
        let why = "It converts your Linux to WSL 2. That takes a few minutes and keeps its files.".into();
        return Some(Problem {
            what,
            fix: Some(Fix { why, command: format!("wsl --set-version {} 2", distribution()) }),
        });
    }
    Some(Problem {
        what: "The sandbox needs Linux inside Windows (WSL2), which is not set up yet.".into(),
        fix: Some(Fix {
            why: "It installs WSL2 and Ubuntu from Microsoft (about 500 MB). Windows asks for permission, and \
                  Ubuntu for a new user name and password. Restart the computer if it says so, then run spr again."
                .into(),
            command: format!("wsl --install -d {}", distribution()),
        }),
    })
}

/// Turns C:\x\y into /mnt/c/x/y.
fn wsl_path(p: &Path) -> String {
    let p = p.to_string_lossy();
    match p.split_once(':') {
        Some((drive, rest)) if drive.len() == 1 => {
            format!("/mnt/{}{}", drive.to_lowercase(), rest.replace('\\', "/"))
        }
        _ => p.into_owned(),
    }
}

/// Where the Linux version goes: in spr's own folder there, so it never replaces one
/// the user has installed.
const INSIDE: &str = "~/.local/share/secure-prompt/bin";

/// Puts the Linux version of spr, which comes with the Windows one, into WSL.
fn install_inside() -> Result<()> {
    let here = std::env::current_exe()?.with_file_name("spr-linux");
    let missing = || format!("{} is missing; download spr again", here.display());
    // Compared by content: two builds can have the same version.
    let wanted = fleet_common::sha256(&fs::read(&here).with_context(missing)?);
    let there = wsl(&["-e", "sh", "-c", &format!("sha256sum {INSIDE}/spr")]).stderr(Stdio::null()).output();
    if there.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().next() == Some(&wanted)) {
        return Ok(());
    }
    let file = fs::File::open(&here).with_context(missing)?;
    let put =
        format!("mkdir -p {INSIDE} && cat > {INSIDE}/new && chmod +x {INSIDE}/new && mv {INSIDE}/new {INSIDE}/spr");
    let status = wsl(&["-e", "sh", "-c", &put]).stdin(file).status()?;
    ensure!(status.success(), "could not put spr into {}", distribution());
    Ok(())
}

/// The command that runs spr inside WSL, in a folder of Windows.
pub fn inside(dir: &Path, args: &[String], password: Option<&str>) -> Result<Command> {
    install_inside()?;
    // A login shell, so that PATH is what the user has there.
    let start = format!(r#"export SPR_HOME="$1"; shift; exec {INSIDE}/spr "$@""#);
    let mut c = Command::new("wsl.exe");
    c.args(["-d", &distribution(), "--cd"]).arg(dir);
    c.args(["-e", "sh", "-lc", &start, "spr", &wsl_path(&config::dir())]).args(args);
    if let Some(p) = password {
        // So the user is not asked twice. WSLENV names what WSL passes on.
        c.env(term::GIVEN_PASSWORD, p).env("WSLENV", term::GIVEN_PASSWORD);
    }
    Ok(c)
}

/// The Windows ssh, for the Linux side: it has the user's keys.
pub fn ssh_for_wsl() -> Result<String> {
    let dirs = std::env::var_os("PATH").unwrap_or_default();
    let ssh = std::env::split_paths(&dirs)
        .map(|d| d.join("ssh.exe"))
        .find(|p| p.is_file())
        .context("ssh is not installed")?;
    Ok(wsl_path(&ssh))
}

// Nothing below is reached on Windows; if it were, it must not run anything.

const USE_WSL: &str = "the sandbox on Windows runs inside WSL2";

pub fn listen(_: &Path) -> Result<(Listener, u16)> {
    bail!(USE_WSL)
}

pub fn command(_: &Job) -> Result<Command> {
    bail!(USE_WSL)
}

pub fn internal(_: &str, _: &[String]) -> Result<()> {
    bail!(USE_WSL)
}

pub fn try_escapes(_: &mut dyn FnMut(&str, bool)) {}

pub fn sessions_dir() -> PathBuf {
    config::data_dir().join("sessions")
}

pub fn new_session_dir(_: &Path) -> Result<PathBuf> {
    bail!(USE_WSL)
}

pub fn end_session_dir(_: &Path) {}

#[cfg(test)]
mod tests {
    #[test]
    fn paths_for_wsl() {
        assert_eq!(super::wsl_path(r"C:\Users\alice\x".as_ref()), "/mnt/c/Users/alice/x");
        assert_eq!(super::wsl_path("/already".as_ref()), "/already");
    }
}
