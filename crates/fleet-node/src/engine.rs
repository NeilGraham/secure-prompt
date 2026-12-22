//! Starting and stopping the engine, and knowing whether it is ready.

use crate::{log::log, system};
use fleet_common::{
    api::Model,
    http::{self, Client},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    sync::watch,
    time::{sleep, timeout},
};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    kind: Kind,
    cmd: String,
    #[serde(default)]
    args: Vec<String>,
    /// More arguments, one per line; lines starting with # are comments.
    args_file: Option<PathBuf>,
    dir: PathBuf,
    /// Where the engine listens, such as http://127.0.0.1:8080.
    pub url: String,
    pub api_key_file: PathBuf,
    /// The engine's output while it loads.
    log: Option<PathBuf>,
    pub models: Vec<Model>,
    pub context: u64,
    /// How many models the engine keeps loaded at the same time, as in its own settings.
    #[serde(default = "one")]
    pub max_loaded_models: usize,
}

fn one() -> usize {
    1
}

/// How long a request waits for the model to load.
const READY_WAIT: Duration = Duration::from_secs(240);

#[derive(Clone, Copy, PartialEq, Deserialize)]
pub enum Kind {
    #[serde(rename = "basalt")]
    Basalt,
    #[serde(rename = "llama.cpp")]
    LlamaCpp,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Stopped,
    Starting,
    Ready,
    Stopping,
    Failed,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Stopped => "stopped",
            State::Starting => "starting",
            State::Ready => "ready",
            State::Stopping => "stopping",
            State::Failed => "failed",
        }
    }
}

/// A handle to the engine. While it runs, one task (`supervise`) owns the process.
#[derive(Clone)]
pub struct Engine {
    config: Arc<Config>,
    key: Arc<str>,
    state: watch::Sender<State>,
}

impl Engine {
    pub fn new(config: Config, key: String) -> Self {
        Self { config: Arc::new(config), key: key.into(), state: watch::Sender::new(State::Stopped) }
    }

    pub fn url(&self) -> &str {
        &self.config.url
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn offers(&self, model: &str) -> bool {
        self.config.models.iter().any(|m| m.name == model)
    }

    pub fn state(&self) -> State {
        *self.state.borrow()
    }

    /// To wait for the next change of the state.
    pub fn changes(&self) -> watch::Receiver<State> {
        self.state.subscribe()
    }

    /// Changes the state if it is one of `from`; tells whether it did.
    fn change(&self, from: &[State], to: State) -> bool {
        self.state.send_if_modified(|s| {
            let change = from.contains(s);
            if change {
                *s = to;
            }
            change
        })
    }

    /// An engine left running by an earlier gateway cannot be stopped when idle or
    /// for the owner, so end it; it starts again on demand.
    pub async fn end_orphan(&self) {
        if self.healthy().await {
            log(&format!("ending an engine left at {}", self.config.url));
            kill_orphan(&self.config.cmd).await;
        }
    }

    async fn healthy(&self) -> bool {
        let check = async {
            let req = http::hyper::Request::get(format!("{}/health", self.config.url)).body(http::full("")).ok()?;
            let reply = Client::plain().send(req).await.ok()?;
            let ok = reply.status() == 200;
            let body = http::read(reply.into_body(), 64 << 10).await.ok()?;
            Some(ok && says_ready(self.config.kind, &body))
        };
        timeout(Duration::from_secs(3), check).await.ok().flatten().unwrap_or(false)
    }

    /// The models in its memory now. It only asks: nothing is started or loaded by this.
    pub async fn loaded(&self) -> Vec<String> {
        if self.state() != State::Ready {
            return vec![];
        }
        let ask = async {
            let req = http::hyper::Request::get(format!("{}/v1/models", self.config.url))
                .header("authorization", format!("Bearer {}", self.key))
                .body(http::full(""))
                .ok()?;
            http::read(Client::plain().send(req).await.ok()?.into_body(), 4 << 20).await.ok()
        };
        let answer = timeout(Duration::from_secs(3), ask).await.ok().flatten().unwrap_or_default();
        says_loaded(&answer, &self.config.models)
    }

    /// Starts the engine unless it is running.
    pub fn start(&self) {
        if self.change(&[State::Stopped, State::Failed], State::Starting) {
            tokio::spawn(self.clone().supervise());
        }
    }

    /// Stops the engine if it is ready. The state changes at once, so a request
    /// arriving now waits for a fresh start instead of meeting a dying engine.
    pub fn stop(&self) {
        self.change(&[State::Ready], State::Stopping);
    }

    /// Ends the engine, also while it is only starting, and waits until it is gone.
    pub async fn end(&self) {
        self.change(&[State::Starting, State::Ready], State::Stopping);
        let _ = self.state.subscribe().wait_for(|s| matches!(s, State::Stopped | State::Failed)).await;
    }

    /// Starts the engine if needed and waits until it answers.
    pub async fn ready(&self) -> Result<(), &'static str> {
        let wait = async {
            let mut state = self.state.subscribe();
            let _ = state.wait_for(|s| *s != State::Stopping).await;
            for _ in 0..2 {
                self.start();
                let settled = state.wait_for(|s| !matches!(s, State::Starting | State::Stopping)).await.map(|s| *s);
                if matches!(settled, Ok(State::Ready)) {
                    return Ok(());
                }
            }
            Err("engine failed to start")
        };
        timeout(READY_WAIT, wait).await.unwrap_or(Err("still loading, try again shortly"))
    }

