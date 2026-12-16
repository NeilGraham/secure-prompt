//! The encrypted store for chat history, on the user's own computer.
//!
//! A random 256-bit key encrypts everything (XChaCha20-Poly1305). That key is
//! wrapped by one derived from the user's password with Argon2id, so changing the
//! password only wraps it again. Without the password nothing can be read; there is
//! no recovery by design. All of this is symmetric cryptography with 256-bit keys,
//! which is what keeps the vault safe from quantum computers.

use anyhow::{Context, Result, anyhow, bail, ensure};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use fleet_common::files;
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const NONCE: usize = 24;

pub struct Vault {
    pub dir: PathBuf,
    key: [u8; 32],
}

#[derive(Serialize, Deserialize)]
struct KeyFile {
    version: u8,
    salt: String,
    wrapped_key: String,
}

#[derive(Debug)]
pub struct WrongPassword;

impl std::fmt::Display for WrongPassword {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("the password does not open your encrypted history")
    }
}
impl std::error::Error for WrongPassword {}

/// Argon2id with 256 MiB of memory and 3 passes: slow on purpose, for guessers.
fn password_key(password: &str, salt: &[u8]) -> Result<[u8; 32]> {
    let params = Params::new(256 * 1024, 3, 1, Some(32)).expect("valid parameters");
    let mut key = [0; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(|e| anyhow!("{e}"))?;
    Ok(key)
}

/// Encrypts `plain`, tied to a name: it cannot be passed off as another item.
fn seal(key: &[u8; 32], name: &str, plain: &[u8]) -> Result<Vec<u8>> {
    let nonce: [u8; NONCE] = fleet_common::random();
    let sealed = XChaCha20Poly1305::new(key.into())
        .encrypt(&nonce.into(), Payload { msg: plain, aad: name.as_bytes() })
        .map_err(|_| anyhow!("encryption failed"))?;
    Ok([&nonce[..], &sealed].concat())
}

fn open(key: &[u8; 32], name: &str, sealed: &[u8]) -> Option<Vec<u8>> {
    let (nonce, sealed) = sealed.split_first_chunk::<NONCE>()?;
    XChaCha20Poly1305::new(key.into()).decrypt(nonce.into(), Payload { msg: sealed, aad: name.as_bytes() }).ok()
}

impl Vault {
    pub fn exists(dir: &Path) -> bool {
        dir.join("key.json").exists()
    }

    pub fn create(dir: &Path, password: &str) -> Result<Self> {
        ensure!(!Self::exists(dir), "there is already an encrypted history here");
        files::create_dir(dir)?;
        let vault = Self { dir: dir.into(), key: fleet_common::random() };
        vault.set_password(password)?;
        Ok(vault)
    }

    /// Opens the vault; the error is `WrongPassword` if that is the reason.
    pub fn open(dir: &Path, password: &str) -> Result<Self> {
        let file: KeyFile = serde_json::from_slice(&fs::read(dir.join("key.json"))?).context("vault key")?;
        ensure!(file.version == 1, "this history was made by another version of spr");
        let password_key = password_key(password, &BASE64.decode(file.salt)?)?;
        let key = open(&password_key, "vault key", &BASE64.decode(file.wrapped_key)?).ok_or(WrongPassword)?;
        Ok(Self { dir: dir.into(), key: key.try_into().map_err(|_| WrongPassword)? })
    }

    /// Protects the same data with a new password.
    pub fn set_password(&self, password: &str) -> Result<()> {
        let salt: [u8; 16] = fleet_common::random();
        let wrapped = seal(&password_key(password, &salt)?, "vault key", &self.key)?;
        let file = KeyFile { version: 1, salt: BASE64.encode(salt), wrapped_key: BASE64.encode(wrapped) };
        Ok(files::replace(&self.dir.join("key.json"), &serde_json::to_vec_pretty(&file)?)?)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.sealed"))
    }

    pub fn put(&self, name: &str, plain: &[u8]) -> Result<()> {
        Ok(files::replace(&self.path(name), &seal(&self.key, name, plain)?)?)
    }

    pub fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        match fs::read(self.path(name)) {
            Ok(b) => {
                open(&self.key, name, &b).map(Some).with_context(|| format!("the encrypted {name} history is damaged"))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => bail!(e),
        }
    }

    /// Differs each time the item is written; its random nonce serves for that.
    pub fn version(&self, name: &str) -> Option<String> {
        fs::read(self.path(name)).ok()?.get(..NONCE).map(fleet_common::hex)
    }

    /// Held while an item is read, merged and written.
    pub fn lock(&self) -> io::Result<fs::File> {
        files::lock(&self.dir.join("lock"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_secrets_and_notices_tampering() {
        let dir = files::temp_dir(&std::env::temp_dir(), "spr-test-").unwrap();
        let v = Vault::create(&dir, "correct horse battery").unwrap();
        assert!(Vault::create(&dir, "x").is_err());
        v.put("claude", b"secret prompt").unwrap();
        let raw = fs::read(dir.join("claude.sealed")).unwrap();
        assert!(!raw.windows(6).any(|w| w == b"secret"));

        assert!(Vault::open(&dir, "wrong password!!").err().unwrap().is::<WrongPassword>());
        v.set_password("new password 123").unwrap();
        assert!(Vault::open(&dir, "correct horse battery").is_err(), "the old password still works");
        let v = Vault::open(&dir, "new password 123").unwrap();
        assert_eq!(v.get("claude").unwrap().unwrap(), b"secret prompt");
        assert_eq!(v.get("opencode").unwrap(), None);

        let before = v.version("claude");
        v.put("claude", b"secret prompt").unwrap();
        assert_ne!(before, v.version("claude"));

        // One item cannot be swapped for another, and no byte can change.
        fs::copy(dir.join("claude.sealed"), dir.join("opencode.sealed")).unwrap();
        assert!(v.get("opencode").is_err());
        for at in [0, NONCE, raw.len() - 1] {
            let mut bad = raw.clone();
            bad[at] ^= 1;
            fs::write(dir.join("claude.sealed"), bad).unwrap();
            assert!(v.get("claude").is_err());
        }
        fs::write(dir.join("claude.sealed"), b"short").unwrap();
        assert!(v.get("claude").is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
