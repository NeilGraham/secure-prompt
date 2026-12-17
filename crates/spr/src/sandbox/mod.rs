//! Running an agent so that it can reach nothing but the model, and
//! change nothing but the project. Each system has its own way to do that; none has
//! a weaker fallback.
//!
//! Every system's module provides:
//! - `problem`: what is missing here for the sandbox to work, and how to fix it;
//! - `listen`: where the proxy listens, so that only the sandbox reaches it;
//! - `command`: the command that runs a program in the sandbox;
//! - `internal`: what spr itself does inside the sandbox;
//! - `try_escapes`: ways out that must fail;
//! - `sessions_dir`, `new_session_dir`, `end_session_dir`: files kept in memory.

use crate::{
    config,
    editable::{Editable, Part},
};
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
pub mod system;

pub use system::{command, end_session_dir, internal, listen, new_session_dir, problem, sessions_dir, try_escapes};

/// A program to run in the sandbox.
#[cfg_attr(windows, allow(dead_code))]
pub struct Job<'a> {
    pub program: &'a Path,
    /// The folder the program belongs to, which it may read.
    pub program_dir: &'a Path,
    pub args: Vec<String>,
    pub project: &'a Path,
    /// Whether the project must stay as it is.
    pub read_only: bool,
    /// Or which parts of it can be changed.
    pub editable: Option<&'a Editable>,
    /// Whether the proxy lets it out. Then it sees no files of the user but the project.
    pub internet: bool,
    /// The session's folder; only `data` in it is for the program.
    pub session: &'a Path,
    pub port: u16,
}

/// Something that keeps the sandbox from working.
pub struct Problem {
    pub what: String,
    pub fix: Option<Fix>,
}

pub struct Fix {
    /// What it changes, and why it needs the administrator's password if it does.
    pub why: String,
    pub command: String,
}

/// Folders with keys, which no agent needs to see.
#[cfg_attr(windows, allow(dead_code))]
fn hidden_dirs() -> Vec<PathBuf> {
    let home = config::home();
    vec![config::dir(), config::data_dir(), home.join(".ssh"), home.join(".gnupg"), home.join("Library/Keychains")]
}

/// Programs people install in their home folder, which are needed for work, and where no
/// secrets are.
#[cfg_attr(windows, allow(dead_code))]
fn toolchains() -> Vec<PathBuf> {
    let home = config::home();
    let inside = [
        ".local/bin",
        ".local/lib",
        ".local/share/uv",
        ".local/share/mise/installs",
        ".cargo/bin",
        ".rustup/toolchains",
        ".rustup/settings.toml",
        ".nvm/versions",
        ".volta/bin",
        ".volta/tools",
        ".bun/bin",
        ".deno/bin",
        ".pyenv/versions",
        ".pyenv/shims",
        "go/bin",
        ".sdkman/candidates",
    ];
    inside.iter().map(|p| home.join(p)).filter(|p| p.exists()).collect()
}

impl Job<'_> {
    /// Whether the project itself can be changed, and which parts of it are different.
    #[cfg_attr(windows, allow(dead_code))]
    fn parts(&self, project: &Path) -> anyhow::Result<(bool, Vec<Part>)> {
        match self.editable {
            Some(e) if !self.read_only => Ok((e.whole(), e.parts(project)?.0)),
            _ => Ok((!self.read_only, vec![])),
        }
    }
}

/// A path without links, so a rule for it cannot be walked around.
#[cfg(unix)]
pub fn real(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.into())
}

/// Windows' own form of such paths is not understood by every program.
#[cfg(windows)]
pub fn real(p: &Path) -> PathBuf {
    p.into()
}

#[cfg(unix)]
#[allow(unsafe_code)]
pub fn uid() -> u32 {
    // SAFETY: has no arguments and cannot fail.
    unsafe { libc::getuid() }
}
