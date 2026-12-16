//! A secure session's files: in memory while the agent runs, sealed in the vault
//! afterwards.
//!
//! Each session has a folder with what belongs to spr, and in it `data`, the only
//! part the agent can see and write.

use crate::{
    agent::NOT_KEPT,
    archive::Tree,
    sandbox,
    tools::{self, Tool},
    vault::Vault,
};
use anyhow::{Context, Result};
use fleet_common::files;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub struct Session {
    pub root: PathBuf,
    note: Note,
    /// Locked as long as the session runs, so others can tell it from a leftover.
    _lock: fs::File,
}

/// Whose files these are, for whoever finds them after a crash.
#[derive(Serialize, Deserialize)]
struct Note {
    tool: String,
    /// The vault they belong to.
    vault: PathBuf,
    /// The vault's version these files started from.
    from: Option<String>,
}

const NOTE: &str = "session.json";

impl Session {
    /// Makes a session with the history from the vault.
    pub fn start(vault: &Vault, tool: Tool) -> Result<Self> {
        let root = sandbox::new_session_dir(&base()?)?;
        let note = Note { tool: tool.name().into(), vault: vault.dir.clone(), from: vault.version(tool.name()) };
        let lock = files::lock(&root.join(NOTE))?;
        files::write(&root.join(NOTE), &serde_json::to_vec(&note)?)?;
        let session = Self { root, note, _lock: lock };
        let filled = files::create_dir(&session.data()).map_err(Into::into).and_then(|()| {
            vault.get(tool.name())?.map_or(Ok(()), |sealed| Tree::unpack(&sealed)?.write(&session.data()))
        });
        if let Err(e) = filled {
            sandbox::end_session_dir(&session.root);
            return Err(e.context("restoring your chat history"));
        }
        Ok(session)
    }

    pub fn data(&self) -> PathBuf {
        self.root.join("data")
    }

    /// Puts the files into the vault and removes them here.
    pub fn seal(self, vault: &Vault) -> Result<()> {
        self.save(vault).with_context(|| {
            format!("your chat history could not be stored; it is still in {}, in memory only", self.root.display())
        })?;
        let root = self.root.clone();
        drop(self); // the lock is in there
        sandbox::end_session_dir(&root);
        Ok(())
    }

    fn save(&self, vault: &Vault) -> Result<()> {
        let mut tree = Tree::read(&self.data())?;
        NOT_KEPT.iter().for_each(|dir| tree.remove(dir));
        let _lock = vault.lock()?;
        // Another session of the same tool ended meanwhile: keep what it added.
        if vault.version(&self.note.tool) != self.note.from
            && let Some(sealed) = vault.get(&self.note.tool)?
        {
            tree.merge(Tree::unpack(&sealed)?);
        }
        vault.put(&self.note.tool, &tree.pack()?)
    }
}

/// The folder for all sessions. It must be ours alone: its name is easy to guess, so
/// on a shared computer someone else could have made it first.
fn base() -> Result<PathBuf> {
    let dir = sandbox::sessions_dir();
    files::create_dir(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(&dir)?;
        let ours = meta.is_dir() && meta.uid() == sandbox::uid() && meta.mode() & 0o077 == 0;
        anyhow::ensure!(ours, "{} belongs to someone else", dir.display());
    }
    Ok(dir)
}

/// Stores sessions that a crash or a closed terminal left behind. Returns how many.
pub fn seal_leftovers(vault: &Vault) -> usize {
    let Ok(dir) = base() else { return 0 };
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries.filter(|e| leftover(&e.path(), vault).is_some_and(|s| s.seal(vault).is_ok())).count()
}

fn leftover(root: &Path, vault: &Vault) -> Option<Session> {
    let lock = fs::File::options().write(true).open(root.join(NOTE)).ok()?;
    lock.try_lock().ok()?; // else it is running
    let note: Note = serde_json::from_slice(&fs::read(root.join(NOTE)).ok()?).ok()?;
    let ours = note.vault == vault.dir && tools::ALL.iter().any(|t| t.name() == note.tool);
    ours.then(|| Session { root: root.into(), note, _lock: lock })
}
