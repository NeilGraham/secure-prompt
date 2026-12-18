//! The JSON types of the control server's API, and the calls a model PC accepts.

use crate::{
    room::Limits,
    sign::{SigningKey, VerifyingKey},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The calls allowed through the client's proxy and the gateway.
pub fn allowed(method: &str, path: &str) -> bool {
    matches!(
        (method, path),
        ("GET", "/v1/models")
            | (
                "POST",
                "/v1/chat/completions"
                    | "/v1/completions"
                    | "/v1/messages"
                    | "/v1/messages/count_tokens"
                    | "/v1/responses"
            )
    )
}

/// The calls to a model PC itself, from spr, never from an agent.
pub fn control(method: &str, path: &str) -> bool {
    matches!((method, path), ("POST", KEEP))
}

/// How long the model stays loaded for the one who asks; 0 unloads it if nobody needs it.
pub const KEEP: &str = "/fleet/keep";

#[derive(Debug, Serialize, Deserialize)]
pub struct Keep {
    pub minutes: u32,
}

/// What a model PC answers to `Keep`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Kept {
    /// How long it stays loaded now, at most, if nobody uses it; 0: it was unloaded, or was not loaded.
    pub seconds: u64,
    /// Requests are running, or someone else asked to keep it.
    pub others: bool,
    /// The most its owner allows.
    pub most_minutes: u32,
}

/// The headers an agent's request keeps on its way to the engine.
pub const PASSED_ON: [&str; 4] = ["content-type", "accept", "anthropic-version", "anthropic-beta"];

/// The headers in which Claude Code, opencode, Codex and pi name the conversation.
pub const SESSION: [&str; 3] = ["x-claude-code-session-id", "x-session-affinity", "session-id"];

/// The header with a device's proof of who it is (see `SigningKey::prove`).
pub const PROOF: &str = "fleet-proof";

/// The header with a model PC's signature of the connection's value and the body.
pub const REPORT_SIGNATURE: &str = "fleet-signature";

/// An access token's contents. Without the device's key it is worth nothing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Claims {
    pub user: String,
    /// The PCs this token may use.
    pub nodes: Vec<String>,
    /// The ID of the device key it belongs to.
    pub device: String,
    pub issued: i64,
    pub expires: i64,
}

/// Adds a computer to an account, for someone who has a code that was not used yet.
#[derive(Serialize, Deserialize)]
pub struct Join {
    /// From the invite, or from another computer of the account.
    pub code: String,
    /// What the user and the owner see in the list of computers.
    pub device_name: String,
}

/// A code for one more computer of the user's own.
#[derive(Serialize, Deserialize)]
pub struct NewCode {
    pub code: String,
    /// How many minutes it can be used.
    pub minutes: i64,
}

#[derive(Serialize, Deserialize)]
pub struct Computer {
    pub id: String,
    pub name: String,
    /// The one that asks.
    pub this: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Remove {
    pub id: String,
}

/// Access to the model PCs for the next minutes.
#[derive(Clone, Serialize, Deserialize)]
pub struct Access {
    pub token: String,
    pub expires: i64,
}

#[derive(Serialize, Deserialize)]
pub struct Wake {
    pub node: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ErrorReply {
    pub error: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Gpu {
    pub name: String,
    pub total_mib: i64,
    pub used_mib: i64,
    /// Only for the PC itself; not sent.
    #[serde(skip)]
    pub busy_pct: i64,
}

/// What else the PC is made of.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub system: String,
    pub cpu: String,
    pub threads: u32,
    pub ram_mib: i64,
    pub ram_used_mib: i64,
}

impl Machine {
    /// Reads "machine: SYSTEM | CPU | THREADS | RAM IN KB | FREE RAM IN KB", as the scripts
    /// for PCs that are reached over SSH print it.
    pub fn read(line: &str) -> Option<Self> {
        let f: Vec<&str> = line.trim().strip_prefix("machine: ")?.split('|').map(str::trim).collect();
        let [system, cpu, threads, ram, free] = f[..] else { return None };
        let (ram, free): (i64, i64) = (ram.parse().ok()?, free.parse().ok()?);
        Some(Self {
            system: system.into(),
            cpu: cpu.into(),
            threads: threads.parse().ok()?,
            ram_mib: ram / 1024,
            ram_used_mib: (ram - free) / 1024,
        })
    }
}

/// A model a PC offers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Model {
    pub name: String,
    /// Its size on that PC, and how fast it writes there; 0 if not known.
    #[serde(default)]
    pub size_gb: u32,
    #[serde(default)]
    pub tok_s: u32,
    /// Entries with the same family are one model in several forms: other quantizations, or
    /// loaded for other lengths of context. Without one, it is a family of its own.
    #[serde(default)]
    pub family: String,
    /// Such as "Q4_K_M".
    #[serde(default)]
    pub quant: String,
    /// The longest context of this entry; 0 if it is what the PC says for all.
    #[serde(default)]
    pub context: u64,
    /// For people: the full name, who made it, how many parameters, and what it is good at.
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub maker: String,
    #[serde(default)]
    pub parameters: String,
    #[serde(default)]
    pub about: String,
    /// Measured with `spr bench --contexts`.
    #[serde(default)]
    pub speeds: Vec<Speed>,
    /// What it takes of the PC's memory once it is loaded; 0 if not known.
    #[serde(default)]
    pub vram_mib: i64,
    #[serde(default)]
    pub ram_mib: i64,
}

/// A model that is loaded on a PC now.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Loaded {
    pub name: String,
    /// What it takes; 0 if not known.
    #[serde(default)]
    pub vram_mib: i64,
    #[serde(default)]
    pub ram_mib: i64,
    /// How many requests it is answering, and not whose.
    #[serde(default)]
    pub running: u32,
}

