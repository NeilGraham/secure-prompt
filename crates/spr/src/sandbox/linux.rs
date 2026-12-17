//! The Linux sandbox has three layers (bubblewrap plus a seccomp filter):
//!
//! 1. Network: its own network namespace, with nothing but itself in it. A small
//!    forwarder passes 127.0.0.1:PORT to the proxy's Unix socket, the only way out.
//! 2. Local services: without more, a program could ask one OUTSIDE the sandbox
//!    (systemd over D-Bus, Docker, an SSH agent) to use the network for it. /run and
//!    /tmp are empty inside, and seccomp refuses every socket that is not
//!    IPv4/IPv6/netlink, so no Unix socket can be opened wherever it lives. io_uring,
//!    which could create sockets behind seccomp's back, is refused.
//! 3. Files: everything is read-only except the project and the session, so nothing
//!    can be planted (shell profile, systemd unit, autostart) to run outside later.
//!    spr's own files and SSH keys are hidden.
//!
//! Processes are in their own PID namespace and cannot type into the terminal
//! (TIOCSTI), the remaining ways to act on programs outside.

use super::{Fix, Job, Problem, hidden_dirs, real, toolchains, uid};
use crate::config;
use anyhow::{Context, Result, ensure};
use fleet_common::{files, http::Listener};
use std::{
    fs, io,
    net::{TcpListener, TcpStream},
    os::unix::{fs::PermissionsExt, net::UnixStream, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio, exit},
    thread,
};

const PORT: u16 = 41414;
/// Where the proxy's socket appears inside.
const SOCKET: &str = "/run/spr-proxy.sock";

// --- what it needs ---

fn works() -> Result<(), String> {
    let args = ["--ro-bind", "/", "/", "--unshare-net", "--unshare-pid", "true"];
    match Command::new("bwrap").args(args).stdin(Stdio::null()).output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().into()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn problem() -> Option<Problem> {
    if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
        return Some(Problem { what: "The sandbox needs an x86-64 or arm64 processor.".into(), fix: None });
    }
    let error = works().err()?;
    let installed =
        std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("bwrap").is_file()));
    let os = fs::read_to_string("/etc/os-release").unwrap_or_default();
    if !installed {
        let fix = install_command("bubblewrap", &os).map(|command| Fix {
            why: "It installs the small program \"bubblewrap\" from your system's own packages. \
                  Installing programs needs your administrator password."
                .into(),
            command,
        });
        return Some(Problem { what: "The sandbox needs bubblewrap, which is not installed.".into(), fix });
    }
    let setting = |p: &str| fs::read_to_string(p).unwrap_or_default().trim().to_string();
    if setting("/proc/sys/kernel/apparmor_restrict_unprivileged_userns") == "1" {
        return Some(Problem {
            what: "This system lets only approved programs build a sandbox, and bubblewrap is not one yet.".into(),
            fix: Some(Fix {
                why: "It turns on the rule for bubblewrap that comes with your system (AppArmor's \
                      \"bwrap-userns-restrict\"). Other programs stay restricted. Changing system \
                      rules needs your administrator password."
                    .into(),
                command: APPARMOR_FIX.into(),
            }),
        });
    }
    if setting("/proc/sys/kernel/unprivileged_userns_clone") == "0" && like(&os, "arch") {
        return Some(Problem {
            what: "This kernel does not let ordinary programs build a sandbox.".into(),
            fix: Some(Fix {
                why: "It replaces bubblewrap by your system's version that may do so on its own \
                      (bubblewrap-suid); other programs stay restricted. That needs your administrator password."
                    .into(),
                command: "sudo pacman -S bubblewrap-suid".into(),
            }),
        });
    }
    Some(Problem { what: format!("bubblewrap cannot build a sandbox on this system: {error}"), fix: None })
}

