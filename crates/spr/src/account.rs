//! What the user's password opens: the encrypted history and this computer's keys for the
//! servers it has joined. The password never leaves the computer.

use crate::{
    config,
    server::Server,
    term,
    vault::{Vault, WrongPassword},
};
use anyhow::Result;
use std::sync::Arc;

pub struct Account {
    pub vault: Vault,
    /// For starting the Linux side on Windows.
    pub password: String,
    pub servers: Vec<Arc<Server>>,
}

impl Account {
    fn new(vault: Vault, password: &str) -> Result<Self> {
        let mut servers = vec![];
        for login in config::logins()? {
            // Without its key, after the vault was wiped, this takes a new invite.
            let Some(key) = vault.get(&login.key_item())? else { continue };
            servers.push(Arc::new(Server::new(login, String::from_utf8(key)?.try_into()?)?));
        }
        Ok(Self { vault, password: password.into(), servers })
    }
}

/// Whether a password was chosen on this computer.
pub fn exists() -> bool {
    Vault::exists(&config::vault_dir())
}

/// Opens what is there, or makes it with this password.
pub fn open(password: &str) -> Result<Account> {
    let dir = config::vault_dir();
    let vault = if exists() { Vault::open(&dir, password)? } else { Vault::create(&dir, password)? };
    Account::new(vault, password)
}

/// Asks for the password until it is right, or for a new one the first time.
pub fn ask() -> Result<Arc<Account>> {
    if !exists() {
        return open(&term::new_password()?).map(Arc::new);
    }
    if let Some(password) = term::given_password() {
        return open(&password).map(Arc::new);
    }
    for tries in 1.. {
        match open(&term::secret("Password: ")) {
            Err(e) if e.is::<WrongPassword>() && tries < 4 => eprintln!("{e}. Try again."),
            result => return result.map(Arc::new),
        }
    }
    unreachable!()
}