    async fn supervise(self) {
        let mut engine = match self.launch() {
            Ok(child) => child,
            Err(e) => {
                log(&format!("engine start: {e}"));
                self.state.send_replace(State::Failed);
                return;
            }
        };
        let startup = StartupLog::open(&self.config.log);
        startup.keep(engine.stdout.take());
        startup.keep(engine.stderr.take());
        let mut state = self.state.subscribe();
        loop {
            tokio::select! {
                status = engine.wait() => {
                    log(&format!("engine exited by itself: {}", status.map_or_else(|e| e.to_string(), |s| s.to_string())));
                    self.state.send_replace(State::Failed);
                    return;
                }
                () = async { drop(state.wait_for(|s| *s == State::Stopping).await) } => {
                    end(&mut engine).await;
                    self.state.send_replace(State::Stopped);
                    return;
                }
                _ = sleep(Duration::from_secs(1)), if self.state() == State::Starting => {
                    if self.healthy().await {
                        startup.stop(); // before any request is let through
                        self.change(&[State::Starting], State::Ready);
                    }
                }
            }
        }
    }

    fn launch(&self) -> std::io::Result<Child> {
        let c = &self.config;
        let mut args = c.args.clone();
        if let Some(file) = &c.args_file {
            let text = std::fs::read_to_string(file)?;
            args.extend(text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from));
        }
        let mut command = Command::new(&c.cmd);
        command.args(args).current_dir(&c.dir).stdin(Stdio::null());
        // No settings from outside the config, no downloads, no telemetry.
        for (name, _) in std::env::vars_os() {
            let n = name.to_string_lossy().to_uppercase();
            if n.starts_with("LLAMA_ARG_") || n.starts_with("HF_") || n.ends_with("_PROXY") || n == "BASALT_API_KEY" {
                command.env_remove(&name);
            }
        }
        command.envs([("HF_HUB_OFFLINE", "1"), ("HF_HUB_DISABLE_TELEMETRY", "1"), ("DO_NOT_TRACK", "1")]);
        let output = || {
            if c.log.is_some() { Stdio::piped() } else { Stdio::null() }
        };
        command.stdout(output()).stderr(output());
        own_group(&mut command);
        command.spawn()
    }
}

/// Basalt answers while it is still loading, so for it only "loaded" counts.
fn says_ready(kind: Kind, body: &[u8]) -> bool {
    let body: String = String::from_utf8_lossy(body).split_whitespace().collect();
    body.contains(match kind {
        Kind::Basalt => r#""loaded":true"#,
        Kind::LlamaCpp => r#""status":"ok""#,
    })
}

/// Reads the list of models. An engine with several says of each whether it is loaded, in an
/// object (Basalt 0.8, llama.cpp) or only in a word. One that has only one model says nothing about it.
fn says_loaded(list: &[u8], offered: &[Model]) -> Vec<String> {
    let list: Value = serde_json::from_slice(list).unwrap_or_default();
    let rows = list["data"].as_array().map_or(&[][..], |rows| rows);
    let status = |row: &Value| row["status"].as_str().or(row["status"]["value"].as_str()).map(String::from);
    if let ([only], true) = (offered, rows.iter().all(|r| status(r).is_none())) {
        return vec![only.name.clone()];
    }
    let loaded = |m: &&Model| rows.iter().any(|r| r["id"] == m.name.as_str() && status(r).as_deref() == Some("loaded"));
    offered.iter().filter(loaded).map(|m| m.name.clone()).collect()
}

/// Writes the engine's output to disk only while it loads. Once it serves requests
/// nothing more is written, so no trace of them (times, token counts) is kept.
#[derive(Clone)]
struct StartupLog(Arc<Mutex<Option<std::fs::File>>>);

impl StartupLog {
    fn open(path: &Option<PathBuf>) -> Self {
        let file = path.as_ref().and_then(|p| {
            fleet_common::files::write(p, b"").ok()?;
            std::fs::OpenOptions::new().append(true).open(p).ok()
        });
        Self(Arc::new(Mutex::new(file)))
    }

