//! The API: joining, access tokens, the list of model PCs, waking them, reports.
//!
//! A user is known by the key of their device. Every request of theirs carries a
//! proof of that key, made for this one connection (see `Peer::binding`), so there
//! is nothing to steal or replay, and it does not matter where they connect from.
//! There are no passwords: a computer gets in with a code that works once, from the
//! owner's invite or from a computer of the user that is in already.
//!
//! Nothing a user does is written to a log, and nothing to disk except what the rules
//! above need: the computers and unused codes, and for a while when one was removed.
//! No logins, wakes, requests, addresses or token counts.

use crate::store::{Device, Node, State, Store, User};
use fleet_common::{
    api::{self, Access, Claims, Computer, ErrorReply, NewCode, Report, ReportReply, Status},
    http::{self, Peer, Response, hyper::HeaderMap},
    sha256,
    sign::{SigningKey, Use, proven_device},
    unix_now, wol,
};
use serde::de::DeserializeOwned;
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

const ACCESS_TTL: i64 = 15 * 60;
const CODE_MINUTES: i64 = 10;
const MOST_CODES: usize = 5;
const JOINS_PER_MINUTE: usize = 10;
const ONLINE_FOR: Duration = Duration::from_secs(30);
const WAKE_EVERY: Duration = Duration::from_secs(2 * 60);
const WAKE_WINDOW: Duration = Duration::from_secs(4 * 60);

pub struct Server {
    pub store: Store,
    pub token_key: SigningKey,
    /// The Tailscale account behind an address, for users who are tied to one.
    pub tailscale_login: fn(IpAddr) -> Option<String>,
    live: Mutex<Live>,
}

/// What is known only while the server runs.
#[derive(Default)]
struct Live {
    reports: HashMap<String, (Instant, Status)>,
    /// By machine.
    woken: HashMap<String, Instant>,
    joins: HashMap<IpAddr, Vec<Instant>>,
}

/// A refusal, sent to the client as an error.
#[derive(Debug)]
pub struct Refusal(u16, String);

type Answer<T> = Result<T, Refusal>;

fn refuse<T>(status: u16, error: impl Into<String>) -> Answer<T> {
    Err(Refusal(status, error.into()))
}

/// The same words for everyone who has shown nothing, so they learn nothing.
fn stranger<T>() -> Answer<T> {
    refuse(401, "not accepted")
}

/// Trouble on our side, always with the state file. The details could name a user,
/// so only the kind is logged.
impl From<anyhow::Error> for Refusal {
    fn from(e: anyhow::Error) -> Self {
        let kind = e.downcast_ref::<std::io::Error>().map_or("not valid".into(), |e| e.kind().to_string());
        eprintln!("state file: {kind}");
        Refusal(500, "internal error".into())
    }
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Answer<T> {
    serde_json::from_slice(body).or_else(|_| refuse(400, "bad request"))
}

/// A request, read completely.
pub struct Call<'a> {
    pub headers: &'a HeaderMap,
    pub body: &'a [u8],
    pub from: Peer,
}

impl Call<'_> {
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("")
    }

    fn device(&self) -> Answer<String> {
        proven_device(self.header(api::PROOF), &self.from.binding).map_or_else(stranger, Ok)
    }
}

/// Who a request comes from.
struct Caller {
    name: String,
    device: String,
    state: State,
}

impl Caller {
    fn user(&self) -> &User {
        &self.state.users[&self.name]
    }

    /// The PCs they may use that exist.
    fn nodes(&self) -> impl Iterator<Item = (&String, &Node)> {
        let allowed = self.user().nodes.as_ref();
        self.state.nodes.iter().filter(move |(name, _)| allowed.is_none_or(|a| a.contains(name)))
    }
}

impl Server {
    pub fn new(store: Store, token_key: SigningKey, tailscale_login: fn(IpAddr) -> Option<String>) -> Self {
        Self { store, token_key, tailscale_login, live: Mutex::default() }
    }