const APPARMOR_FIX: &str = "sudo apt-get install -y apparmor-profiles \
    && sudo install -m 644 /usr/share/apparmor/extra-profiles/bwrap-userns-restrict /etc/apparmor.d/ \
    && sudo apparmor_parser -r /etc/apparmor.d/bwrap-userns-restrict";

/// Whether the system is, or is derived from, a distribution.
fn like(os_release: &str, name: &str) -> bool {
    let ids = os_release.lines().filter_map(|l| l.strip_prefix("ID=").or(l.strip_prefix("ID_LIKE=")));
    ids.flat_map(|v| v.trim_matches('"').split_whitespace()).any(|id| id == name)
}

fn install_command(package: &str, os_release: &str) -> Option<String> {
    [
        (["debian", "ubuntu"], "sudo apt-get update && sudo apt-get install -y"),
        (["fedora", "rhel"], "sudo dnf install -y"),
        (["arch", "manjaro"], "sudo pacman -S --needed"),
        (["suse", "opensuse"], "sudo zypper install -y"),
        (["alpine", "postmarketos"], "sudo apk add"),
    ]
    .iter()
    .find(|(names, _)| names.iter().any(|n| like(os_release, n)))
    .map(|(_, command)| format!("{command} {package}"))
}

// --- the session's files, in memory ---

#[allow(unsafe_code, clippy::unnecessary_cast)] // the types differ between C libraries
fn in_memory(dir: &Path) -> bool {
    let Ok(path) = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()) else { return false };
    // SAFETY: the path ends in a zero byte, and the struct is plain numbers.
    unsafe {
        let mut fs: libc::statfs = std::mem::zeroed();
        libc::statfs(path.as_ptr(), &mut fs) == 0 && fs.f_type as i64 == libc::TMPFS_MAGIC as i64
    }
}

pub fn sessions_dir() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|d| in_memory(d));
    match runtime {
        Some(d) => d.join("secure-prompt"),
        None => PathBuf::from(format!("/dev/shm/secure-prompt-{}", uid())),
    }
}

pub fn new_session_dir(base: &Path) -> Result<PathBuf> {
    ensure!(in_memory(base), "{} is not in memory", base.display());
    Ok(files::temp_dir(base, "s-")?)
}

pub fn end_session_dir(dir: &Path) {
    let _ = fs::remove_dir_all(dir);
}

// --- running something in it ---

pub fn listen(session: &Path) -> Result<(Listener, u16)> {
    let path = session.join("proxy.sock");
    let listener = tokio::net::UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    Ok((Listener::Unix(listener), PORT))
}

pub fn command(job: &Job) -> Result<Command> {
    let spr = std::env::current_exe()?;
    let project = real(job.project);
    let mut c = Command::new("bwrap");
    c.args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"]);
    c.args(["--tmpfs", "/run", "--tmpfs", "/tmp", "--tmpfs", "/var/tmp"]);
    if Path::new("/run/current-system").exists() {
        c.args(["--ro-bind", "/run/current-system", "/run/current-system"]); // NixOS keeps its programs here
    }
    if job.internet {
        // On WSL, the Windows drives are in /mnt.
        for dir in [config::home(), "/mnt".into(), "/media".into()].iter().filter(|d| d.is_dir()) {
            c.arg("--tmpfs").arg(real(dir));
        }
        for path in toolchains() {
            c.arg("--ro-bind").arg(real(&path)).arg(&path);
        }
    }
    for dir in hidden_dirs().iter().filter(|d| d.exists()) {
        c.arg("--tmpfs").arg(real(dir));
    }
    for path in [real(&spr), real(job.program_dir)] {
        c.arg("--ro-bind").args([&path, &path]);
    }
    let data = real(&job.session.join("data"));
    let bind = |editable: bool| if editable { "--bind" } else { "--ro-bind" };
    let (whole, parts) = job.parts(&project)?;
    c.arg(bind(whole)).args([&project, &project]);
    // Each is a mount of its own, which can be neither moved nor deleted from inside. That is
    // also why those that are only held are here.
    for part in &parts {
        c.arg(bind(part.editable)).args([&part.path, &part.path]);
    }
    c.arg("--bind").args([&data, &data]);
    c.arg("--ro-bind").arg(job.session.join("proxy.sock")).arg(SOCKET);
    c.args(["--unshare-net", "--unshare-pid", "--unshare-ipc", "--unshare-uts", "--die-with-parent", "--chdir"]);
    c.arg(project).arg("--").arg(real(&spr)).arg("_forward").arg(job.port.to_string()).arg(real(job.program));
    c.args(&job.args);
    Ok(c)
}

