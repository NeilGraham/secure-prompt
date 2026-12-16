//! Talking to a control server.

use crate::{
    config::{self, Login},
    vault::Vault,
};
use anyhow::{Context, Result, anyhow, bail};
use fleet_common::{
    api::{self, Access, Computer, ErrorReply, Invite, Join, NewCode, Remove, Wake},
    http::{self, Client, Method, hyper},
    printable,
    sign::SigningKey,
    unix_now,
};
use serde::{Serialize, de::DeserializeOwned};
use tokio::sync::Mutex;

pub struct Server {
    pub login: Login,
    client: Client,
    device: SigningKey,
    access: Mutex<Option<Access>>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.login.name) // never the key
    }
}

/// The server's own "no", as opposed to trouble reaching it.
#[derive(Debug)]
pub struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Refused {}

impl Server {
    pub fn new(login: Login, device: SigningKey) -> Result<Self> {
        Ok(Self { client: Client::pinned(&login.ca)?, login, device, access: Mutex::new(None) })
    }

    async fn call<T: DeserializeOwned>(&self, method: Method, path: &str, body: &impl Serialize) -> Result<T> {
        let url: hyper::Uri = format!("{}{path}", self.login.url).parse()?;
        let exchange = async {
            let connection = self.client.connect(&url).await?;
            let req = hyper::Request::builder()
                .method(method)
                .uri(&url)
                .header(api::PROOF, self.device.prove(&connection.binding))
                .body(http::full(serde_json::to_vec(body)?))?;
            let reply = connection.send(req).await?;
            Ok::<_, anyhow::Error>((reply.status().as_u16(), http::read(reply.into_body(), 4 << 20).await?))
        };
        let (status, body) = tokio::time::timeout(std::time::Duration::from_secs(30), exchange)
            .await
            .unwrap_or_else(|_| Err(anyhow!("no answer")))
            .context("cannot reach the server (is the network it is on connected, for example Tailscale?)")?;
        if status != 200 {
            let message =
                serde_json::from_slice::<ErrorReply>(&body).map_or(format!("error {status}"), |e| printable(&e.error));
            bail!(Refused(message));
        }
        serde_json::from_slice(&body).context("the server's answer makes no sense")
    }

    pub async fn nodes(&self) -> Result<Vec<api::Node>> {
        self.call(Method::GET, "/v1/nodes", &()).await
    }

    pub async fn wake(&self, node: &str) -> Result<()> {
        self.call(Method::POST, "/v1/wake", &Wake { node: node.into() }).await
    }

    /// An invite for one more computer of the same user, and for how many minutes.
    pub async fn new_invite(&self) -> Result<(Invite, i64)> {
        let NewCode { code, minutes } = self.call(Method::POST, "/v1/code", &()).await?;
        let Login { name, url, ca, user } = self.login.clone();
        Ok((Invite { server: url, name, user, ca, code }, minutes))
    }

    pub async fn computers(&self) -> Result<Vec<Computer>> {
        self.call(Method::GET, "/v1/computers", &()).await
    }

    pub async fn remove_computer(&self, id: &str) -> Result<()> {
        self.call(Method::POST, "/v1/remove", &Remove { id: id.into() }).await
    }

    /// Removes this computer there, if the server can be reached, and forgets the server.
    pub async fn leave(&self) -> Result<()> {
        let _ = self.remove_computer(&self.device.public().id()).await;
        config::remove_login(&self.login)
    }

    /// A connection to a model PC, with the headers that show who we are. Tokens are
    /// renewed a few minutes before they end, also after the computer was asleep.
    pub async fn connect(&self, url: &hyper::Uri) -> Result<(http::Connection, [(&'static str, String); 2])> {
        let mut access = self.access.lock().await;
        if access.as_ref().is_none_or(|a| a.expires < unix_now() + 5 * 60) {
            *access = Some(self.call(Method::POST, "/v1/token", &()).await?);
        }
        let token = access.as_ref().map(|a| a.token.clone()).unwrap_or_default();
        drop(access);
        let connection = self.client.connect(url).await?;
        let proof = self.device.prove(&connection.binding);
        Ok((connection, [("authorization", format!("Bearer {token}")), (api::PROOF, proof)]))
    }

    /// Gets a new token next time, because a model PC did not accept this one.
    pub async fn renew(&self) {
        *self.access.lock().await = None;
    }
}

/// Uses an invite. The key made here is this computer's identity on that server; it stays
/// in the encrypted vault. It is stored first, so if only the answer gets lost, trying
/// again with the same invite works.
pub async fn join(vault: &Vault, invite: Invite) -> Result<()> {
    let code = invite.code.clone();
    let login = Login::from(invite);
    let item = login.key_item();
    let key = match vault.get(&item)? {
        Some(key) => String::from_utf8(key)?.try_into()?,
        None => {
            let key = SigningKey::generate();
            vault.put(&item, String::from(key.clone()).as_bytes())?;
            key
        }
    };
    let server = Server::new(login.clone(), key)?;
    let joined: Result<()> = server.call(Method::POST, "/v1/join", &Join { code, device_name: device_name() }).await;
    joined.map_err(|e| match e.to_string().as_str() {
        "not accepted" => anyhow!("not accepted: this invite was used already, or replaced by a newer one"),
        _ => e,
    })?;
    config::add_login(login)
}

/// What the user and the owner see in the list of computers.
fn device_name() -> String {
    let (program, args) = if cfg!(windows) { ("hostname", vec![]) } else { ("uname", vec!["-n"]) };
    let host = std::process::Command::new(program).args(args).output().ok();
    let host = host.and_then(|o| String::from_utf8(o.stdout).ok()).unwrap_or_default();
    format!("{} ({})", host.trim(), std::env::consts::OS)
}