    fn live(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn answer(&self, method: &str, path: &str, call: Call) -> Response {
        fn ok(r: Answer<impl serde::Serialize>) -> Answer<Response> {
            r.map(|v| http::json(200, &v))
        }
        match (method, path) {
            ("POST", "/v1/join") => ok(self.join(&call)),
            ("POST", "/v1/token") => ok(self.token(&call)),
            ("POST", "/v1/code") => ok(self.code(&call)),
            ("GET", "/v1/computers") => ok(self.computers(&call)),
            ("POST", "/v1/remove") => ok(self.remove(&call)),
            ("GET", "/v1/nodes") => ok(self.nodes(&call)),
            ("POST", "/v1/wake") => ok(self.wake(&call)),
            ("POST", "/v1/report") => ok(self.report(&call)),
            _ => stranger(),
        }
        .unwrap_or_else(|Refusal(status, error)| http::json(status, &ErrorReply { error }))
    }

    /// Slows down those who try codes. It counts per address, so nobody else is affected.
    fn limit_joins(&self, from: IpAddr) -> Answer<()> {
        let mut live = self.live();
        live.joins.retain(|_, times| {
            times.retain(|t| t.elapsed() < Duration::from_secs(60));
            !times.is_empty()
        });
        let times = live.joins.entry(from).or_default();
        if times.len() >= JOINS_PER_MINUTE {
            return refuse(429, "too many attempts, wait a minute");
        }
        times.push(Instant::now());
        Ok(())
    }

    fn check_tailscale(&self, user: &User, from: IpAddr) -> Answer<()> {
        if user.ts_logins.is_empty() || (self.tailscale_login)(from).is_some_and(|l| user.ts_logins.contains(&l)) {
            return Ok(());
        }
        refuse(403, "this account is tied to a Tailscale account, and you are not connected with that one")
    }

    /// Adds the computer making the request to the account its code belongs to, and uses
    /// up the code.
    fn join(&self, call: &Call) -> Answer<()> {
        self.limit_joins(call.from.ip)?;
        let device = call.device()?;
        let req: api::Join = parse(call.body)?;
        let hash = sha256(req.code.as_bytes());
        let state = self.store.view()?;
        if state.users.values().any(|u| u.devices.iter().any(|d| d.id == device)) {
            return Ok(()); // it is in already, and only our answer got lost
        }
        let has_code = |u: &User| !u.disabled && u.codes.iter().any(|c| c.hash == hash);
        let Some((name, user)) = state.users.iter().find(|(_, u)| has_code(u)) else { return stranger() };
        self.check_tailscale(user, call.from.ip)?;
        let device_name = req.device_name.chars().filter(|c| !c.is_control()).take(60).collect();
        self.change_user(name, |user| {
            // Looked up again: someone else may have used it meanwhile.
            let Some(at) = user.codes.iter().position(|c| c.hash == hash) else { return stranger() };
            if user.codes[at].expires < unix_now() {
                return refuse(403, "it has expired; ask for a new one");
            }
            has_room(user)?;
            user.codes.remove(at);
            user.devices.push(Device { id: device, name: device_name });
            Ok(())
        })
    }

    /// A code for one more computer, given to one that is in already.
    fn code(&self, call: &Call) -> Answer<NewCode> {
        let caller = self.caller(call)?;
        self.change_user(&caller.name, |user| {
            has_room(user)?;
            let code = user.new_code(CODE_MINUTES * 60);
            if user.codes.len() > MOST_CODES {
                user.codes.pop();
                return refuse(429, "you have several unused codes; wait ten minutes");
            }
            Ok(NewCode { code, minutes: CODE_MINUTES })
        })
    }

    fn computers(&self, call: &Call) -> Answer<Vec<Computer>> {
        let caller = self.caller(call)?;
        let describe = |d: &Device| Computer { id: d.id.clone(), name: d.name.clone(), this: d.id == caller.device };
        Ok(caller.user().devices.iter().map(describe).collect())
    }

    /// Removes one of the user's own computers, such as a lost one, and their unused codes:
    /// whoever has it may have made one.
    fn remove(&self, call: &Call) -> Answer<()> {
        let caller = self.caller(call)?;
        let id = parse::<api::Remove>(call.body)?.id;
        self.change_user(&caller.name, |user| {
            user.devices.retain(|d| d.id != id);
            user.codes.clear();
            Ok(())
        })?;
        Ok(self.store.update(|state| {
            state.revoke(&caller.name);
            Ok(())
        })?)
    }

    /// Changes an account. Refusals from `change` are answers too: what it did before
    /// them is saved.
    fn change_user<T>(&self, name: &str, change: impl FnOnce(&mut User) -> Answer<T>) -> Answer<T> {
        self.store.update(|state| Ok(state.users.get_mut(name).map_or_else(stranger, change)))?
    }

    /// Who is calling, if it is a registered device.
    fn caller(&self, call: &Call) -> Answer<Caller> {
        let device = call.device()?;
        let state = self.store.view()?;
        let registered = |u: &User| !u.disabled && u.devices.iter().any(|d| d.id == device);
        let Some(name) = state.users.iter().find(|(_, u)| registered(u)).map(|(name, _)| name.clone()) else {
            return stranger();
        };
        let caller = Caller { name, device, state };
        self.check_tailscale(caller.user(), call.from.ip)?;
        Ok(caller)
    }

    fn token(&self, call: &Call) -> Answer<Access> {
        let caller = self.caller(call)?;
        let now = unix_now();
        let claims = Claims {
            nodes: caller.nodes().map(|(name, _)| name.clone()).collect(),
            user: caller.name,
            device: caller.device,
            issued: now,
            expires: now + ACCESS_TTL,
        };
        Ok(Access { token: self.token_key.token(&claims), expires: claims.expires })
    }

    /// The last report, if it is recent.
    fn status(&self, name: &str) -> Option<Status> {
        self.live().reports.get(name).filter(|(at, _)| at.elapsed() < ONLINE_FOR).map(|(_, s)| s.clone())
    }

    fn nodes(&self, call: &Call) -> Answer<Vec<api::Node>> {
        let caller = self.caller(call)?;
        let describe = |(name, node): (&String, &Node)| {
            let status = self.status(name);
            let woken = self.live().woken.get(&node.machine).is_some_and(|t| t.elapsed() < WAKE_WINDOW);
            api::Node {
                name: name.clone(),
                url: format!("https://{}", node.address),
                waking: woken && status.is_none(),
                wakeable: caller.user().can_wake && node.mac.is_some() && node.broadcast.is_some() && !quiet_now(node),
                status,
            }
        };
        Ok(caller.nodes().map(describe).collect())
    }

    fn wake(&self, call: &Call) -> Answer<()> {
        let caller = self.caller(call)?;
        let name = parse::<api::Wake>(call.body)?.node;
        let Some((_, node)) = caller.nodes().find(|(n, _)| **n == name) else { return refuse(404, "unknown PC") };
        if !caller.user().can_wake {
            return refuse(403, "you are not allowed to wake PCs");
        }
        if self.status(&name).is_some() {
            return Ok(());
        }
        let (Some(mac), Some(broadcast)) = (&node.mac, &node.broadcast) else {
            return refuse(409, "this PC cannot be woken from here");
        };
        if quiet_now(node) {
            return refuse(409, format!("it is quiet time for this PC ({})", node.quiet.as_deref().unwrap_or("")));
        }
        let mut live = self.live();
        if live.woken.get(&node.machine).is_some_and(|t| t.elapsed() < WAKE_EVERY) {
            return Ok(()); // it is waking up already
        }
        if wol::send(mac, broadcast).is_err() {
            return refuse(500, "could not send the wake-up packet");
        }
        live.woken.insert(node.machine.clone(), Instant::now());
        Ok(())
    }

    /// A model PC's report. Its signature covers this connection's own value too, so
    /// a report cannot be replayed.
    fn report(&self, call: &Call) -> Answer<ReportReply> {
        let report: Report = parse(call.body)?;
        let state = self.store.view()?;
        let signed = [&call.from.binding[..], call.body].concat();
        let good = |n: &&Node| n.report_key.verify(Use::Report, &signed, call.header(api::REPORT_SIGNATURE));
        let Some(node) = state.nodes.get(&report.node).filter(good) else { return stranger() };
        let mut live = self.live();
        live.woken.remove(&node.machine);
        live.reports.insert(report.node, (Instant::now(), report.status));
        let mut revoked = state.revoked;
        revoked.extend(state.users.into_iter().filter(|(_, u)| u.disabled).map(|(name, _)| (name, i64::MAX)));
        Ok(ReportReply { now: unix_now(), revoked })
    }
}

fn has_room(user: &User) -> Answer<()> {
    if user.devices.len() < user.max_devices {
        return Ok(());
    }
    refuse(403, "you have reached your number of computers; remove one, or ask the owner to allow more")
}

fn quiet_now(node: &Node) -> bool {
    node.quiet.as_deref().and_then(parse_quiet).is_some_and(|(start, end)| is_between(start, end, local_minute()))
}

/// "23:00-07:00" as minutes since midnight.
pub fn parse_quiet(spec: &str) -> Option<(u32, u32)> {
    let minute = |s: &str| {
        let (h, m) = s.trim().split_once(':')?;
        let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    };
    let (a, b) = spec.split_once('-')?;
    Some((minute(a)?, minute(b)?))
}

fn is_between(start: u32, end: u32, now: u32) -> bool {
    if start <= end { (start..end).contains(&now) } else { now >= start || now < end }
}

/// Minutes since midnight on this computer's clock.
#[allow(unsafe_code)] // the standard library has no local time
fn local_minute() -> u32 {
    let now = unix_now();
    // SAFETY: both pointers are to live values, and all-zero is a valid `tm`.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    };
    (tm.tm_hour * 60 + tm.tm_min) as u32
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod tests;
