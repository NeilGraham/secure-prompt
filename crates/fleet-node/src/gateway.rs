//! The HTTPS side: who may use the engine, and passing calls on to it.

use crate::{
    Config,
    engine::Engine,
    engines::{Engines, InUse},
    isolate::{isolate, scrub, session},
    loads::{Loads, Using},
    log::log,
    remote::Eyes,
};
use fleet_common::{
    api::{Bundle, Claims, KEEP, Keep, Kept, PASSED_ON, PROOF, SESSION, allowed, control},
    http::{
        self, Bytes, Client, Peer, Relay, Request, Response,
        header::{CONTENT_TYPE, HeaderValue, RETRY_AFTER},
        hyper::{self, http::request::Parts},
    },
    sign::proven_device,
    unix_now,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::timeout,
};

/// Several times the longest context as text. Parsed, a body takes many times its size.
const MAX_REQUEST: usize = 16 << 20;
const MAX_REPLY: usize = 64 << 20;

pub struct Gateway {
    pub config: Config,
    pub bundle: Bundle,
    pub engines: Engines,
    pub eyes: Eyes,
    pub loads: Arc<Loads>,
    live: Mutex<Live>,
}

/// What changes while the gateway runs. Nothing of it is stored.
pub struct Live {
    /// Tokens issued to a user before this time are refused.
    pub revoked: BTreeMap<String, i64>,
    /// The control server's time minus this PC's clock, in seconds.
    skew: i64,
    /// Why the owner needs the PC now, if they do.
    pub busy: Option<&'static str>,
    pub active: usize,
    pub last_request: Instant,
    /// Until when users asked to keep the model loaded, by user. Never stored.
    pub keeps: HashMap<String, Instant>,
    turns: HashMap<String, Arc<Semaphore>>,
}

impl Live {
    /// Until when the engine stays loaded without requests: the usual time, or longer as asked.
    pub fn loaded_until(&self, idle_stop_minutes: u64) -> Option<Instant> {
        let usual = (idle_stop_minutes > 0).then(|| self.last_request + Duration::from_secs(idle_stop_minutes * 60));
        let asked = self.keeps.values().max().copied();
        match (usual, asked) {
            (None, _) => None, // the owner keeps it loaded
            (Some(u), Some(a)) => Some(u.max(a)),
            (Some(u), None) => Some(u),
        }
    }

    pub fn keep_seconds(&self, idle_stop_minutes: u64) -> u64 {
        match self.loaded_until(idle_stop_minutes) {
            None => u64::MAX,
            Some(until) => until.saturating_duration_since(Instant::now()).as_secs(),
        }
    }
}

/// A refusal, in the form the agents show to the user.
struct Refusal(u16, String);

fn refuse<T>(status: u16, message: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal(status, message.into()))
}

impl Refusal {
    fn reply(self) -> Response {
        let mut r = http::json(self.0, &json!({"error": {"type": "fleet_error", "message": self.1}}));
        if self.0 == 503 {
            r.headers_mut().insert(RETRY_AFTER, HeaderValue::from_static("30"));
        }
        r
    }
}

impl Gateway {
    pub fn new(config: Config, bundle: Bundle) -> anyhow::Result<Self> {
        let live = Live {
            revoked: BTreeMap::new(),
            skew: 0,
            busy: None,
            active: 0,
            last_request: Instant::now(),
            keeps: HashMap::new(),
            turns: HashMap::new(),
        };
        Ok(Self {
            engines: Engines::new(&config.engine, &config.more_engines)?,
            eyes: Eyes::new(config.remote.clone()),
            loads: Arc::default(),
            config,
            bundle,
            live: Mutex::new(live),
        })
    }

    /// The model a request is for, as it is called here. With only one, that is the one,
    /// whatever the request says.
    fn wanted(&self, body: &[u8]) -> Option<&str> {
        #[derive(Deserialize)]
        struct Asked {
            #[serde(default)]
            model: String,
        }
        let models = &self.engines.models;
        if let [only] = &models[..] {
            return Some(&only.name);
        }
        let asked = serde_json::from_slice::<Asked>(body).map_or(String::new(), |a| a.model);
        models.iter().find(|m| m.name == asked).map(|m| &m.name[..])
    }

    /// Keeps the model loaded for this user, or unloads it at once (0) unless others need it.
    pub fn keep(&self, user: &str, minutes: u32) -> Kept {
        let most_minutes = self.config.most_keep_minutes;
        let minutes = minutes.min(most_minutes);
        let mut live = self.live();
        live.keeps.retain(|_, until| *until > Instant::now());
        match minutes {
            0 => drop(live.keeps.remove(user)),
            _ => drop(live.keeps.insert(user.into(), Instant::now() + Duration::from_secs(minutes as u64 * 60))),
        }
        let others = live.active > 0 || live.keeps.keys().any(|u| u != user);
        if minutes == 0 && !others {
            self.engines.now().stop(); // with `live` held, so no request starts in between
        }
        let seconds = if self.engines.state() == crate::engine::State::Ready {
            live.keep_seconds(self.config.idle_stop_minutes)
        } else {
            0
        };
        Kept { seconds, others, most_minutes }
    }

