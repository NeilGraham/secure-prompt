//! The PC's graphics cards, and whether someone is there.

use fleet_common::api::Gpu;
use std::{process::Stdio, time::Duration};
use tokio::process::Command;

/// Runs a program and returns what it printed, unless it fails or takes too long.
pub async fn output(program: &str, args: &[&str]) -> Option<String> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(crate::engine::NO_WINDOW);
    let out = tokio::time::timeout(Duration::from_secs(5), command.output()).await.ok()?.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The NVIDIA cards; none if there are none.
pub async fn gpus() -> Vec<Gpu> {
    let query = ["--query-gpu=name,memory.total,memory.used,utilization.gpu", "--format=csv,noheader,nounits"];
    output("nvidia-smi", &query).await.unwrap_or_default().lines().filter_map(gpu).collect()
}

pub fn gpu(line: &str) -> Option<Gpu> {
    let f: Vec<&str> = line.split(',').map(str::trim).collect();
    let number = |i: usize| f.get(i).and_then(|x| x.parse().ok()).unwrap_or(0);
    (f.len() >= 4 && number(1) > 0).then(|| Gpu {
        name: f[0].into(),
        total_mib: number(1),
        used_mib: number(2),
        busy_pct: number(3),
    })
}

/// Whether someone is signed in at the PC, with the screen unlocked.
pub async fn person() -> bool {
    #[cfg(windows)]
    {
        // This program covers the screen while it is locked or nobody is signed in.
        let lock = output("tasklist", &["/FI", "IMAGENAME eq LogonUI.exe", "/NH"]).await;
        lock.is_some_and(|text| !text.to_lowercase().contains("logonui"))
    }
    #[cfg(not(windows))]
    {
        let sessions = output("loginctl", &["list-sessions", "--no-legend"]).await.unwrap_or_default();
        for id in sessions.lines().filter_map(|l| l.split_whitespace().next()) {
            let about = ["-p", "Type", "-p", "Class", "-p", "Active", "-p", "IdleHint", "-p", "LockedHint"];
            let args = [&["show-session", id][..], &about].concat();
            if output("loginctl", &args).await.is_some_and(|text| at_the_screen(&text)) {
                return true;
            }
        }
        false
    }
}

/// Reads what loginctl says about a session.
#[cfg_attr(windows, allow(dead_code))]
fn at_the_screen(session: &str) -> bool {
    let has = |line: &str| session.lines().any(|l| l == line);
    let graphical = has("Type=wayland") || has("Type=x11");
    graphical && has("Class=user") && has("Active=yes") && has("IdleHint=no") && has("LockedHint=no")
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_loginctl() {
        let session = |kind: &str, locked: &str| {
            super::at_the_screen(&format!("Type={kind}\nClass=user\nActive=yes\nIdleHint=no\nLockedHint={locked}\n"))
        };
        assert!(session("wayland", "no") && session("x11", "no"));
        assert!(!session("wayland", "yes") && !session("tty", "no") && !super::at_the_screen(""));
    }

    #[test]
    fn reads_nvidia_smi() {
        let g = super::gpu("NVIDIA GeForce RTX 0000, 24564, 1203, 7").unwrap();
        assert_eq!((g.name.as_str(), g.total_mib, g.used_mib, g.busy_pct), ("NVIDIA GeForce RTX 0000", 24564, 1203, 7));
        assert!(super::gpu("no devices found").is_none());
    }
}