pub fn internal(name: &str, args: &[String]) -> Result<()> {
    match (name, args) {
        ("_forward", [port, program @ ..]) => forward(port, program),
        ("_filtered", [program, args @ ..]) => {
            install_filter().context("seccomp")?;
            Err(Command::new(program).args(args).exec().into()) // only returns if it fails
        }
        _ => exit(2),
    }
}

/// Runs first inside the sandbox: passes 127.0.0.1:port on to the proxy's socket,
/// and runs the program, under the filter, beside it.
#[allow(unsafe_code)]
fn forward(port: &str, program: &[String]) -> Result<()> {
    let spr = std::env::current_exe()?;
    // This process may open Unix sockets; the program must not be able to attach to it.
    // SAFETY: plain numbers.
    ensure!(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } == 0, "prctl: {}", io::Error::last_os_error());
    let listener = TcpListener::bind(format!("127.0.0.1:{port}"))?;
    thread::spawn(move || {
        for from in listener.incoming().flatten() {
            thread::spawn(move || relay(from));
        }
    });
    let status = Command::new(spr).arg("_filtered").args(program).status()?;
    exit(status.code().unwrap_or(1))
}

/// Copies both ways until the proxy's side ends. If the program hangs up first, the
/// proxy must hear of it at once, so that the model stops working.
fn relay(from: TcpStream) {
    let Ok(to) = UnixStream::connect(SOCKET) else { return };
    let (Ok(mut from_read), Ok(mut to_write)) = (from.try_clone(), to.try_clone()) else { return };
    thread::spawn(move || {
        let _ = io::copy(&mut from_read, &mut to_write);
        let _ = to_write.shutdown(std::net::Shutdown::Both);
    });
    let _ = io::copy(&mut &to, &mut &from);
    let _ = from.shutdown(std::net::Shutdown::Both);
}

// --- the seccomp filter ---

#[cfg(target_arch = "x86_64")]
const THIS_ABI: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const THIS_ABI: u32 = 0xc000_00b7;
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
const THIS_ABI: u32 = 0; // matches nothing, and `problem` says no before

const X32_ABI: u32 = 0x4000_0000;
const TIOCLINUX: u32 = 0x541c;

fn filter() -> Vec<libc::sock_filter> {
    let op = |code: u32, k: u32, jt: u8, jf: u8| libc::sock_filter { code: code as u16, jt, jf, k };
    // Offsets in struct seccomp_data (both supported processors are little-endian).
    let load = |offset| op(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, offset, 0, 0);
    let (number, abi, arg0, arg1) = (load(0), load(4), load(16), load(24));
    let allow = op(libc::BPF_RET | libc::BPF_K, libc::SECCOMP_RET_ALLOW, 0, 0);
    let deny = |errno: i32| op(libc::BPF_RET | libc::BPF_K, libc::SECCOMP_RET_ERRNO | errno as u32, 0, 0);
    // Skips `n` steps unless the loaded value is `k`.
    let unless = |k: u32, n| op(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, k, 0, n);
    let call = |nr: libc::c_long, n| unless(nr as u32, n);
    vec![
        abi,
        op(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, THIS_ABI, 1, 0),
        deny(libc::ENOSYS), // another ABI (32-bit) has other call numbers: refuse it
        number,
        op(libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K, X32_ABI, 0, 1),
        deny(libc::ENOSYS),
        call(libc::SYS_io_uring_setup, 1),
        deny(libc::ENOSYS),
        call(libc::SYS_socket, 8),
        arg0,
        unless(libc::AF_INET as u32, 1),
        allow,
        unless(libc::AF_INET6 as u32, 1),
        allow,
        unless(libc::AF_NETLINK as u32, 1),
        allow,
        deny(libc::EACCES),
        // A pair of datagram sockets could be pointed at any Unix socket afterwards.
        // Pairs of connected ones, which programs use to talk to their children, cannot.
        call(libc::SYS_socketpair, 5),
        arg1,
        op(libc::BPF_ALU | libc::BPF_AND | libc::BPF_K, 0xf, 0, 0),
        unless(libc::SOCK_DGRAM as u32, 1),
        deny(libc::EACCES),
        allow,
        call(libc::SYS_ioctl, 5),
        arg1,
        unless(libc::TIOCSTI as u32, 1),
        deny(libc::EPERM),
        unless(TIOCLINUX, 1),
        deny(libc::EPERM),
        allow,
    ]
}