/// How a model does with this much in its context.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Speed {
    pub context: u64,
    pub tok_s: u32,
    /// How fast it read all that, from nothing.
    pub read_tok_s: u32,
    /// Graphics memory in use; 0 if not known.
    #[serde(default)]
    pub vram_mib: i64,
}

/// What a model PC sends every few seconds. It never carries content or user names.
#[derive(Clone, Serialize, Deserialize)]
pub struct Report {
    pub node: String,
    pub status: Status,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Status {
    /// stopped, starting, ready, stopping or failed
    pub engine: String,
    pub models: Vec<Model>,
    pub context: u64,
    /// The owner needs the card now, or paused sharing.
    pub busy_owner: bool,
    /// Someone is signed in at the PC, with the screen unlocked.
    pub person: bool,
    pub gpus: Vec<Gpu>,
    /// Older gateways do not send it, nor what follows.
    #[serde(default)]
    pub machine: Option<Machine>,
    /// The one used last at the end.
    #[serde(default)]
    pub loaded: Vec<Loaded>,
    /// How many models the engine keeps loaded at the same time; 0 is the same as 1.
    #[serde(default)]
    pub together: usize,
    /// What the PC's owner allows.
    #[serde(default)]
    pub limits: Limits,
    /// How long what is loaded stays when nobody uses it, at most, in seconds.
    #[serde(default)]
    pub keep_seconds: u64,
}

/// The server's answer to a report.
#[derive(Serialize, Deserialize)]
pub struct ReportReply {
    pub now: i64,
    /// A token for a user listed here is refused if it was issued before this time.
    pub revoked: BTreeMap<String, i64>,
}

/// What users see of a model PC.
#[derive(Clone, Serialize, Deserialize)]
pub struct Node {
    pub name: String,
    pub url: String,
    /// Off, but told to wake up a moment ago.
    pub waking: bool,
    pub wakeable: bool,
    /// The last report; only while online.
    pub status: Option<Status>,
}

/// Everything a model PC needs, written by `fleet-server node add`.
/// It holds private keys: copy it to the PC once, over SSH, and delete it.
#[derive(Serialize, Deserialize)]
pub struct Bundle {
    pub node: String,
    pub listen: String,
    pub server: String,
    pub ca: String,
    pub cert_pem: String,
    pub key_pem: String,
    pub report_key: SigningKey,
    pub token_key: VerifyingKey,
}

/// Everything a computer needs to join, packed into one text to paste. It works once:
/// whoever uses it first is in, so send it over an end-to-end encrypted channel.
#[derive(Clone, Debug, PartialEq)]
pub struct Invite {
    /// https://HOST:PORT
    pub server: String,
    /// What the owner calls the server, such as "home".
    pub name: String,
    pub user: String,
    /// The CA's fingerprint, so the first connection is already checked.
    pub ca: String,
    pub code: String,
}

const INVITE: &str = "spr-";

impl std::fmt::Display for Invite {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let parts = [&self.server, &self.name, &self.user, &self.ca, &self.code].map(|s| s.as_str());
        write!(f, "{INVITE}{}", crate::sign::encode(parts.join("\n").as_bytes()))
    }
}

impl std::str::FromStr for Invite {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> anyhow::Result<Self> {
        let s: String = s.split_whitespace().collect(); // survive line wraps in messengers
        let Some(text) = s.strip_prefix(INVITE) else {
            anyhow::bail!("this is not an invite (it starts with {INVITE})")
        };
        let text = crate::sign::decode(text).and_then(|b| String::from_utf8(b).ok()).unwrap_or_default();
        let parts: Vec<&str> = text.split('\n').collect();
        let [server, name, user, ca, code] = parts[..] else {
            anyhow::bail!("it is damaged or cut off; copy it again")
        };
        // These are shown, and used in names of files.
        let plain = |s: &str| {
            !s.is_empty() && s.len() <= 40 && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        };
        let hash =
            ca.strip_prefix("sha256:").is_some_and(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()));
        let good = server.starts_with("https://") && plain(name) && plain(user) && hash && code.len() >= 8;
        anyhow::ensure!(good, "it is damaged or cut off; copy it again");
        let [server, name, user, ca, code] = [server, name, user, ca, code].map(String::from);
        Ok(Self { server, name, user, ca, code })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invites_survive_messengers_but_not_damage() {
        let invite = Invite {
            server: "https://100.64.0.10:9443".into(),
            name: "home".into(),
            user: "alice".into(),
            ca: format!("sha256:{}", crate::sha256(b"")),
            code: "code-code".into(),
        };
        let s = invite.to_string();
        assert_eq!(format!(" {}\n{} ", &s[..20], &s[20..]).parse::<Invite>().unwrap(), invite);
        assert!(s[..s.len() - 9].parse::<Invite>().is_err());
        assert!("hello".parse::<Invite>().is_err());
        let sly = Invite { name: "../x".into(), ..invite };
        assert!(sly.to_string().parse::<Invite>().is_err());
    }

    #[test]
    fn only_listed_calls_are_allowed() {
        assert!(allowed("POST", "/v1/messages") && allowed("GET", "/v1/models"));
        for (m, p) in [
            ("GET", "/v1/messages"),
            ("POST", "/slots"),
            ("GET", "/metrics"),
            ("POST", "/v1/messages/"),
            ("POST", "//v1/messages"),
        ] {
            assert!(!allowed(m, p), "{m} {p}");
        }
        assert!(control("POST", KEEP) && !allowed("POST", KEEP) && !control("GET", KEEP), "agents cannot unload");
    }
}