    /// Reads to the end in any case: an engine whose output nobody reads gets stuck.
    fn keep(&self, output: Option<impl AsyncRead + Unpin + Send + 'static>) {
        let (log, Some(mut output)) = (self.clone(), output) else {
            return;
        };
        tokio::spawn(async move {
            let mut buf = [0; 8192];
            while let Ok(n @ 1..) = output.read(&mut buf).await {
                if let Some(f) = log.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    let _ = std::io::Write::write_all(f, &buf[..n]);
                }
            }
        });
    }

    fn stop(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

// --- ending it together with every process it started ---

#[cfg(unix)]
fn own_group(command: &mut Command) {
    command.process_group(0);
}

#[cfg(unix)]
#[allow(unsafe_code)]
async fn end(engine: &mut Child) {
    let Some(pid) = engine.id() else { return };
    // SAFETY: sends a signal; our child is not reaped yet, so the group is still its own.
    let signal = |s| unsafe { libc::kill(-(pid as i32), s) };
    signal(libc::SIGTERM);
    let _ = timeout(Duration::from_secs(20), async {
        // Watch without reaping, to keep the group's number ours until the last signal.
        while !gone(pid) {
            sleep(Duration::from_millis(200)).await;
        }
    })
    .await;
    signal(libc::SIGKILL); // whatever is left of the group
    let _ = engine.wait().await;
}

/// Whether the process has exited, without reaping it.
#[cfg(unix)]
#[allow(unsafe_code)]
fn gone(pid: u32) -> bool {
    // SAFETY: all-zero is a valid `siginfo_t`, and the pointer is to a live value.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, options) != 0 || info.si_signo != 0
    }
}

#[cfg(unix)]
async fn kill_orphan(cmd: &str) {
    system::output("pkill", &["-f", "--", cmd]).await;
}

#[cfg(windows)]
pub const NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
fn own_group(command: &mut Command) {
    const NEW_GROUP: u32 = 0x200;
    command.creation_flags(NEW_GROUP | NO_WINDOW);
}

#[cfg(windows)]
async fn end(engine: &mut Child) {
    if let Some(pid) = engine.id() {
        system::output("taskkill", &["/PID", &pid.to_string(), "/T", "/F"]).await;
    }
    let _ = engine.wait().await;
}

#[cfg(windows)]
async fn kill_orphan(cmd: &str) {
    let name = std::path::Path::new(cmd).file_name().unwrap_or_default().to_string_lossy();
    system::output("taskkill", &["/IM", &name, "/T", "/F"]).await;
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn basalt_must_have_loaded() {
        assert!(says_ready(Kind::LlamaCpp, br#"{"status": "ok"}"#));
        assert!(!says_ready(Kind::LlamaCpp, br#"{"error":{"message":"Loading model"}}"#));
        assert!(says_ready(Kind::Basalt, br#"{"status": "ok", "loaded": true}"#));
        assert!(!says_ready(Kind::Basalt, br#"{"status": "ok", "loaded": false}"#));
    }

    #[test]
    fn which_models_are_loaded() {
        let offered = ["a", "b"].map(|name| Model { name: name.into(), ..Model::default() });
        let word = br#"{"data": [{"id": "a", "status": "unloaded"}, {"id": "b", "status": "loaded"}]}"#;
        assert_eq!(says_loaded(word, &offered), ["b"]);
        let basalt = br#"{"data": [{"id": "a", "status": {"value": "unloaded"}, "asleep": false}, {"id": "b", "status": {"value": "loaded"}, "asleep": false}]}"#;
        assert_eq!(says_loaded(basalt, &offered), ["b"]);
        let llama = br#"{"data": [{"id": "a", "status": {"value": "loaded"}}, {"id": "b", "status": {"value": "loading"}}, {"id": "other", "status": {"value": "loaded"}}]}"#;
        assert_eq!(says_loaded(llama, &offered), ["a"]);
        assert_eq!(says_loaded(br#"{"data": [{"id": "C:\\a.gguf"}]}"#, &offered[..1]), ["a"], "it has only this one");
        let starting = br#"{"data": [{"id": "a", "status": "loading"}]}"#;
        assert!(says_loaded(starting, &offered[..1]).is_empty() && says_loaded(b"", &offered).is_empty());
    }

    fn engine(script: &str) -> Engine {
        Engine::new(
            Config {
                kind: Kind::LlamaCpp,
                cmd: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
                args_file: None,
                dir: "/".into(),
                url: "http://127.0.0.1:9".into(), // nothing answers there
                api_key_file: PathBuf::new(),
                log: None,
                models: vec![],
                context: 0,
                max_loaded_models: 1,
            },
            String::new(),
        )
    }

    #[tokio::test]
    async fn an_engine_that_dies_is_reported() {
        let e = engine("exit 1");
        assert_eq!(e.ready().await, Err("engine failed to start"));
        assert_eq!(e.state(), State::Failed);
    }

    #[tokio::test]
    async fn stopping_ends_the_whole_group() {
        let e = engine("sleep 61.7 & sleep 61.7; wait");
        e.start();
        sleep(Duration::from_millis(300)).await;
        assert!(system::output("pgrep", &["-f", "sleep 61.7"]).await.is_some());
        e.state.send_replace(State::Ready);
        e.stop();
        let _ = e.state.subscribe().wait_for(|s| *s == State::Stopped).await;
        assert!(system::output("pgrep", &["-fx", "sleep 61.7"]).await.is_none());
    }
}