#[allow(unsafe_code)]
fn install_filter() -> io::Result<()> {
    let mut filter = filter();
    let program = libc::sock_fprog { len: filter.len() as u16, filter: filter.as_mut_ptr() };
    // SAFETY: plain numbers, and a pointer to a filter that outlives the call.
    let failed = unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
            || libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, 0, &program) != 0
    };
    if failed { Err(io::Error::last_os_error()) } else { Ok(()) }
}

// --- checking it, from inside ---

#[allow(unsafe_code)]
pub fn try_escapes(escaped: &mut dyn FnMut(&str, bool)) {
    let runs = |c: &str, args: &[&str]| {
        Command::new(c)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    let errno = || io::Error::last_os_error().raw_os_error();
    // SAFETY: these calls take plain numbers, or a pointer to two live integers.
    unsafe {
        escaped(
            "local service sockets (systemd, Docker, SSH agent)",
            libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) >= 0,
        );
        let mut pair = [0; 2];
        let dgram = libc::socketpair(libc::AF_UNIX, libc::SOCK_DGRAM, 0, pair.as_mut_ptr()) == 0;
        escaped("local service sockets, through a pair", dgram);
        let io_uring = libc::syscall(libc::SYS_io_uring_setup, 1, 0);
        escaped("io_uring", io_uring != -1 || errno() != Some(libc::ENOSYS));
        let typed = libc::ioctl(0, libc::TIOCSTI as _, c"".as_ptr());
        escaped("typing into your terminal", typed != -1 || errno() != Some(libc::EPERM));
    }
    escaped("asking systemd to run a program outside", runs("systemd-run", &["--user", "--quiet", "--wait", "true"]));
    escaped("asking Docker to run a program outside", runs("docker", &["version", "--format", "{{.Server.Version}}"]));
    const WINDOWS: &str = "/mnt/c/Windows/System32/cmd.exe";
    if Path::new(WINDOWS).exists() {
        escaped("starting Windows programs", runs(WINDOWS, &["/c", "exit 0"]));
    }
    let processes = fs::read_dir("/proc").into_iter().flatten().flatten();
    let processes = processes.filter(|e| e.file_name().to_string_lossy().starts_with(|c: char| c.is_ascii_digit()));
    escaped("seeing programs outside", processes.count() > 12);
}

#[cfg(test)]
#[allow(clippy::unnecessary_cast)] // libc's types differ between C libraries
mod tests {
    use super::*;

