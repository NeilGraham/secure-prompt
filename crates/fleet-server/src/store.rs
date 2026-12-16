//! Accounts and model PCs, in one JSON file shared by the server and the admin
//! commands. Every access reads it again under a lock, so both always agree.

use anyhow::Result;
use fleet_common::{files, sha256, sign::VerifyingKey, sign::encode, unix_now};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::PathBuf};

#[derive(Clone, Serialize, Deserialize)]
pub struct Device {
    /// The fingerprint of its key.
    pub id: String,
    pub name: String,
}

/// Lets one computer join, once.
#[derive(Clone, Serialize, Deserialize)]
pub struct Code {
    /// SHA-256 of the code, so the file alone lets nobody in.
    pub hash: String,
    pub expires: i64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct User {
    /// Codes not used yet: the owner's invite, and those the user made for more computers.
    pub codes: Vec<Code>,
    pub devices: Vec<Device>,
    pub max_devices: usize,
    /// If not empty, they must also come from one of these Tailscale accounts.
    pub ts_logins: Vec<String>,
    /// The PCs this person may use; none means all.
    pub nodes: Option<Vec<String>>,
    pub can_wake: bool,
    pub disabled: bool,
}

impl User {
    /// Makes a code that is good for so many seconds.
    pub fn new_code(&mut self, seconds: i64) -> String {
        let code = encode(&fleet_common::random::<18>());
        self.codes.retain(|c| c.expires > unix_now());
        self.codes.push(Code { hash: sha256(code.as_bytes()), expires: unix_now() + seconds });
        code
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Node {
    /// The physical PC: the two systems of a dual-boot PC are two nodes on one machine.
    pub machine: String,
    /// HOST:PORT, as clients reach it.
    pub address: String,
    pub mac: Option<String>,
    pub broadcast: Option<String>,
    /// "23:00-07:00", local time: nobody may wake it then.
    pub quiet: Option<String>,
    pub report_key: VerifyingKey,
}

#[derive(Default, Serialize, Deserialize)]
pub struct State {
    pub users: BTreeMap<String, User>,
    pub nodes: BTreeMap<String, Node>,
    /// Tokens issued to a user before this time are refused.
    pub revoked: BTreeMap<String, i64>,
}

impl State {
    /// Ends a user's access to the model PCs, as soon as those hear of it.
    pub fn revoke(&mut self, user: &str) {
        self.revoked.insert(user.into(), unix_now());
    }
}

pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn open(dir: &std::path::Path) -> Self {
        Self { path: dir.join("state.json") }
    }

    fn lock(&self) -> io::Result<std::fs::File> {
        files::lock(&self.path.with_extension("lock"))
    }

    fn load(&self) -> Result<State> {
        match std::fs::read(&self.path) {
            Ok(b) => Ok(serde_json::from_slice(&b)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn view(&self) -> Result<State> {
        let _lock = self.lock()?;
        self.load()
    }

    /// Changes the state; nothing is saved if `change` fails.
    pub fn update<T>(&self, change: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        let _lock = self.lock()?;
        let mut state = self.load()?;
        let out = change(&mut state)?;
        // Every token from before has expired by now, so these times need not be kept.
        state.revoked.retain(|_, t| *t > unix_now() - 3600);
        files::replace(&self.path, &serde_json::to_vec_pretty(&state)?)?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_is_shared_and_failed_changes_are_not_saved() {
        let dir = files::temp_dir(&std::env::temp_dir(), "fleet-test-").unwrap();
        let (a, b) = (Store::open(&dir), Store::open(&dir));
        a.update(|s| Ok(s.users.insert("alice".into(), User::default()))).unwrap();
        assert_eq!(b.view().unwrap().users.len(), 1);
        let failed: Result<()> = b.update(|s| {
            s.users.clear();
            anyhow::bail!("no")
        });
        assert!(failed.is_err() && a.view().unwrap().users.len() == 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("state.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
