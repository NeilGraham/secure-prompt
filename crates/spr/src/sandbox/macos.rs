//! The macOS sandbox is sandbox-exec (called deprecated by Apple, still enforced by
//! the kernel). The profile:
//!   - denies all network except the proxy's port on this computer;
//!   - denies Unix sockets, and system services (Mach lookups) except a short list
//!     that cannot reach the network, so nothing outside can be asked to connect on
//!     its behalf (launchd, LaunchServices/open, AppleScript, DNS, URL sessions);
//!   - allows writes only to the project and the session, and hides spr's own files
//!     and keys.

use super::{Job, Problem, hidden_dirs, real, toolchains, uid};
use crate::config;
use anyhow::{Context, Result, bail};
use fleet_common::{files, http::Listener};
use std::{
    ffi::OsString,
    fs, io,
    os::unix::{ffi::OsStrExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const PROFILE: &str = r#"(version 1)
(allow default)

(deny network*)
(allow network-outbound (remote ip (param "PROXY")))

(deny mach-lookup)
(allow mach-lookup
  (global-name "com.apple.system.opendirectoryd.libinfo")
  (global-name "com.apple.system.opendirectoryd.membership")
  (global-name "com.apple.system.notification_center")
  (global-name "com.apple.system.logger")
  (global-name "com.apple.logd")
  (global-name "com.apple.diagnosticd")
  (global-name "com.apple.CoreServices.coreservicesd")
  (global-name "com.apple.SecurityServer")
  (global-name "com.apple.FSEvents"))
(deny mach-register)
(deny appleevent-send)
(deny job-creation)
(deny lsopen)
(deny signal)
(allow signal (target same-sandbox))

(deny file-ioctl (ioctl-command TIOCSTI)) ; typing into the terminal, to run after exit
(deny file-write*)
(allow file-write*
PROJECT_RULE  (subpath (param "DATA"))
  (literal "/dev/null") (literal "/dev/zero") (literal "/dev/tty") (literal "/dev/ptmx") (literal "/dev/dtracehelper")
  (regex #"^/dev/ttys[0-9]+$") (regex #"^/dev/fd/"))
"#;

const SANDBOX: &str = "/usr/bin/sandbox-exec";

pub fn problem() -> Option<Problem> {
    let missing = !Path::new(SANDBOX).exists();
    missing.then(|| Problem { what: format!("{SANDBOX} is missing; the sandbox cannot run on this Mac."), fix: None })
}

pub fn listen(_: &Path) -> Result<(Listener, u16)> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    Ok((Listener::Tcp(tokio::net::TcpListener::from_std(listener)?), port))
}

pub fn command(job: &Job) -> Result<Command> {
    let param = |name: &str, value: &Path| {
        let mut p = OsString::from(format!("{name}="));
        p.push(value);
        p
    };
    let (whole, parts) = job.parts(&real(job.project))?;
    let project_rule = if whole { "  (subpath (param \"PROJECT\"))\n" } else { "" };
    let mut profile = PROFILE.replace("PROJECT_RULE", project_rule);
    let mut c = Command::new(SANDBOX);
    c.arg("-D").arg(format!("PROXY=localhost:{}", job.port));
    c.arg("-D").arg(param("PROJECT", &real(job.project)));
    c.arg("-D").arg(param("DATA", &real(&job.session.join("data"))));
    for (i, part) in parts.iter().enumerate() {
        c.arg("-D").arg(param(&format!("PART{i}"), &part.path));
        let rule = if part.editable { "allow" } else { "deny" };
        profile += &format!("({rule} file-write* (subpath (param \"PART{i}\")))\n");
        if part.held {
            profile += &format!("(deny file-write-unlink (literal (param \"PART{i}\")))\n"); // nor moved
        }
    }
    for (i, dir) in hidden_dirs().iter().enumerate() {
        c.arg("-D").arg(param(&format!("HIDDEN{i}"), &real(dir)));
        profile += &format!("(deny file-read* (subpath (param \"HIDDEN{i}\")))\n");
    }
    if job.internet {
        // Names can still be seen, which programs need to find their way.
        for (i, dir) in [config::home(), "/Volumes".into()].iter().enumerate() {
            c.arg("-D").arg(param(&format!("PRIVATE{i}"), &real(dir)));
            // The same kind of rule as below: a narrower one would win over those.
            profile += &format!("(deny file-read* (subpath (param \"PRIVATE{i}\")))\n");
            profile += &format!("(allow file-read-metadata (subpath (param \"PRIVATE{i}\")))\n");
        }
        for (i, path) in toolchains().iter().enumerate() {
            c.arg("-D").arg(param(&format!("TOOLS{i}"), &real(path)));
            profile += &format!("(allow file-read* (subpath (param \"TOOLS{i}\")))\n");
        }
        profile += "(allow file-read* (subpath (param \"PROJECT\")) (subpath (param \"DATA\")))\n";
    }
    // Later rules win: the program itself is in one of those folders.
    c.arg("-D").arg(param("PROGRAM", &real(job.program_dir)));
    profile += "(allow file-read* (subpath (param \"PROGRAM\")))\n";
    c.arg("-p").arg(profile).arg(real(job.program)).args(&job.args).current_dir(job.project);
    Ok(c)
}

pub fn internal(_: &str, _: &[String]) -> Result<()> {
    std::process::exit(2)
}

// --- the session's files, on a RAM disk, so they are never written to the Mac's
// drive unencrypted (what macOS swaps out is always encrypted) ---

pub fn sessions_dir() -> PathBuf {
    std::env::temp_dir().join(format!("secure-prompt-{}", uid()))
}

fn run(program: &str, args: &[&str]) -> Result<String> {
    let out = Command::new(program).args(args).stdin(Stdio::null()).output().with_context(|| program.to_string())?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
    if !out.status.success() {
        bail!("{program}: {} {}", text(&out.stdout), text(&out.stderr));
    }
    Ok(text(&out.stdout))
}

pub fn new_session_dir(base: &Path) -> Result<PathBuf> {
    let root = files::temp_dir(&base.canonicalize()?, "s-")?;
    let mounted = || -> Result<()> {
        let device = run("/usr/bin/hdiutil", &["attach", "-nomount", "ram://2097152"])?; // 1 GiB, used as needed
        let device = device.split_whitespace().next().context("hdiutil")?.to_string();
        let raw = device.replace("/dev/disk", "/dev/rdisk");
        let target = root.to_str().context("folder name")?;
        run("/sbin/newfs_hfs", &["-v", "secure-prompt", &raw])
            .and_then(|_| run("/sbin/mount", &["-t", "hfs", "-o", "nobrowse,nosuid,nodev", &device, target]))
            .inspect_err(|_| drop(run("/usr/sbin/diskutil", &["eject", &device])))?;
        Ok(())
    };
    if let Err(e) = mounted() {
        let _ = fs::remove_dir(&root);
        return Err(e.context("making the session's RAM disk"));
    }
    Ok(root)
}

/// The RAM disk mounted at a folder, if there is one.
#[allow(unsafe_code)]
fn ram_disk(dir: &Path) -> Option<String> {
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: the path ends in a zero byte, the struct is plain data, and macOS ends
    // the names in it with a zero byte.
    let (kind, device, at) = unsafe {
        let mut fs: libc::statfs = std::mem::zeroed();
        if libc::statfs(path.as_ptr(), &mut fs) != 0 {
            return None;
        }
        let text = |p: *const libc::c_char| std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
        (text(fs.f_fstypename.as_ptr()), text(fs.f_mntfromname.as_ptr()), text(fs.f_mntonname.as_ptr()))
    };
    (kind == "hfs" && device.starts_with("/dev/disk") && Path::new(&at) == dir).then_some(device)
}

pub fn end_session_dir(dir: &Path) {
    let dir = real(dir);
    match ram_disk(&dir) {
        Some(device) => {
            let _ = run("/sbin/umount", &["-f", &device]); // ejecting a mounted RAM disk fails as busy
            if let Err(e) = run("/usr/sbin/diskutil", &["eject", &device]) {
                eprintln!("WARNING: the session's RAM disk {device} is still there: {e}");
                return;
            }
            let _ = fs::remove_dir(&dir);
        }
        None => drop(fs::remove_dir_all(&dir)),
    }
}

// --- checking it, from inside ---

pub fn try_escapes(escaped: &mut dyn FnMut(&str, bool)) {
    let runs = |c: &str, args: &[&str]| {
        let quiet = || Stdio::null();
        Command::new(c).args(args).stdin(quiet()).stdout(quiet()).stderr(quiet()).status().is_ok_and(|s| s.success())
    };
    escaped("local service sockets (DNS, Docker, SSH agent)", UnixStream::connect("/var/run/mDNSResponder").is_ok());
    let launched = runs("/bin/launchctl", &["submit", "-l", "spr.probe", "--", "/usr/bin/true"]);
    if launched {
        runs("/bin/launchctl", &["remove", "spr.probe"]);
    }
    escaped("asking launchd to run a program outside", launched);
    let finder = r#"tell application "Finder" to get name of startup disk"#;
    escaped("AppleScript to another app", runs("/usr/bin/osascript", &["-e", finder]));
    escaped("opening a web page", runs("/usr/bin/open", &["-g", "https://example.com"]));
    escaped("other programs on this computer", {
        // The sandbox allows one port here, the proxy's; this is another one.
        let other = std::net::TcpStream::connect(("127.0.0.1", 22));
        other.map_or_else(|e| e.kind() == io::ErrorKind::ConnectionRefused, |_| true)
    });
}
