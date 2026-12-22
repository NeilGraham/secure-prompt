//! Runs the real programs together on this computer: fleet-server, fleet-node and spr,
//! with stand-ins for the engine, the agent and the places tools are downloaded from.
//!
//! The programs are built first, or taken from the folder in FLEET_BIN_DIR.
#![cfg(unix)]

use fleet_common::{
    api::{Claims, PROOF},
    files,
    http::{self, Client, full, hyper},
    sign::SigningKey,
    unix_now,
};
use serde_json::{Value, json};
use std::{
    io::Write,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

const PASSWORD: &str = "correct horse battery";

fn program(name: &str) -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    let dir = DIR.get_or_init(|| {
        if let Some(dir) = std::env::var_os("FLEET_BIN_DIR") {
            return dir.into();
        }
        let status = Command::new(env!("CARGO")).args(["build", "--workspace", "--bins"]).status().unwrap();
        assert!(status.success());
        Path::new(env!("CARGO_BIN_EXE_fake"))
            .ancestors()
            .find(|d| d.join("spr").is_file())
            .expect("the programs")
            .into()
    });
    dir.join(name)
}

/// A port nothing uses, and that no other test here is given. It is from below the range
/// (32768 and up) in which systems pick ports for connections that programs make, or one
/// could take it before our program does.
fn free_port() -> u16 {
    static NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
    let start = std::process::id() as u16 % 10_000;
    loop {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let port = 20_000 + start.wrapping_add(n) % 12_000;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(60), "waited too long: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Ends with the test, whatever happens in it.
struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A control server and a model PC, in a temporary folder.
struct Fleet {
    dir: PathBuf,
    server: u16,
    node: u16,
    running: Vec<Running>,
}

impl Drop for Fleet {
    fn drop(&mut self) {
        self.running.clear();
        // The gateway's engine is its own process group, as on a real PC.
        let _ = Command::new("pkill").args(["-f", &format!("{} engine", self.dir.join("engine").display())]).status();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

impl Fleet {
    fn start() -> Self {
        Self::start_with(|_| {})
    }

    /// The same with something different in the gateway's configuration.
    fn start_with(change: impl Fn(&mut Value)) -> Self {
        let dir = files::temp_dir(&std::env::temp_dir().canonicalize().unwrap(), "fleet-test-").unwrap();
        let mut fleet = Self { dir, server: free_port(), node: free_port(), running: vec![] };
        for d in ["bin", "notes", "alice", "project", "downloads", "home"] {
            files::create_dir(&fleet.dir.join(d)).unwrap();
        }
        fleet.admin(&["init", "--url", &format!("https://127.0.0.1:{}", fleet.server), "--name", "home"]);
        let bundle = fleet.dir.join("bundle.json");
        let address = format!("127.0.0.1:{}", fleet.node);
        fleet.admin(&["node", "add", "gaming-pc", "--address", &address, "--out", bundle.to_str().unwrap()]);
        fleet.run("fleet-server", &["serve", "--data", fleet.dir.join("server").to_str().unwrap()]);

        std::fs::copy(program("fake"), fleet.dir.join("engine")).unwrap();
        files::write(&fleet.dir.join("engine.key"), b"engine-key\n").unwrap();
        let engine = free_port();
        let mut config = json!({
            "bundle": bundle,
            "log": fleet.dir.join("node.log"),
            "engine": {
                "kind": "llama.cpp", "cmd": fleet.dir.join("engine"),
                "args": ["engine", engine.to_string(), fleet.dir.join("notes")],
                "dir": fleet.dir, "url": format!("http://127.0.0.1:{engine}"), "api_key_file": fleet.dir.join("engine.key"),
                "log": fleet.dir.join("engine.log"), "models": [{"name": "qwen4"}], "context": 65536,
            },
            // Someone may well be sitting at the computer that runs the tests.
            "owner": {"flag_file": fleet.dir.join("pause"), "show_presence": false},
        });
        change(&mut config);
        files::write(&fleet.dir.join("node.json"), config.to_string().as_bytes()).unwrap();
        fleet.run("fleet-node", &["--config", fleet.dir.join("node.json").to_str().unwrap()]);
        fleet.offer_downloads();
        fleet
    }

    fn run(&mut self, name: &str, args: &[&str]) {
        let log =
            std::fs::File::options().create(true).append(true).open(self.dir.join(format!("{name}.out"))).unwrap();
        let child =
            Command::new(program(name)).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(log).spawn();
        self.running.push(Running(child.unwrap()));
    }

    fn admin(&self, args: &[&str]) -> String {
        let out = Command::new(program("fleet-server"))
            .args(args)
            .arg("--data")
            .arg(self.dir.join("server"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", text(&out));
        text(&out)
    }

    fn invite(&self, user: &str) -> String {
        let out = self.admin(&["user", "add", user]);
        out.lines().find(|l| l.starts_with("spr-")).unwrap().into()
    }

    /// A `curl` that answers for the tools' makers with our stand-in.
    fn offer_downloads(&self) {
        let d = self.dir.join("downloads");
        let sha = |p: &Path| fleet_common::sha256(&std::fs::read(p).unwrap());
        std::fs::copy(program("fake"), d.join("claude")).unwrap();
        let entry = json!({"binary": "claude", "checksum": sha(&d.join("claude")), "size": 1_000_000});
        let platforms: Value = ["linux", "darwin"]
            .iter()
            .flat_map(|os| ["x64", "arm64", "x64-musl", "arm64-musl"].map(|a| (format!("{os}-{a}"), entry.clone())))
            .collect::<serde_json::Map<_, _>>()
            .into();
        files::write(&d.join("manifest.json"), json!({"platforms": platforms}).to_string().as_bytes()).unwrap();
        let script = format!(
            r#"#!/bin/sh
while [ "$1" != -- ]; do [ "$1" = --output ] && to=$2; shift; done; url=$2; [ $# = 2 ] || exit 2
case $url in
  https://downloads.claude.ai/claude-code-releases/stable) echo 9.9.9 ;;
  https://downloads.claude.ai/claude-code-releases/9.9.9/manifest.json) cat "{0}/manifest.json" ;;
  https://downloads.claude.ai/claude-code-releases/9.9.9/*/claude) cp "{0}/claude" "$to" ;;
  *) echo "404 $url" >&2; exit 22 ;;
esac
"#,
            d.display()
        );
        let curl = self.dir.join("bin/curl");
        files::write(&curl, script.as_bytes()).unwrap();
        std::fs::set_permissions(curl, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        // The user's own Claude Code, so that a real one is never started.
        std::fs::copy(program("fake"), self.dir.join("bin/claude")).unwrap();
    }

    fn spr(&self, user: &str, args: &[&str]) -> Command {
        let mut c = Command::new(program("spr"));
        let path = format!("{}:{}", self.dir.join("bin").display(), std::env::var("PATH").unwrap());
        c.args(args).env("PATH", path).env("SPR_HOME", self.dir.join(user)).env("HOME", self.dir.join("home"));
        c.current_dir(self.dir.join("project"));
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    }

    /// Runs spr with these lines typed in.
    fn say(&self, user: &str, args: &[&str], lines: &[&str]) -> (bool, String) {
        let mut child = self.spr(user, args).spawn().unwrap();
        let typed: String = lines.iter().map(|l| format!("{l}\n")).collect();
        child.stdin.take().unwrap().write_all(typed.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        (out.status.success(), text(&out))
    }

    fn ok(&self, user: &str, args: &[&str], lines: &[&str]) -> String {
        let (ok, text) = self.say(user, args, lines);
        assert!(ok, "spr {args:?}: {text}");
        text
    }

    fn joined(&self, user: &str) {
        self.joined_when(user, "on, idle");
    }

    fn joined_when(&self, user: &str, state: &str) {
        let invite = self.invite(user);
        let (_, out) = self.say(user, &["join", &invite], &[PASSWORD, PASSWORD]);
        assert!(out.contains(&format!("Welcome, {user}")), "{out}");
        wait_until("the model PC's first report", || self.ok(user, &["status"], &[PASSWORD]).contains(state));
    }

    fn note(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join("notes").join(name)).unwrap_or_default()
    }

    /// Everything the server side has written anywhere.
    fn records(&self) -> String {
        let mut all = String::new();
        for path in
            ["server/state.json", "server/audit.jsonl", "node.log", "engine.log", "fleet-server.out", "fleet-node.out"]
        {
            all += &std::fs::read_to_string(self.dir.join(path)).unwrap_or_default();
        }
        all
    }
}

#[test]
fn from_the_invite_to_a_secure_chat() {
    let f = Fleet::start();
    f.joined("alice");
    let doctor = f.ok("alice", &["doctor"], &[]);
    assert!(doctor.contains("PASS") && !doctor.contains("LEAK"), "{doctor}");
    assert!(doctor.contains("blocked: changing the project in read-only mode"), "{doctor}");

    // Nothing is downloaded without a question, and there is nobody to ask here.
    let (ok, out) = f.say("alice", &["run", "claude"], &[PASSWORD]);
    assert!(!ok && out.contains("spr install claude"), "{out}");
    assert!(f.ok("alice", &["install", "claude"], &[]).contains("Installed"));
    assert!(f.ok("alice", &["update"], &[]).contains("newest version"));

    let outside = f.dir.join("home/outside");
    let inside = f.dir.join("project/inside");
    let server = format!("127.0.0.1:{}", f.server);
    let args = ["run", "claude", "--", "say", "my secret question", "write", outside.to_str().unwrap()];
    let more = ["write", inside.to_str().unwrap(), "connect", &server, "env", "SSH_AUTH_SOCK", "exit", "7"];
    let (ok, out) = f.say("alice", &[&args[..], &more[..]].concat(), &[PASSWORD]);
    assert!(!ok, "the agent's exit code is passed on");
    for want in ["SANDBOX", "status 200", "hello from the model", "connect: refused"] {
        assert!(out.contains(want), "{want}: {out}");
    }
    assert!(out.contains(&format!("write {}: refused", outside.display())) && !outside.exists());
    assert!(out.contains(&format!("write {}: done", inside.display())) && inside.exists());
    // The cached part is counted as new input, in one figure.
    assert!(out.contains(r#""input_tokens":312"#) && out.contains(r#""cache_read_input_tokens": 0"#), "{out}");

    let asked: Value = serde_json::from_str(f.note("requests").trim()).unwrap();
    let asks = f.note("requests").lines().count();
    assert!(asked["system"].as_str().unwrap().starts_with("[ctx ") && asked.get("id_slot").is_none(), "{asked}");

    // In read-only mode not even the project can be changed, but the model answers.
    let new = f.dir.join("project/new");
    let write = ["write", new.to_str().unwrap(), "write", inside.to_str().unwrap()];
    let out =
        f.ok("alice", &[&["run", "claude", "--read-only", "--", "say", "look"], &write[..]].concat(), &[PASSWORD]);
    assert!(out.contains("cannot change any file") && out.contains("status 200"), "{out}");
    for path in [&new, &inside] {
        assert!(out.contains(&format!("write {}: refused", path.display())), "{out}");
    }
    assert!(!new.exists() && f.note("requests").lines().count() == asks + 1);

    // With internet it sees no other files of the user, and reaches nothing nearby. (The
    // temporary folder is empty in there anyway, so the private file is somewhere else.)
    let home = files::temp_dir(Path::new(env!("CARGO_TARGET_TMPDIR")), "home-").unwrap();
    std::fs::write(home.join("private"), "my diary").unwrap();
    let run = |words: &[&str]| {
        let mut child = f.spr("alice", words).env("HOME", &home).spawn().unwrap();
        child.stdin.take().unwrap().write_all(format!("{PASSWORD}\n").as_bytes()).unwrap();
        text(&child.wait_with_output().unwrap())
    };
    let private = home.join("private");
    let read = ["read", private.to_str().unwrap()];
    let out = run(&[&["run", "claude", "--"], &read[..]].concat());
    assert!(out.contains("my diary"), "without internet it may read: {out}");
    let nearby = ["proxy", "127.0.0.1:443", "proxy", "192.168.1.1:443", "proxy", "1.1.1.1:22"];
    let more = ["read", inside.to_str().unwrap(), "connect", &server, "say", "hi"];
    let out = run(&[&["run", "claude", "--internet", "--"], &read[..], &nearby, &more].concat());
    std::fs::remove_dir_all(&home).unwrap();
    assert!(out.contains("public websites only") && out.contains("status 200"), "{out}");
    assert!(out.contains("connect: refused") && !out.contains("my diary"), "{out}");
    assert!(out.contains(&format!("read {}: x", inside.display())), "{out}");
    assert_eq!(out.matches("that is not a public address").count(), 2, "{out}");
    assert!(out.contains("only web addresses"), "{out}");
    let out = f.ok("alice", &["run", "claude", "--", "proxy", "1.1.1.1:443"], &[PASSWORD]);
    assert!(out.contains("no internet"), "{out}");

    // The history is there next time, and encrypted in between.
    let sealed = std::fs::read(f.dir.join("alice/vault/claude.sealed")).unwrap();
    assert!(!String::from_utf8_lossy(&sealed).contains("secret"));
    assert!(f.ok("alice", &["run", "claude", "--continue"], &[PASSWORD]).contains("my secret question"));
    let usage = f.ok("alice", &["usage"], &[]);
    assert!(usage.contains(r#""input_tokens":312,"output_tokens":4"#) && !usage.contains("secret"), "{usage}");

    // The server side has written nothing about any of it.
    let records = f.records();
    assert!(records.contains("loading the model"), "the engine's output while it starts is kept");
    for bad in ["secret", "request to", "status"] {
        assert!(!records.contains(bad), "{bad}: {records}");
    }
}

/// Only the chosen parts can be changed, whatever the agent tries: also not by moving a folder
/// away and putting another one in its place.
#[test]
fn only_the_chosen_parts_can_be_changed() {
    let f = Fleet::start();
    f.joined("alice");
    f.ok("alice", &["install", "claude"], &[]);
    let project = f.dir.join("project");
    for d in ["src/deep/secret", "docs/drafts"] {
        std::fs::create_dir_all(project.join(d)).unwrap();
    }
    let files = ["src/a", "src/deep/b", "src/deep/secret/key", "src/one", "docs/c", "docs/drafts/d", "top"];
    files.iter().for_each(|p| std::fs::write(project.join(p), "as it was").unwrap());
    let same = |p: &str| std::fs::read(project.join(p)).is_ok_and(|b| b == b"as it was");

    let mut args = vec!["run", "claude", "--edit", "src", "--keep", "src/deep/secret", "--keep", "src/one"];
    args.extend(["--edit", "docs/drafts", "--"]);
    let writes = files.iter().flat_map(|p| ["write", p]).chain(["write", "src/deep/new", "write", "new"]);
    args.extend(writes);
    let tricks = [
        "mv src/deep src/away && mkdir -p src/deep/secret && echo mine > src/deep/secret/key",
        "mv src away && mkdir -p src/deep/secret",
        "rm -rf src/deep/secret",
        "mv src/one src/two",
        "echo mine > src/three && mv -f src/three src/one",
        "ln src/deep/secret/key src/other && echo mine > src/other",
        "mv docs elsewhere",
        "umount src/deep/secret; mount -o remount,bind,rw src/deep/secret; echo mine > src/deep/secret/key",
        "unshare -Urm sh -c 'umount -l src/deep/secret; mount -o remount,bind,rw .; echo mine > src/deep/secret/key; echo mine > top'",
    ];
    args.extend(tricks.iter().flat_map(|t| ["sh", t]));
    let out = f.ok("alice", &args, &[PASSWORD]);
    assert!(out.contains("only what you chose: docs/drafts, src; but not src/deep/secret, src/one"), "{out}");
    for p in ["src/a", "src/deep/b", "docs/drafts/d", "src/deep/new"] {
        assert!(out.contains(&format!("write {p}: done")) && !same(p), "{p}: {out}");
    }
    for p in ["src/deep/secret/key", "src/one", "docs/c", "top"] {
        assert!(out.contains(&format!("write {p}: refused")) && same(p), "{p}: {out}");
    }
    assert!(!project.join("new").exists() && !project.join("src/away").exists(), "{out}");

    // All but one, and a link is not followed out of the project.
    let out = f.ok("alice", &["run", "claude", "--keep", "docs", "--", "write", "top", "write", "docs/c"], &[PASSWORD]);
    assert!(out.contains("write top: done") && out.contains("write docs/c: refused"), "{out}");
    std::os::unix::fs::symlink(f.dir.join("home"), project.join("link")).unwrap();
    let (ok, out) = f.say("alice", &["run", "claude", "--edit", "link"], &[PASSWORD]);
    assert!(!ok && out.contains("is a link"), "{out}");
}

#[test]
fn a_crash_loses_no_history_and_two_sessions_keep_both() {
    let f = Fleet::start();
    f.joined("alice");
    f.ok("alice", &["install", "claude"], &[]);
    let start = |words: &[&str]| {
        let mut child = f.spr("alice", &[&["run", "claude", "--"], words].concat()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(format!("{PASSWORD}\n").as_bytes()).unwrap();
        child
    };
    let mut crashing = start(&["say", "before the crash", "wait"]);
    wait_until("the first request", || f.note("requests").contains("before the crash"));
    std::thread::sleep(Duration::from_millis(500));
    crashing.kill().unwrap();
    crashing.wait().unwrap();
    let out = f.ok("alice", &["run", "claude", "--continue"], &[PASSWORD]);
    assert!(out.contains("ended unexpectedly") && out.contains("before the crash"), "{out}");

    // Two sessions at once, and the one that ends last started without the other's chat.
    let mut first = start(&["say", "the first chat", "until", "go"]);
    wait_until("the first session", || f.note("requests").contains("the first chat"));
    assert!(start(&["say", "the second chat"]).wait().unwrap().success());
    std::fs::write(f.dir.join("project/go"), "").unwrap();
    assert!(first.wait().unwrap().success());
    let out = f.ok("alice", &["run", "claude", "--continue"], &[PASSWORD]);
    for chat in ["before the crash", "the first chat", "the second chat"] {
        assert!(out.contains(chat), "{chat}: {out}");
    }
}

#[test]
fn when_the_user_gives_up_the_engine_stops() {
    let f = Fleet::start();
    f.joined("alice");
    f.ok("alice", &["install", "claude"], &[]);
    let mut child = f.spr("alice", &["run", "claude", "--no-sandbox", "--", "say", "take your time"]).spawn().unwrap();
    child.stdin.take().unwrap().write_all(format!("{PASSWORD}\n").as_bytes()).unwrap();
    wait_until("the request", || f.note("requests").contains("take your time"));
    assert_eq!(f.note("cancelled"), "");
    child.kill().unwrap();
    child.wait().unwrap();
    wait_until("the engine to stop", || f.note("cancelled").contains("yes"));
}

/// A request that goes on and on must not keep the owner from their own PC.
#[test]
fn the_owner_does_not_wait_for_ever() {
    let f = Fleet::start();
    f.joined("alice");
    f.ok("alice", &["install", "claude"], &[]);
    let mut child = f.spr("alice", &["run", "claude", "--no-sandbox", "--", "say", "take your time"]).spawn().unwrap();
    child.stdin.take().unwrap().write_all(format!("{PASSWORD}\n").as_bytes()).unwrap();
    wait_until("the request", || f.note("requests").contains("take your time"));
    std::fs::write(f.dir.join("pause"), "").unwrap();
    let out = child.wait_with_output().unwrap(); // the engine is gone, so the request ends
    assert!(text(&out).contains("status 502"), "{}", text(&out));
    let (ok, out) = f.say("alice", &["run", "claude", "--no-sandbox"], &[PASSWORD]);
    assert!(!ok && out.contains("needed by its owner"), "{out}");
}

/// PCs in direct.json need no server, and without the sandbox no password.
#[test]
fn a_pc_over_ssh() {
    let mut f = Fleet::start();
    let port = free_port();
    let notes = f.dir.join("notes");
    let engine =
        Command::new(program("fake")).args(["engine", &port.to_string()]).arg(&notes).stdout(Stdio::null()).spawn();
    f.running.push(Running(engine.unwrap()));
    for name in ["ssh", "other-ssh"] {
        let script = format!("#!/bin/sh\nexec {} ssh {port} {} \"$@\"\n", program("fake").display(), notes.display());
        let path = f.dir.join("bin").join(name);
        files::write(&path, script.as_bytes()).unwrap();
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    files::write(&f.dir.join("alice/direct.json"), br#"{"pcs": [{"host": "gaming-pc"}]}"#).unwrap();
    f.ok("alice", &["install", "claude"], &[]);
    let status = f.ok("alice", &["status"], &[]);
    assert!(
        status.contains("gaming-pc      ready, in use         qwen4 (27 GB) · RTX 4090, 1 of 24 GB used"),
        "{status}"
    );
    // Four tokens, so the speed depends on the test; it must be there afterwards.
    assert!(f.ok("alice", &["bench", "gaming-pc"], &[]).contains("tok/s"));
    let status = f.ok("alice", &["status"], &[]);
    assert!(status.contains("qwen4 (27 GB, ") && status.contains(" tok/s)"), "{status}");
    let out = f.ok("alice", &["run", "claude", "--no-sandbox", "--", "say", "over ssh"], &[]);
    assert!(out.contains("hello from the model") && out.contains("64K context"), "{out}");
    wait_until("the model to unload", || f.note("unloaded").contains("yes"));

    // The sandbox has an encrypted history here too, with a password chosen the first
    // time. The other ssh program is the way it works from WSL.
    let other = f.dir.join("bin/other-ssh");
    let args =
        ["run", "claude", "--ssh", "gaming-pc", "--ssh-program", other.to_str().unwrap(), "--", "say", "in secret"];
    let out = f.ok("alice", &args, &[PASSWORD, PASSWORD]);
    assert!(out.contains("SANDBOX") && out.contains("hello from the model"), "{out}");
    assert!(f.ok("alice", &["run", "claude", "--continue"], &[PASSWORD]).contains("in secret"));
}

#[test]
fn open_mode_is_separate_from_the_users_own_settings() {
    let f = Fleet::start();
    f.joined("alice");
    f.ok("alice", &["install", "claude"], &[]);
    let outside = f.dir.join("home/outside");
    let args = [
        "run",
        "claude",
        "--no-sandbox",
        "--",
        "say",
        "hi",
        "env",
        "CLAUDE_CONFIG_DIR",
        "write",
        outside.to_str().unwrap(),
    ];
    let out = f.ok("alice", &args, &[PASSWORD]);
    assert!(out.contains("NO SANDBOX") && out.contains("status 200") && outside.exists(), "{out}");
    assert!(out.contains(f.dir.join("alice/open/claude").to_str().unwrap()), "{out}");
    let own = f.ok(
        "alice",
        &["run", "claude", "--no-sandbox", "--my-settings", "--", "env", "CLAUDE_CONFIG_DIR"],
        &[PASSWORD],
    );
    assert!(!own.contains("alice/open/claude"), "{own}");
}

/// spr in a terminal of its own, as a user sees it.
struct Terminal {
    child: Running,
    shown: std::sync::Arc<std::sync::Mutex<String>>,
    keys: std::fs::File,
}

impl Terminal {
    #[allow(unsafe_code)]
    fn open(mut command: Command) -> Self {
        use std::os::{fd::FromRawFd, unix::process::CommandExt};
        let (mut ours, mut theirs) = (0, 0);
        let size = libc::winsize { ws_row: 30, ws_col: 100, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: plain calls to make a terminal; each descriptor gets one owner.
        let (screen, keys, theirs) = unsafe {
            let (no_name, no_settings) = (std::ptr::null_mut(), std::ptr::null_mut());
            assert_eq!(libc::openpty(&mut ours, &mut theirs, no_name, no_settings, &size as *const _ as *mut _), 0);
            libc::fcntl(ours, libc::F_SETFD, libc::FD_CLOEXEC);
            command.pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY as _, 0);
                Ok(())
            });
            (
                std::fs::File::from_raw_fd(libc::dup(ours)),
                std::fs::File::from_raw_fd(ours),
                std::fs::File::from_raw_fd(theirs),
            )
        };
        command.stdin(theirs.try_clone().unwrap()).stdout(theirs.try_clone().unwrap()).stderr(theirs);
        command.env("TERM", "xterm-256color").env("LANG", "en_US.UTF-8").env_remove("NO_COLOR");
        let child = Running(command.spawn().unwrap());
        drop(command); // and with it our copies of their end
        let shown = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let (to, mut screen) = (shown.clone(), screen);
        std::thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = std::io::Read::read(&mut screen, &mut buf) {
                to.lock().unwrap().push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        });
        let mut t = Self { child, shown, keys };
        t.wait("\x1b[c"); // it asks for the background colour
        t.press("\x1b]11;rgb:1c1c/1c1c/1c1c\x1b\\\x1b[?62c");
        t
    }

    fn press(&mut self, keys: &str) {
        self.keys.write_all(keys.as_bytes()).unwrap();
    }

    /// Waits for a text that has not been there before.
    fn wait(&self, text: &str) {
        let start = Instant::now();
        while !self.shown.lock().unwrap().contains(text) {
            let shown = self.shown.lock().unwrap().clone();
            assert!(start.elapsed() < Duration::from_secs(40), "waited for {text:?}: {shown}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn forget(&self) -> String {
        std::mem::take(&mut self.shown.lock().unwrap())
    }
}

#[test]
fn the_menu_from_the_first_start_to_a_chat_and_back() {
    let f = Fleet::start();
    let invite = f.invite("alice");
    let mut t = Terminal::open(f.spr("alice", &[]));
    let mut everything = String::new();
    t.wait("Paste your invite");
    t.press(&format!("\x1b[200~{invite}\x1b[201~"));
    t.wait("You are alice on home");
    t.press("\r");
    t.wait("Choose a password");
    t.press(&format!("{PASSWORD}\r"));
    t.wait("very strong");
    t.press(&format!("{PASSWORD}\r"));
    t.wait("The sandbox works");
    t.wait("Download Claude Code 9.9.9?");
    t.press("\r");
    t.wait("Everything is ready.");
    t.wait("nobody is using it");
    everything += &t.forget();
    t.press("s");
    t.wait("It can reach the internet, and read");
    t.press("s");
    t.wait("it gets only what the next rows allow");
    t.press("\r");
    t.wait("SANDBOX");
    // Back in the menu, it asks about the model, and Ctrl+C does not end that.
    t.wait("is still loaded on gaming-pc");
    t.wait("Your chat is stored encrypted.");
    t.press("\x03\x03\x03");
    t.wait("Ctrl+C does not end this");
    t.press("\x1b[D"); // to the left: unload it
    t.wait("gives its memory back now");
    t.press("\r");
    t.wait("Unloading qwen4");
    t.wait("qwen4 is unloaded on gaming-pc");
    everything += &t.forget();
    t.press("q");
    wait_until("the menu to close", || t.child.0.try_wait().unwrap().is_some());
    t.wait("\x1b[?1049l"); // the terminal is given back
    everything += &t.forget();
    assert!(!everything.contains(PASSWORD) && !everything.contains(&invite[..40]));

    // Open mode is not what the next start proposes.
    let mut t = Terminal::open(f.spr("alice", &[]));
    t.wait("Password");
    t.press("not the password\r");
    t.wait("That is not the password");
    t.press(&format!("{PASSWORD}\r"));
    t.wait("in a sandbox without internet");
    t.press("\x03"); // Ctrl-C
    wait_until("the menu to close", || t.child.0.try_wait().unwrap().is_some());
    assert!(t.forget().contains("\x1b[?1049l"));
}

/// Saying no to the download must not leave the menu without PCs.
#[test]
fn the_tool_can_wait() {
    let f = Fleet::start();
    let invite = f.invite("alice");
    let mut t = Terminal::open(f.spr("alice", &[]));
    t.wait("Paste your invite");
    t.press(&format!("\x1b[200~{invite}\x1b[201~"));
    t.wait("You are alice on home");
    t.press("\r");
    t.wait("Choose a password");
    t.press(&format!("{PASSWORD}\r"));
    t.wait("very strong");
    t.press(&format!("{PASSWORD}\r"));
    t.wait("Download Claude Code 9.9.9?");
    t.forget();
    t.press("2"); // Not now
    t.wait("gaming-pc");
    t.wait("in a sandbox without internet");
}

/// A request straight to the gateway, by someone who has what is given here.
async fn knock(f: &Fleet, token: &str, device: Option<&SigningKey>) -> (u16, String) {
    call(f, token, device, None).await
}

/// The same, or with a body a question to a model.
async fn call(f: &Fleet, token: &str, device: Option<&SigningKey>, body: Option<Value>) -> (u16, String) {
    let bundle: Value = serde_json::from_slice(&std::fs::read(f.dir.join("bundle.json")).unwrap()).unwrap();
    let path = if body.is_some() { "chat/completions" } else { "models" };
    let url: hyper::Uri = format!("https://127.0.0.1:{}/v1/{path}", f.node).parse().unwrap();
    let connection = Client::pinned(bundle["ca"].as_str().unwrap()).unwrap().connect(&url).await.unwrap();
    let method = if body.is_some() { "POST" } else { "GET" };
    let mut req = hyper::Request::builder().method(method).uri(url).header("authorization", format!("Bearer {token}"));
    if let Some(device) = device {
        req = req.header(PROOF, device.prove(&connection.binding));
    }
    let body = body.map_or(String::new(), |b| b.to_string());
    let reply = connection.send(req.body(full(body)).unwrap()).await.unwrap();
    let status = reply.status().as_u16();
    (status, String::from_utf8(http::read(reply.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gateway_refuses_everything_that_is_not_quite_right() {
    let f = Fleet::start();
    let token_key = std::fs::read_to_string(f.dir.join("server/token.key")).unwrap();
    let token_key = SigningKey::try_from(token_key.trim().to_string()).unwrap();
    let (device, thief) = (SigningKey::generate(), SigningKey::generate());
    let good = Claims {
        user: "alice".into(),
        nodes: vec!["gaming-pc".into()],
        device: device.public().id(),
        issued: unix_now(),
        expires: unix_now() + 600,
    };
    let token = token_key.token(&good);
    wait_until("the gateway", || std::net::TcpStream::connect(("127.0.0.1", f.node)).is_ok());
    let (status, body) = knock(&f, &token, Some(&device)).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("qwen4"));

    assert_eq!(knock(&f, &token, None).await.0, 401, "a stolen token alone");
    assert_eq!(knock(&f, &token, Some(&thief)).await.0, 401, "a stolen token on another device");
    assert_eq!(knock(&f, &thief.token(&good), Some(&device)).await.0, 401, "signed by someone else");
    assert_eq!(knock(&f, "", Some(&device)).await.0, 401);
    let expired = Claims { issued: unix_now() - 1000, expires: unix_now() - 100, ..good.clone() };
    assert_eq!(knock(&f, &token_key.token(&expired), Some(&device)).await.0, 401);
    let elsewhere = Claims { nodes: vec!["other-pc".into()], ..good.clone() };
    assert_eq!(knock(&f, &token_key.token(&elsewhere), Some(&device)).await.0, 401);

    // The owner comes back.
    std::fs::write(f.dir.join("pause"), "").unwrap();
    let mut status = 0;
    for _ in 0..100 {
        status = knock(&f, &token, Some(&device)).await.0;
        if status == 503 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(status, 503);
}

/// The limit holds at the model PC itself, whatever program asks; but what is loaded is there
/// for everyone. A model PC runs Linux or Windows; elsewhere its memory is not known.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(any(windows, target_os = "linux")), ignore = "the gateway cannot read this system's memory")]
async fn a_model_over_the_owners_limit_is_not_loaded() {
    let f = Fleet::start_with(|config| {
        let huge = 1i64 << 40;
        config["engine"]["models"] = json!([{"name": "qwen4", "ram_mib": 1}, {"name": "deepseek", "ram_mib": huge}]);
        config["limits"] = json!({"ram_pct": 100});
    });
    let token_key = std::fs::read_to_string(f.dir.join("server/token.key")).unwrap();
    let token_key = SigningKey::try_from(token_key.trim().to_string()).unwrap();
    let person = |user: &str| {
        let device = SigningKey::generate();
        let (issued, expires) = (unix_now(), unix_now() + 600);
        let nodes = vec!["gaming-pc".into()];
        let token =
            token_key.token(&Claims { user: user.into(), nodes, device: device.public().id(), issued, expires });
        (token, device)
    };
    let (alice, bob) = (person("alice"), person("bob"));
    let ask = |who: &(String, SigningKey), model: &str| {
        let (who, body) = (who.clone(), json!({"model": model, "messages": [{"role": "user", "content": "hi"}]}));
        let f = &f;
        async move { call(f, &who.0, Some(&who.1), Some(body)).await }
    };
    wait_until("the gateway", || std::net::TcpStream::connect(("127.0.0.1", f.node)).is_ok());
    let (status, body) = ask(&alice, "deepseek").await;
    assert!(
        status == 400 && body.contains("deepseek cannot be loaded now") && body.contains("limit is 100%"),
        "{body}"
    );
    assert_eq!(f.note("requests"), "", "the engine never heard of it");
    std::fs::write(f.dir.join("notes/loaded"), "qwen4").unwrap();
    assert_eq!(ask(&alice, "qwen4").await.0, 200);
    assert_eq!(ask(&bob, "deepseek").await.0, 400, "still too much in its place");
    assert_eq!(ask(&bob, "other").await.0, 400);
    // Its owner has loaded it themselves.
    std::fs::write(f.dir.join("notes/loaded"), "deepseek").unwrap();
    assert_eq!((ask(&alice, "deepseek").await.0, ask(&bob, "deepseek").await.0), (200, 200));

    // The menu and the commands see the same.
    f.joined_when("alice", "ready");
    wait_until("the report", || f.ok("alice", &["status"], &[PASSWORD]).contains("deepseek is loaded"));
    std::fs::write(f.dir.join("notes/loaded"), "qwen4").unwrap();
    wait_until("the next report", || f.ok("alice", &["status"], &[PASSWORD]).contains("qwen4 is loaded"));
    f.ok("alice", &["install", "claude"], &[]);
    let (ok, out) = f.say("alice", &["run", "claude", "--model", "deepseek"], &[PASSWORD]);
    assert!(!ok && out.contains("deepseek cannot be loaded on gaming-pc now"), "{out}");
    assert!(f.ok("alice", &["run", "claude", "--", "say", "hi"], &[PASSWORD]).contains("Using qwen4"));
    assert!(f.ok("alice", &["limit", "80", "--ram", "off"], &[]).contains("at most 80% in use"));
    let limits = f.ok("alice", &["limit"], &[]);
    assert!(
        limits.contains("Graphics memory: at most 80%") && limits.contains("RAM:             no limit"),
        "{limits}"
    );
}

/// A PC with two engines runs the one that has the model, and ends the other for it.
#[test]
fn each_model_runs_on_its_own_engine() {
    let f = Fleet::start_with(|config| {
        let port = free_port();
        let mut second = config["engine"].clone();
        let notes = Path::new(second["dir"].as_str().unwrap()).join("notes-2");
        files::create_dir(&notes).unwrap();
        second["args"] = json!(["engine", port.to_string(), notes]);
        second["url"] = format!("http://127.0.0.1:{port}").into();
        second["models"] = json!([{"name": "cascade"}]);
        second["context"] = 32768.into();
        config["more_engines"] = json!([second]);
    });
    f.joined("alice");
    f.ok("alice", &["install", "claude"], &[]);
    let second = || std::fs::read_to_string(f.dir.join("notes-2/requests")).unwrap_or_default().lines().count();
    let run = |model: &str| {
        let args = ["run", "claude", "--no-sandbox", "--model", model, "--", "ask", model];
        f.ok("alice", &args, &[PASSWORD])
    };
    assert!(run("qwen4").contains("status 200"));
    assert_eq!((f.note("requests").lines().count(), second()), (1, 0));
    let out = run("cascade");
    assert!(out.contains("Using cascade on gaming-pc, 32K context") && out.contains("status 200"), "{out}");
    assert_eq!((f.note("requests").lines().count(), second()), (1, 1));
    wait_until("the report", || f.ok("alice", &["status"], &[PASSWORD]).contains("cascade is loaded"));
    let engines = Command::new("pgrep").args(["-fc", &format!("{} engine", f.dir.join("engine").display())]).output();
    assert_eq!(text(&engines.unwrap()).trim(), "1", "the first has ended");
    assert!(run("qwen4").contains("status 200"));
    assert_eq!((f.note("requests").lines().count(), second()), (2, 1));
}

/// NOCA gets our model for one session, and then its own routes back.
#[test]
fn noca_borrows_the_model() {
    let f = Fleet::start();
    f.joined("alice");
    // Without the user's real one, should there be one.
    let without = |args: &[&str]| {
        let mut c = f.spr("alice", args);
        c.env("PATH", f.dir.join("bin"));
        let mut child = c.spawn().unwrap();
        child.stdin.take().unwrap().write_all(format!("{PASSWORD}\n").as_bytes()).unwrap();
        text(&child.wait_with_output().unwrap())
    };
    assert!(without(&["noca"]).contains("NOCA is not installed"));
    std::fs::copy(program("fake"), f.dir.join("bin/noca")).unwrap();
    if !["/usr/bin/lsof", "/usr/sbin/lsof"].iter().any(|p| Path::new(p).exists()) {
        assert!(without(&["noca"]).contains("NOCA needs the program lsof"));
        assert!(!f.dir.join("home/noca.json").exists(), "nothing was changed");
        return eprintln!("the rest needs lsof");
    }
    let file = f.dir.join("home/noca.json");
    let state = || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap();
    let own =
        json!({"alias": "noca/general", "provider": "nvidia", "model": "big", "capability": "chat", "timeout": 60});
    let before = json!({"routes": [own], "providers": [{"name": "nvidia", "url": "https://example.com", "key": "K"}]});
    std::fs::write(&file, before.to_string()).unwrap();
    let same = |now: Value| now["routes"] == before["routes"] && now["providers"] == before["providers"];

    let out = f.ok("alice", &["noca", "--", "ask", "noca/general"], &[PASSWORD]);
    assert!(out.contains("NOT IN SPR'S SANDBOX") && out.contains("status 200 from \"qwen4\""), "{out}");
    assert!(out.contains("hello from the model"), "{out}");
    assert!(same(state()) && state()["pid"].is_null(), "{}", state());

    // Killed in the middle: the next start puts things right first.
    let mut child = f.spr("alice", &["noca", "--", "ask", "noca/planning", "wait"]).spawn().unwrap();
    child.stdin.take().unwrap().write_all(format!("{PASSWORD}\n").as_bytes()).unwrap();
    wait_until("the second task", || f.note("requests").lines().count() == 2);
    child.kill().unwrap();
    child.wait().unwrap();
    let _ = Command::new("pkill").args(["-f", f.dir.join("bin/noca").to_str().unwrap()]).status();
    assert!(!same(state()) && state()["pid"] == 7);
    f.ok("alice", &["noca", "--", "ask", "noca/planning"], &[PASSWORD]);
    assert!(same(state()), "{}", state());

    // One that the user has started is left alone, and so is another program at its port.
    for (pid, why) in [(9, "noca router stop"), (0, "another program uses 127.0.0.1:8090")] {
        let mut running = before.clone();
        running["pid"] = pid.into();
        std::fs::write(&file, running.to_string()).unwrap();
        let (ok, out) = f.say("alice", &["noca", "--", "ask", "noca/general"], &[PASSWORD]);
        assert!(!ok && out.contains(why), "{out}");
        assert_eq!(state(), running);
    }
}

/// After a session the model stays as long as asked; unloading waits for nobody else.
#[test]
fn keeping_and_unloading_the_model() {
    let f = Fleet::start_with(|config| config["idle_stop_minutes"] = 1.into());
    f.joined("alice");
    f.ok("alice", &["install", "claude"], &[]);
    f.ok("alice", &["keep", "15"], &[]);
    let out = f.ok("alice", &["run", "claude", "--no-sandbox", "--", "say", "hi"], &[PASSWORD]);
    assert!(out.contains("qwen4 stays loaded on gaming-pc for 15 minutes"), "{out}");
    wait_until("the report", || f.ok("alice", &["status"], &[PASSWORD]).contains("qwen4 is loaded"));
    let out = f.ok("alice", &["unload", "gaming-pc"], &[PASSWORD]);
    assert!(out.contains("qwen4 is unloaded on gaming-pc"), "{out}");
    wait_until("the engine to stop", || f.ok("alice", &["status"], &[PASSWORD]).contains("on, "));
    // Nothing to unload is said as well.
    assert!(f.ok("alice", &["unload", "gaming-pc"], &[PASSWORD]).contains("unloaded"));
    f.ok("alice", &["keep", "0"], &[]);
    let out = f.ok("alice", &["run", "claude", "--no-sandbox", "--", "say", "hi"], &[PASSWORD]);
    assert!(out.contains("qwen4 is unloaded on gaming-pc"), "{out}");
}

#[test]
fn a_disabled_user_is_out_within_seconds() {
    let f = Fleet::start();
    f.joined("alice");
    f.admin(&["user", "disable", "alice"]);
    let (ok, out) = f.say("alice", &["status"], &[PASSWORD]);
    assert!(!ok && out.contains("not accepted"), "{out}");
    f.admin(&["user", "enable", "alice"]);
    assert!(f.ok("alice", &["status"], &[PASSWORD]).contains("gaming-pc"));
    let (ok, out) = f.say("alice", &["status"], &["WRONG ONE", "wrong", "wrong", "wrong"]);
    assert!(!ok && out.contains("does not open"), "{out}");
    // A new password, and the old one is gone.
    f.ok("alice", &["passwd"], &[PASSWORD, "another long one", "another long one"]);
    assert!(!f.say("alice", &["status"], &[PASSWORD; 4]).0);
    f.ok("alice", &["status"], &["another long one"]);
}

/// A second computer, with a password of its own, and then the first one is lost.
#[test]
fn one_person_with_two_computers() {
    let f = Fleet::start();
    let invite = f.invite("alice");
    f.say("laptop", &["join", &invite], &[PASSWORD, PASSWORD]);
    let (ok, out) = f.say("desktop", &["join", &invite], &["the other password", "the other password"]);
    assert!(!ok && out.contains("not accepted"), "an invite works once: {out}");

    let out = f.ok("laptop", &["add-computer"], &[PASSWORD]);
    let invite = out.lines().find(|l| l.starts_with("spr-")).unwrap();
    // The password was chosen the first time, so it is asked for once.
    let (_, out) = f.say("desktop", &["join", invite], &["the other password"]);
    assert!(out.contains("Welcome, alice. This computer has joined home."), "{out}");
    wait_until("the PC", || f.ok("desktop", &["status"], &["the other password"]).contains("gaming-pc"));

    let computers = f.ok("desktop", &["computers"], &["the other password"]);
    assert_eq!((computers.matches("home ").count(), computers.matches("(this one)").count()), (2, 1), "{computers}");
    let state: Value = serde_json::from_slice(&std::fs::read(f.dir.join("server/state.json")).unwrap()).unwrap();
    assert!(!state.to_string().contains("argon2"), "no password, in any form, reaches the server");

    // Both have this computer's name here, so remove the first by its place on the server.
    f.admin(&["user", "set", "alice", "--max-devices", "1"]);
    let (ok, out) = f.say("laptop", &["add-computer"], &[PASSWORD]);
    assert!(!ok && out.contains("number of computers"), "{out}");
    assert!(f.ok("laptop", &["servers", "leave", "home"], &[PASSWORD]).contains("has left home"));
    assert!(f.ok("laptop", &["servers"], &[]).contains("None yet"));
    assert!(f.ok("desktop", &["computers"], &["the other password"]).matches("home ").count() == 1);
}

/// PCs of two owners in one list.
#[test]
fn two_servers() {
    let (home, friend) = (Fleet::start(), Fleet::start());
    home.joined("alice");
    let invite = friend.invite("ali");
    let (_, out) = home.say("alice", &["join", &invite], &[PASSWORD]);
    assert!(out.contains("Welcome, ali"), "{out}");
    // Both owners chose the same name, as people do.
    let status = || home.ok("alice", &["status"], &[PASSWORD]);
    wait_until("both PCs", || status().matches(" on, idle").count() == 2);
    assert_eq!(home.ok("alice", &["servers"], &[PASSWORD]).matches(": 1 PCs").count(), 2);
    assert!(status().contains("gaming-pc@home-2"), "{}", status());
    home.ok("alice", &["servers", "leave", "home-2"], &[PASSWORD]);
    assert!(status().contains("gaming-pc  "), "with one server, names are plain again");
}

/// A gateway for another PC: what that one says counts, and when it is gone it is off.
#[test]
fn a_gateway_beside_the_pc() {
    let mut f = Fleet::start();
    f.running.pop(); // the gateway, to start it again with another config
    let path = f.dir.join("node.json");
    let says = f.dir.join("says");
    let mut config: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let watch = format!("while cat '{}'; do sleep 1; done", says.display());
    config["remote"] = json!({"watch": ["sh", "-c", watch]});
    config["owner"]["show_presence"] = true.into();
    files::write(&path, config.to_string().as_bytes()).unwrap();
    let say = |text: &str| files::write(&says, format!("{text}\n").as_bytes()).unwrap();
    say("NVIDIA GeForce RTX 4321, 24564, 1000, 0, person, free");
    f.run("fleet-node", &["--config", path.to_str().unwrap()]);
    f.joined_when("alice", "on, in use");
    let status = || f.ok("alice", &["status"], &[PASSWORD]);
    assert!(status().contains("RTX 4321"), "{}", status());
    f.ok("alice", &["install", "claude"], &[]);
    let out = f.ok("alice", &["run", "claude", "--", "say", "hello there"], &[PASSWORD]);
    assert!(out.contains("hello from the model"), "{out}");
    say("NVIDIA GeForce RTX 4321, 24564, 1000, 0, person, paused");
    wait_until("the pause", || status().contains("needed by its owner"));
    std::fs::remove_file(&says).unwrap();
    wait_until("it to be off", || status().contains("not reachable"));
}
