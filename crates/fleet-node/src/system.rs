//! What the PC is made of, and whether someone is there.

use fleet_common::api::{Gpu, Machine};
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

/// The processor, the memory and the system.
#[cfg(not(windows))]
pub async fn machine() -> Option<Machine> {
    let read = |path| std::fs::read_to_string(path).unwrap_or_default();
    let (cpu, memory, system) = (read("/proc/cpuinfo"), read("/proc/meminfo"), read("/etc/os-release"));
    let value = |text: &str, name: &str, sign: char| {
        let line = text.lines().find_map(|l| l.split_once(sign).filter(|(n, _)| n.trim() == name));
        line.map(|(_, v)| v.trim().trim_matches('"').to_string())
    };
    let mib = |name| value(&memory, name, ':')?.split(' ').next()?.parse::<i64>().ok().map(|kb| kb / 1024);
    let ram_mib = mib("MemTotal")?;
    Some(Machine {
        system: value(&system, "NAME", '=').unwrap_or_else(|| "Linux".into()),
        cpu: value(&cpu, "model name", ':').unwrap_or_default(),
        threads: threads(),
        ram_mib,
        ram_used_mib: ram_mib - mib("MemAvailable")?,
    })
}

#[cfg(windows)]
pub async fn machine() -> Option<Machine> {
    use tokio::sync::OnceCell;
    static NAMES: OnceCell<(String, String)> = OnceCell::const_new(); // these do not change
    let (system, cpu) = NAMES
        .get_or_init(|| async {
            let version = output("cmd", &["/c", "ver"]).await.unwrap_or_default();
            let key = r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0";
            let cpu = output("reg", &["query", key, "/v", "ProcessorNameString"]).await.unwrap_or_default();
            let cpu = cpu.split_once("REG_SZ").map_or("", |(_, name)| name.trim());
            (windows(&version), cpu.to_string())
        })
        .await
        .clone();
    let (ram_mib, free_mib) = memory()?;
    Some(Machine { system, cpu, threads: threads(), ram_mib, ram_used_mib: ram_mib - free_mib })
}

fn threads() -> u32 {
    std::thread::available_parallelism().map_or(0, |n| n.get() as u32)
}

/// "Microsoft Windows [Version 10.0.26100.1]": 11 still calls itself 10.
#[cfg_attr(not(windows), allow(dead_code))]
fn windows(version: &str) -> String {
    let build = version.split('.').nth(2).and_then(|b| b.parse::<u32>().ok());
    if build.is_some_and(|b| b >= 22000) { "Windows 11" } else { "Windows" }.into()
}

/// All and free memory, in MiB.
#[cfg(windows)]
#[allow(unsafe_code)]
fn memory() -> Option<(i64, i64)> {
    /// MEMORYSTATUSEX
    #[repr(C)]
    #[derive(Default)]
    struct Memory {
        length: u32,
        load: u32,
        total: u64,
        free: u64,
        others: [u64; 5],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(memory: *mut Memory) -> i32;
    }
    let mut m = Memory { length: size_of::<Memory>() as u32, ..Default::default() };
    // SAFETY: the struct has the layout and the length the function expects.
    let ok = unsafe { GlobalMemoryStatusEx(&mut m) } != 0;
    ok.then_some(((m.total >> 20) as i64, (m.free >> 20) as i64))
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
    fn reads_the_windows_version() {
        assert_eq!(super::windows("\r\nMicrosoft Windows [Version 10.0.26100.1]\r\n"), "Windows 11");
        assert_eq!(super::windows("Microsoft Windows [Version 10.0.19045.1]"), "Windows");
        assert_eq!(super::windows(""), "Windows");
    }

    #[tokio::test]
    async fn knows_this_computer() {
        if cfg!(any(windows, target_os = "linux")) {
            let m = super::machine().await.unwrap();
            assert!(m.threads > 0 && m.ram_mib > 256 && (1..m.ram_mib).contains(&m.ram_used_mib), "{m:?}");
        }
    }

    #[test]
    fn reads_nvidia_smi() {
        let g = super::gpu("NVIDIA GeForce RTX 0000, 24564, 1203, 7").unwrap();
        assert_eq!((g.name.as_str(), g.total_mib, g.used_mib, g.busy_pct), ("NVIDIA GeForce RTX 0000", 24564, 1203, 7));
        assert!(super::gpu("no devices found").is_none());
    }
}
