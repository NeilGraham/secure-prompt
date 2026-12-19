//! Where spr keeps its files, and the settings in them.

use crate::editable::Selection;
use anyhow::{Context, Result};
use fleet_common::{
    api::{Invite, Speed},
    files,
    room::Limits,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// A control server this computer has joined. Its key for that server is in the vault.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Login {
    /// What its owner calls it, such as "home".
    pub name: String,
    pub url: String,
    /// The fingerprint of the CA, the only one trusted. It also tells servers apart.
    pub ca: String,
    pub user: String,
}

impl Login {
    /// The vault's item with this computer's key for it.
    pub fn key_item(&self) -> String {
        format!("device-{}", self.ca.trim_start_matches("sha256:").chars().take(16).collect::<String>())
    }
}

impl From<Invite> for Login {
    fn from(i: Invite) -> Self {
        Self { name: i.name, url: i.server, ca: i.ca, user: i.user }
    }
}

/// direct.json, written by hand: PCs reached over SSH, without a control server.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Direct {
    pub pcs: Vec<SshPc>,
    /// The address of a SearXNG service, for web search without the sandbox.
    pub search: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SshPc {
    /// As ssh knows it: an alias, or user@address.
    pub host: String,
    /// To wake it, if it can be.
    #[serde(default)]
    pub mac: Option<String>,
}

/// What the menu proposes next time. That there is no sandbox is never kept.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Last {
    pub pc: String,
    pub model: String,
    /// Of that model; nothing for what is recommended.
    pub quant: String,
    pub context: Option<u64>,
    pub tool: String,
    /// Of the sandbox only.
    pub approval: String,
    /// How long the model stays loaded after a session, for the next one.
    pub keep_minutes: Option<u32>,
    /// Whether to ask that after each session; none: yes.
    pub ask_after: Option<bool>,
    /// How each tool is started, by its name, where that is not the standard way.
    pub setups: BTreeMap<String, String>,
    /// How much of a PC's memory the user wants in use at most. Its owner can have a limit, too.
    pub limits: Limits,
}

/// A new session within this time starts at once.
pub const KEEP_MINUTES: u32 = 5;
pub const MOST_KEEP_MINUTES: u32 = 720;

pub fn keep_minutes() -> u32 {
    last().keep_minutes.unwrap_or(KEEP_MINUTES).min(MOST_KEEP_MINUTES)
}

/// What is proposed after a session, and holds until that is answered.
pub fn keep_at_least(minutes: u32) -> u32 {
    if minutes > 0 { minutes } else { KEEP_MINUTES }
}

pub fn ask_after() -> bool {
    last().ask_after.unwrap_or(true)
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute())
}

pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_default()
}

/// Settings and the encrypted history.
pub fn dir() -> PathBuf {
    if let Some(dir) = env_dir("SPR_HOME") {
        return dir;
    }
    let parent = if cfg!(windows) {
        env_dir("APPDATA")
    } else if cfg!(target_os = "macos") {
        Some(home().join("Library/Application Support"))
    } else {
        env_dir("XDG_CONFIG_HOME")
    };
    parent.unwrap_or_else(|| home().join(".config")).join("secure-prompt")
}

/// The tools and what they keep without the sandbox. Under WSL the settings folder is
/// shared with Windows, but this must be on the Linux side.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = env_dir("SPR_HOME").filter(|d| !d.starts_with("/mnt")) {
        return dir;
    }
    let parent = if cfg!(windows) {
        env_dir("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        Some(home().join("Library/Application Support"))
    } else {
        env_dir("XDG_DATA_HOME")
    };
    parent.unwrap_or_else(|| home().join(".local/share")).join("secure-prompt")
}

pub fn vault_dir() -> PathBuf {
    dir().join("vault")
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    serde_json::from_slice(&std::fs::read(path)?).with_context(|| path.display().to_string())
}

/// The servers this computer has joined.
pub fn logins() -> Result<Vec<Login>> {
    let path = dir().join("servers.json");
    if path.exists() { read(&path) } else { Ok(vec![]) }
}

fn save(logins: &[Login]) -> Result<()> {
    files::create_dir(&dir())?;
    Ok(files::replace(&dir().join("servers.json"), &serde_json::to_vec_pretty(logins)?)?)
}

pub fn add_login(mut login: Login) -> Result<()> {
    let mut all = logins()?;
    all.retain(|l| l.ca != login.ca);
    // Two owners can both call theirs "home".
    let name = login.name.clone();
    for n in 2.. {
        if !all.iter().any(|l| l.name == login.name) {
            break;
        }
        login.name = format!("{name}-{n}");
    }
    all.push(login);
    save(&all)
}

pub fn remove_login(login: &Login) -> Result<()> {
    let mut all = logins()?;
    all.retain(|l| l.ca != login.ca);
    save(&all)
}

pub fn direct() -> Result<Direct> {
    let path = dir().join("direct.json");
    if path.exists() { read(&path) } else { Ok(Direct::default()) }
}

pub fn last() -> Last {
    read(&dir().join("last.json")).unwrap_or_default()
}

pub fn speed_name(pc: &str, model: &str) -> String {
    format!("{pc}/{model}")
}

/// The speeds measured with `spr bench`, by PC and model.
pub fn speeds() -> BTreeMap<String, Vec<Speed>> {
    read(&dir().join("speeds.json")).unwrap_or_default()
}

pub fn remember_speeds(pc: &str, model: &str, speeds_there: Vec<Speed>) -> Result<()> {
    let mut all = speeds();
    all.insert(speed_name(pc, model), speeds_there);
    Ok(files::replace(&dir().join("speeds.json"), &serde_json::to_vec_pretty(&all)?)?)
}

/// Which parts of each folder the agent may change, where the user chose that.
pub fn selections() -> BTreeMap<PathBuf, Selection> {
    read(&dir().join("editable.json")).unwrap_or_default()
}

pub fn remember_selections(all: &BTreeMap<PathBuf, Selection>) -> Result<()> {
    Ok(files::replace(&dir().join("editable.json"), &serde_json::to_vec_pretty(all)?)?)
}

pub fn remember(last: &Last) {
    // Only a convenience, so a failure does not matter.
    let _ = files::replace(&dir().join("last.json"), &serde_json::to_vec(last).unwrap_or_default());
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_example_loads() {
        let d: super::Direct = serde_json::from_str(include_str!("../../../examples/direct.json")).unwrap();
        assert!(d.pcs[0].mac.is_some() && d.search.is_some());
    }
}