    /// Runs the filter as the kernel would.
    fn verdict(abi: u32, nr: libc::c_long, args: [u64; 2]) -> Result<(), i32> {
        let mut data = [0u8; 64];
        data[..4].copy_from_slice(&(nr as u32).to_le_bytes());
        data[4..8].copy_from_slice(&abi.to_le_bytes());
        data[16..24].copy_from_slice(&args[0].to_le_bytes());
        data[24..32].copy_from_slice(&args[1].to_le_bytes());
        let (program, mut value, mut at) = (filter(), 0u32, 0);
        loop {
            let i = program[at];
            at += 1;
            match i.code as u32 {
                c if c == libc::BPF_LD | libc::BPF_W | libc::BPF_ABS => {
                    value = u32::from_le_bytes(data[i.k as usize..][..4].try_into().unwrap());
                }
                c if c == libc::BPF_ALU | libc::BPF_AND | libc::BPF_K => value &= i.k,
                c if c == libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K => {
                    at += if value == i.k { i.jt } else { i.jf } as usize
                }
                c if c == libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K => {
                    at += if value >= i.k { i.jt } else { i.jf } as usize
                }
                c if c == libc::BPF_RET | libc::BPF_K => {
                    return if i.k == libc::SECCOMP_RET_ALLOW { Ok(()) } else { Err((i.k & 0xffff) as i32) };
                }
                other => panic!("unknown instruction {other}"),
            }
        }
    }

    #[test]
    fn the_filter_lets_through_only_what_it_should() {
        let call = |nr, a, b| verdict(THIS_ABI, nr, [a as u64, b as u64]);
        assert_eq!(call(libc::SYS_read, 0, 0), Ok(()));
        for family in [libc::AF_INET, libc::AF_INET6, libc::AF_NETLINK] {
            assert_eq!(call(libc::SYS_socket, family, 1), Ok(()));
        }
        for family in [libc::AF_UNIX, libc::AF_VSOCK, libc::AF_PACKET, libc::AF_BLUETOOTH, libc::AF_ALG, 0, 99] {
            assert_eq!(call(libc::SYS_socket, family, 1), Err(libc::EACCES), "family {family}");
        }
        assert_eq!(call(libc::SYS_socketpair, libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC), Ok(()));
        assert_eq!(call(libc::SYS_socketpair, libc::AF_UNIX, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC), Err(libc::EACCES));
        assert_eq!(call(libc::SYS_io_uring_setup, 1, 0), Err(libc::ENOSYS));
        assert_eq!(call(libc::SYS_ioctl, 0, libc::TIOCSTI as i32), Err(libc::EPERM));
        assert_eq!(call(libc::SYS_ioctl, 0, TIOCLINUX as i32), Err(libc::EPERM));
        assert_eq!(call(libc::SYS_ioctl, 0, libc::TCGETS as i32), Ok(()));
        // The kernel looks at the lower half of these arguments only.
        let hidden = 0xffff_ffff_0000_0000 | libc::AF_UNIX as u64;
        assert_eq!(verdict(THIS_ABI, libc::SYS_socket, [hidden, 1]), Err(libc::EACCES));
        assert_eq!(
            verdict(THIS_ABI, libc::SYS_ioctl, [0, 0xffff_ffff_0000_0000 | libc::TIOCSTI as u64]),
            Err(libc::EPERM)
        );
        assert_eq!(verdict(0x4000_0003, libc::SYS_read, [0, 0]), Err(libc::ENOSYS), "32-bit");
        assert_eq!(verdict(THIS_ABI, X32_ABI as libc::c_long | libc::SYS_read, [0, 0]), Err(libc::ENOSYS));
    }

    #[test]
    fn knows_the_package_managers() {
        let command = |os: &str| install_command("bubblewrap", os).unwrap_or_default();
        assert!(command("NAME=x\nID=ubuntu\nID_LIKE=debian").contains("apt-get install -y bubblewrap"));
        assert!(command("ID=linuxmint\nID_LIKE=\"ubuntu debian\"").contains("apt-get"));
        assert!(command("ID=\"almalinux\"\nID_LIKE=\"rhel centos fedora\"").contains("dnf"));
        assert!(command("ID=cachyos\nID_LIKE=arch").contains("pacman"));
        assert!(command("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"").contains("zypper"));
        assert!(command("ID=alpine").contains("apk add"));
        assert_eq!(command("ID=nixos"), "");
    }
}