    pub fn live(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The control server's time. A dual-boot PC's clock can be hours off until
    /// Windows corrects it, which would make every token look expired.
    fn now(&self) -> i64 {
        unix_now() + self.live().skew
    }

    pub fn set_server_time(&self, server: i64) {
        let skew = match server - unix_now() {
            -4..=4 => 0,
            s => s,
        };
        let before = std::mem::replace(&mut self.live().skew, skew);
        if before != skew {
            log(&format!("clock correction: {skew} s"));
        }
    }

    pub async fn answer(self: Arc<Self>, req: Request, from: Peer) -> Response {
        self.handle(req, from).await.unwrap_or_else(Refusal::reply)
    }

    /// The claims of a request that may go on. It needs a token from the control
    /// server and, for this very connection, a proof of the device key the token
    /// belongs to: a token alone is worth nothing.
    fn check(&self, head: &Parts, from: Peer) -> Result<Claims, Refusal> {
        let proof = head.headers.get(PROOF).and_then(|v| v.to_str().ok()).unwrap_or("");
        let claims = self
            .bundle
            .token_key
            .open_token::<Claims>(http::bearer(&head.headers))
            .filter(|c| proven_device(proof, &from.binding).as_ref() == Some(&c.device));
        let Some(claims) = claims else { return refuse(401, "not accepted") };
        if claims.expires + 30 < self.now() {
            return refuse(401, "your access has expired");
        }
        if !claims.nodes.contains(&self.bundle.node) {
            return refuse(401, "you may not use this PC");
        }
        let live = self.live();
        if live.revoked.get(&claims.user).is_some_and(|&t| claims.issued <= t) {
            return refuse(401, "your access was withdrawn");
        }
        free(&live)?;
        drop(live);
        if !allowed(head.method.as_str(), head.uri.path()) && !control(head.method.as_str(), head.uri.path()) {
            return refuse(404, "not available through the gateway");
        }
        Ok(claims)
    }

    async fn handle(self: Arc<Self>, req: Request, from: Peer) -> Result<Response, Refusal> {
        let (head, body) = req.into_parts();
        let claims = match self.check(&head, from) {
            Ok(claims) => claims,
            Err(refusal) => {
                http::discard(body).await;
                return Err(refusal);
            }
        };
        if head.uri.path() == KEEP {
            let Ok(Ok(body)) = timeout(Duration::from_secs(10), http::read(body, 4 << 10)).await else {
                return refuse(400, "not a request to keep the model");
            };
            let Ok(keep) = serde_json::from_slice::<Keep>(&body) else {
                return refuse(400, "not a request to keep the model");
            };
            return Ok(http::json(200, &self.keep(&claims.user, keep.minutes)));
        }
        // Only as many at a time as the user has places, so nobody can fill the memory.
        let mut turn = Turn::take(&self, &claims.user).await?;
        let Ok(Ok(body)) = timeout(Duration::from_secs(120), http::read(body, MAX_REQUEST)).await else {
            return refuse(413, "the request is too large or too slow");
        };
        let body = match head.method {
            http::Method::GET => Bytes::new(),
            _ => match isolate(head.uri.path(), &body, &claims.user) {
                Ok(body) => body.into(),
                Err(why) => return refuse(400, why),
            },
        };
        let several = self.engines.all().len() > 1;
        if several && head.method == http::Method::GET {
            // Each engine knows only its own.
            let row = |m: &fleet_common::api::Model| json!({"id": m.name, "object": "model"});
            let rows: Vec<_> = self.engines.models.iter().map(row).collect();
            return Ok(http::json(200, &json!({"object": "list", "data": rows})));
        }
        let model = if head.method == http::Method::GET { None } else { self.wanted(&body) };
        if several && model.is_none() {
            return refuse(400, "this PC does not offer such a model");
        }
        if head.method != http::Method::GET {
            turn.using = model.map(|m| self.loads.using(m));
            // Not 503, which the agents would try again and again.
            if let Err(why) = self.loads.admit(&self, model.unwrap_or("")).await {
                return refuse(400, why);
            }
        }
        let (engine, in_use) = self.engines.take(model).await.or_else(|why| refuse(503, why))?;
        turn.engine = Some(in_use);
        free(&self.live())?; // the owner may have come back while others had their turn
        if let Err(why) = engine.ready().await {
            return refuse(503, format!("model is not ready: {why}"));
        }
        self.forward(engine, &head, &claims.user, body, turn).await
    }

    async fn forward(
        &self,
        engine: &Engine,
        head: &Parts,
        user: &str,
        body: Bytes,
        turn: Turn,
    ) -> Result<Response, Refusal> {
        let path = head.uri.path_and_query().map_or("/", |p| p.as_str());
        let mut req = hyper::Request::new(http::full(body));
        *req.method_mut() = head.method.clone();
        *req.uri_mut() = format!("{}{path}", engine.url()).parse().or_else(|_| refuse(500, "bad engine address"))?;
        for name in PASSED_ON {
            if let Some(v) = head.headers.get(name) {
                req.headers_mut().insert(name, v.clone());
            }
        }
        let client_session = SESSION.iter().find_map(|h| head.headers.get(*h)?.to_str().ok()).unwrap_or("");
        for (name, value) in
            [("authorization", format!("Bearer {}", engine.key())), ("x-session-id", session(user, client_session))]
        {
            req.headers_mut().insert(name, value.parse().or_else(|_| refuse(500, "bad engine key"))?);
        }
        let reply = match timeout(Duration::from_secs(30 * 60), Client::plain().send(req)).await {
            Ok(Ok(reply)) => reply,
            _ => return refuse(502, "engine unreachable"),
        };

        let (reply_head, reply_body) = reply.into_parts();
        let content_type = reply_head.headers.get(CONTENT_TYPE).cloned();
        let streams = content_type.as_ref().is_some_and(|t| t.as_bytes().starts_with(b"text/event-stream"));
        let mut out = http::reply(reply_head.status.as_u16(), "application/json", "");
        *out.body_mut() = if streams {
            let mut lines = Lines::default();
            Relay::body(reply_body, move |piece| {
                let _turn = &turn; // the user's turn ends with the reply
                lines.scrub(piece)
            })
        } else {
            match http::read(reply_body, MAX_REPLY).await {
                Ok(body) => http::full(scrub(&body)),
                Err(_) => return refuse(502, "engine stopped while answering"),
            }
        };
        for (name, value) in [(CONTENT_TYPE, content_type), (RETRY_AFTER, reply_head.headers.get(RETRY_AFTER).cloned())]
        {
            if let Some(v) = value {
                out.headers_mut().insert(name, v);
            }
        }
        Ok(out)
    }
}

fn free(live: &Live) -> Result<(), Refusal> {
    match live.busy {
        Some(_) => refuse(503, "the owner of this PC is using it right now; try another node or later"),
        None => Ok(()),
    }
}

/// Cuts a stream of events into whole lines, because a figure to remove can be
/// split over two pieces.
#[derive(Default)]
struct Lines(Vec<u8>);

impl Lines {
    /// The finished lines up to now; without a piece, also the rest.
    fn scrub(&mut self, piece: Option<Bytes>) -> Bytes {
        let end = match &piece {
            Some(p) => match p.iter().rposition(|&b| b == b'\n') {
                Some(at) => self.0.len() + at + 1,
                None => 0,
            },
            None => self.0.len(),
        };
        self.0.extend_from_slice(&piece.unwrap_or_default());
        let rest = self.0.split_off(end);
        let lines = std::mem::replace(&mut self.0, rest);
        lines.split_inclusive(|&b| b == b'\n').flat_map(scrub).collect()
    }
}

/// One of a user's few places. Keeps the engine from being stopped until dropped.
struct Turn {
    gateway: Arc<Gateway>,
    using: Option<Using>,
    engine: Option<InUse>,
    _place: OwnedSemaphorePermit,
}

impl Turn {
    async fn take(gateway: &Arc<Gateway>, user: &str) -> Result<Self, Refusal> {
        let places = gateway
            .live()
            .turns
            .entry(user.into())
            .or_insert_with(|| Arc::new(Semaphore::new(gateway.config.max_concurrent_per_user.max(1))))
            .clone();
        let Ok(Ok(place)) = timeout(Duration::from_secs(5 * 60), places.acquire_owned()).await else {
            return refuse(429, "too many concurrent requests for this user");
        };
        let mut live = gateway.live();
        free(&live)?; // the owner may have come back during the wait
        live.active += 1;
        live.last_request = Instant::now();
        Ok(Self { gateway: gateway.clone(), using: None, engine: None, _place: place })
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut live = self.gateway.live();
        live.active -= 1;
        live.last_request = Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn figures_split_over_pieces_are_removed() {
        let stream =
            b"event: a\r\ndata: {\"cached_tokens\": 1234}\r\n\r\ndata: {\"cache_n\":7}\n\ndata: {\"prompt_ms\":1.5}";
        let want = "event: a\r\ndata: {\"cached_tokens\": 0}\r\n\r\ndata: {\"cache_n\":0}\n\ndata: {\"prompt_ms\":0}";
        for size in 1..stream.len() {
            let mut lines = Lines::default();
            let mut out = Vec::new();
            for piece in stream.chunks(size) {
                out.extend(lines.scrub(Some(Bytes::copy_from_slice(piece))));
            }
            out.extend(lines.scrub(None));
            assert_eq!(String::from_utf8(out).unwrap(), want, "pieces of {size}");
        }
    }
}
