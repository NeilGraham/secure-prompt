//! The model PCs a user can reach, through the control server or over SSH.

use crate::{
    bench,
    config::{Direct, SshPc},
    models,
    server::Server,
    ssh::Ssh,
    term,
};
use anyhow::{Context, Result, bail};
use fleet_common::{
    api::{self, Loaded, Machine, Model},
    http::{self, hyper},
    printable,
    room::{Limits, Memory, Over, Room},
};
use std::{sync::Arc, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Ready,
    Loading,
    Unloading,
    /// On, with nothing loaded.
    On,
    InUse,
    Waking,
    /// Off, and can be woken.
    Off,
    Unreachable,
}

impl State {
    pub fn words(self) -> &'static str {
        match self {
            State::Ready => "ready",
            State::Loading => "loading the model",
            State::Unloading => "unloading the model",
            State::On => "on",
            State::InUse => "needed by its owner",
            State::Waking => "waking up",
            State::Off => "off",
            State::Unreachable => "not reachable",
        }
    }

    pub fn usable(self) -> bool {
        matches!(self, State::Ready | State::Loading | State::Unloading | State::On)
    }
}

#[derive(Clone, Debug)]
pub enum Way {
    /// The gateway's address, the server that lists it, and its name there.
    Gateway {
        url: String,
        server: Arc<Server>,
        node: String,
    },
    Ssh(SshPc),
}

#[derive(Clone, Debug)]
pub struct Pc {
    pub name: String,
    pub way: Way,
    pub state: State,
    /// What it offers; the first is the usual one. Known only while it is on.
    pub models: Vec<Model>,
    /// Someone is sitting at it.
    pub person: bool,
    pub context: u64,
    pub card: Option<Card>,
    pub machine: Option<Machine>,
    /// The models in its memory, the one used last at the end.
    pub loaded: Vec<Loaded>,
    /// How many it keeps loaded at the same time.
    pub together: usize,
    /// What its owner allows.
    pub limits: Limits,
    /// How long what is loaded stays if nobody uses it, at most.
    pub keep_seconds: u64,
}

/// A processor's name without what is the same in all of them.
pub fn processor(name: &str) -> String {
    let name = printable(name).replace("(R)", "").replace("(TM)", "");
    let name = name.split(" @ ").next().unwrap_or("").trim().trim_end_matches(" Processor").trim_end_matches(" CPU");
    let words = name.split_whitespace().filter(|w| !w.ends_with("-Core"));
    words.collect::<Vec<_>>().join(" ")
}

/// A graphics card and how much of its memory is taken.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub name: String,
    pub memory: Memory,
}

/// Whole gigabytes.
pub fn gb(mib: i64) -> i64 {
    (mib + 512) / 1024
}

impl Card {
    pub fn new(name: &str, used_mib: i64, total_mib: i64) -> Self {
        let name = printable(name.trim_start_matches("NVIDIA ").trim_start_matches("GeForce "));
        Self { name, memory: Memory { used_mib, total_mib } }
    }
}

impl Pc {
    /// `several`: with more than one server, the name says which one it is from.
    fn from_server(n: api::Node, server: &Arc<Server>, several: bool) -> Self {
        let state = match &n.status {
            Some(s) if s.busy_owner => State::InUse,
            Some(s) => match s.engine.as_str() {
                "ready" => State::Ready,
                "starting" => State::Loading,
                "stopping" => State::Unloading,
                _ => State::On,
            },
            None if n.waking => State::Waking,
            None if n.wakeable => State::Off,
            None => State::Unreachable,
        };
        let (mut models, mut context, mut card, mut machine, mut person) = (vec![], 0, None, None, false);
        let (mut loaded, mut together, mut limits, mut keep_seconds) = (vec![], 1, Limits::default(), 0);
        if let Some(s) = n.status {
            (loaded, together, limits, keep_seconds) = (s.loaded, s.together.max(1), s.limits, s.keep_seconds);
            loaded.retain(|l| plain_model(&l.name));
            card = s.gpus.first().map(|g| Card::new(&g.name, g.used_mib, g.total_mib));
            machine = s.machine;
            (models, context, person) = (known(s.models), s.context, s.person);
            models.iter_mut().filter(|m| m.context == 0).for_each(|m| m.context = context);
        }
        let node = printable(&n.name);
        let name = if several { format!("{node}@{}", server.login.name) } else { node };
        let way = Way::Gateway { url: n.url, server: server.clone(), node: n.name };
        Pc { name, way, state, models, person, context, card, machine, loaded, together, limits, keep_seconds }
    }

    fn room(&self) -> Room<'_> {
        let ram = self.machine.as_ref().map(|m| Memory { used_mib: m.ram_used_mib, total_mib: m.ram_mib });
        Room { vram: self.card.as_ref().map(|c| c.memory), ram, loaded: &self.loaded, together: self.together }
    }

    /// Why a model cannot be loaded there now, within the owner's limits and the user's. One that is
    /// loaded already can always be used, also while others use it.
    pub fn over(&self, model: &Model, own: Limits) -> Option<Over> {
        self.room().check(model, self.limits.and(own)).err()
    }

    pub fn is_loaded(&self, model: &Model) -> Option<&Loaded> {
        self.loaded.iter().find(|l| l.name == model.name)
    }

    /// The models that have to go when this one is loaded.
    pub fn replaced(&self, model: &Model) -> &[Loaded] {
        self.room().replaced(&model.name)
    }

    /// The length of context to propose: what is recommended or, if its entry does not fit now,
    /// the longest before it that does.
    pub fn usual_context(&self, forms: &[&Model], own: Limits) -> u64 {
        let most = models::recommended(forms);
        let fits = |c: &u64| models::form_for(forms, *c).is_some_and(|m| self.over(m, own).is_none());
        models::contexts(forms).into_iter().filter(|c| *c <= most).rfind(fits).unwrap_or(most)
    }

    /// The model to propose: the first one that fits now.
    pub fn usual_model(&self, own: Limits) -> Option<&Model> {
        let fits = |kind: &&Model| {
            let forms = models::forms(&self.models, kind);
            let form = models::form_for(&forms, self.usual_context(&forms, own));
            form.is_some_and(|m| self.over(m, own).is_none())
        };
        models::kinds(&self.models).into_iter().find(fits).or(self.models.first())
    }

    /// The state, and for a PC that can be used, whether someone is at it.
    pub fn words(&self) -> String {
        match self.state.usable() {
            true => format!("{}, {}", self.state.words(), if self.person { "in use" } else { "idle" }),
            false => self.state.words().into(),
        }
    }

    pub fn line(&self) -> String {
        let card = self
            .card
            .as_ref()
            .map(|c| format!("{}, {} of {} GB used", c.name, gb(c.memory.used_mib), gb(c.memory.total_mib)));
        let machine = self
            .machine
            .as_ref()
            .map(|m| format!("{}, {} of {} GB RAM used", processor(&m.cpu), gb(m.ram_used_mib), gb(m.ram_mib)));
        let loaded = self.loaded.iter().map(|l| format!("{} is loaded", l.name));
        let detail: Vec<String> =
            models::kinds(&self.models).into_iter().map(about).chain(card).chain(machine).chain(loaded).collect();
        format!("{:<14} {:<21} {}", self.name, self.words(), detail.join(" · ")).trim_end().into()
    }
}

/// A model in a few words: its name, size and speed, as far as they are known.
pub fn about(m: &Model) -> String {
    let quant = (!m.quant.is_empty()).then(|| m.quant.clone());
    let figures: Vec<String> = quant.into_iter().chain(figures(m)).collect();
    let name = models::family(m);
    if figures.is_empty() { name.into() } else { format!("{name} ({})", figures.join(", ")) }
}

pub fn figures(m: &Model) -> Vec<String> {
    let size = (m.size_gb > 0).then(|| format!("{} GB", m.size_gb));
    let speed = (m.tok_s > 0).then(|| format!("{} tok/s", m.tok_s));
    size.into_iter().chain(speed).collect()
}

/// The models whose names are only names.
pub fn known(models: Vec<Model>) -> Vec<Model> {
    let mut models: Vec<_> = models.into_iter().filter(|m| plain_model(&m.name)).collect();
    for m in &mut models {
        for text in [&mut m.family, &mut m.quant, &mut m.title, &mut m.maker, &mut m.parameters, &mut m.about] {
            *text = printable(text);
        }
    }
    models
}

/// Whether a model's name is only a name. It comes from the model PC and ends up in the
/// agent's settings, where opencode would replace "{file:...}" by that file's content.
fn plain_model(name: &str) -> bool {
    name.len() <= 100 && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:/".contains(c))
}

/// Every PC with its state now, and what went wrong if a server did not answer.
pub async fn list(servers: &[Arc<Server>], direct: &Direct, ssh: &Ssh) -> (Vec<Pc>, Option<String>) {
    let mut looks = tokio::task::JoinSet::new();
    for (i, pc) in direct.pcs.iter().cloned().enumerate() {
        let ssh = ssh.clone();
        looks.spawn(async move { (i, ssh.look(&pc).await) });
    }
    let several = servers.len() > 1;
    let mut asks = tokio::task::JoinSet::new();
    for (i, server) in servers.iter().cloned().enumerate() {
        asks.spawn(async move { (i, server.nodes().await, server) });
    }
    let mut answers = asks.join_all().await;
    answers.sort_by_key(|(i, ..)| *i);
    let (mut pcs, mut trouble) = (vec![], None);
    for (_, answer, server) in answers {
        match answer {
            Ok(nodes) => pcs.extend(nodes.into_iter().map(|n| Pc::from_server(n, &server, several))),
            Err(e) if several => trouble = Some(format!("{}: {e:#}", server.login.name)),
            Err(e) => trouble = Some(format!("{e:#}")),
        }
    }
    let mut over_ssh = looks.join_all().await;
    over_ssh.sort_by_key(|(i, _)| *i);
    for (_, mut pc) in over_ssh {
        if pcs.iter().any(|p| p.name == pc.name) {
            pc.name += "@ssh"; // a server has it, too
        }
        pcs.push(pc);
    }
    bench::fill_in(&mut pcs);
    (pcs, trouble)
}

/// The best PC to use now: one nobody is at, then one that is ready, then the one with
/// the most free memory.
fn best(pcs: &[Pc]) -> Option<&Pc> {
    pcs.iter().filter(|p| p.state.usable()).max_by_key(|p| {
        (!p.person, p.state == State::Ready, p.card.as_ref().map_or(0, |c| c.memory.total_mib - c.memory.used_mib))
    })
}

/// Keeps what is loaded there for so many more minutes, for the next session; 0 unloads it, if
/// nobody else uses it or asked to keep it.
pub async fn keep(pc: &Pc, ssh: &Ssh, minutes: u32) -> Result<api::Kept> {
    match &pc.way {
        Way::Ssh(to) => {
            ssh.keep(&to.host, minutes).await?;
            Ok(api::Kept {
                seconds: minutes as u64 * 60,
                others: false,
                most_minutes: crate::config::MOST_KEEP_MINUTES,
            })
        }
        Way::Gateway { url, server, .. } => {
            let uri: hyper::Uri = format!("{url}{}", api::KEEP).parse()?;
            let (connection, headers) = server.connect(&uri).await?;
            let mut req = hyper::Request::post(uri).header("content-type", "application/json");
            for (name, value) in headers {
                req = req.header(name, value);
            }
            let reply = connection.send(req.body(http::full(serde_json::to_vec(&api::Keep { minutes })?))?).await?;
            let status = reply.status();
            let body = http::read(reply.into_body(), 64 << 10).await?;
            if status == 401 {
                server.renew().await;
            }
            anyhow::ensure!(status == 200, "{} said no: {}", pc.name, printable(&String::from_utf8_lossy(&body)));
            Ok(serde_json::from_slice(&body)?)
        }
    }
}

/// What happened, in words.
pub fn kept_words(pc: &str, model: &str, minutes: u32, kept: &api::Kept) -> String {
    match (minutes, kept.others, kept.seconds) {
        (0, true, _) => format!("{model} stays loaded on {pc}: someone else uses it, or wants it kept."),
        (0, false, _) => format!("{model} is unloaded on {pc}."),
        (_, _, 0) => format!("Nothing is loaded on {pc} any more."),
        (m, _, s) if s == u64::MAX => {
            format!("{model} stays loaded on {pc}: its owner keeps it so (you asked for {m} min).")
        }
        (m, _, s) if m > kept.most_minutes => {
            format!("{model} stays loaded on {pc} for {} minutes, the most its owner allows.", s.div_ceil(60))
        }
        (_, _, s) => format!("{model} stays loaded on {pc} for {} minutes.", s.div_ceil(60)),
    }
}

/// Turns a PC on if it is off, and waits until it can be used.
pub async fn wake(pc: &Pc, ssh: &Ssh) -> Result<Pc> {
    let woken = match &pc.way {
        Way::Ssh(to) => {
            ssh.wake(to).await?;
            ssh.look(to).await
        }
        Way::Gateway { server, node, .. } => Pc { name: pc.name.clone(), ..wake_by_server(node, server).await? },
    };
    if !woken.state.usable() {
        bail!("{} is {}", woken.name, woken.state.words());
    }
    Ok(woken)
}

async fn wake_by_server(name: &str, server: &Arc<Server>) -> Result<Pc> {
    server.wake(name).await?;
    for _ in 0..48 {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let Ok(nodes) = server.nodes().await else { continue };
        if let Some(n) = nodes.into_iter().find(|n| n.name == name && n.status.is_some()) {
            return Ok(Pc::from_server(n, server, false));
        }
    }
    bail!("{name} did not come online within 4 minutes")
}

/// The PC to use for a command: the one asked for, or the best one. If it is off,
/// offers to wake it.
pub async fn choose(name: Option<&str>, servers: &[Arc<Server>], direct: &Direct, ssh: &Ssh) -> Result<Pc> {
    let (mut pcs, trouble) = list(servers, direct, ssh).await;
    if let Some(name) = name {
        pcs.retain(|p| p.name == name);
    }
    if let Some(pc) = best(&pcs) {
        return Ok(pc.clone());
    }
    if let Some(trouble) = trouble {
        bail!(trouble);
    }
    let first = pcs.first().with_context(|| match name {
        Some(name) => format!("there is no PC called {name} for you"),
        None => "there are no PCs for you yet".into(),
    })?;
    let off = pcs.iter().find(|p| matches!(p.state, State::Off | State::Waking));
    if let Some(pc) = off
        && term::confirm(&format!("{} is {}. Wake it?", pc.name, pc.state.words()))
    {
        eprintln!("Waking {}. This can take a few minutes...", pc.name);
        return wake(pc, ssh).await;
    }
    if pcs.len() == 1 {
        bail!("{} is {}", first.name, first.state.words());
    }
    pcs.iter().for_each(|p| eprintln!("  {}", p.line()));
    bail!("no PC can be used right now")
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::config::Login;

    pub fn server() -> Arc<Server> {
        let login =
            Login { name: "home".into(), url: "https://192.0.2.9:9443".into(), ca: "".into(), user: "alice".into() };
        Arc::new(Server::new(login, fleet_common::sign::SigningKey::generate()).unwrap())
    }

    pub fn model(name: &str) -> Model {
        Model { name: name.into(), ..Model::default() }
    }

    pub fn pc(name: &str, state: State, used_gb: i64) -> Pc {
        let on = state.usable() || state == State::InUse;
        let card = on.then(|| Card::new("RTX 4090", used_gb * 1024, 24 * 1024));
        let way = Way::Gateway { url: "https://192.0.2.1:8443".into(), server: server(), node: name.into() };
        Pc {
            name: name.into(),
            way,
            state,
            models: on.then(|| model("qwen4")).into_iter().collect(),
            person: false,
            context: 0,
            card,
            machine: on.then(|| Machine {
                system: "Windows 11".into(),
                cpu: "AMD Ryzen 9 0000X 16-Core Processor".into(),
                threads: 32,
                ram_mib: 130_000,
                ram_used_mib: 40_000,
            }),
            loaded: vec![],
            together: 1,
            limits: Limits::default(),
            keep_seconds: 0,
        }
    }

    #[test]
    fn proposes_what_fits() {
        let takes = |name: &str, gb: i64, context| Model {
            family: name[..1].into(),
            vram_mib: gb * 1024,
            context: context * models::K,
            ..model(name)
        };
        let mut a = pc("a", State::On, 4);
        a.models = vec![takes("b-long", 19, 256), takes("b-short", 14, 64), takes("c", 8, 64)];
        let own = |pct| Limits { vram_pct: pct, ram_pct: None };
        let name = |a: &Pc, pct| a.usual_model(own(pct)).unwrap().name.clone();
        let forms = models::forms(&a.models, &a.models[0]);
        assert_eq!(a.usual_context(&forms, own(None)), 256 * models::K);
        assert_eq!(a.usual_context(&forms, own(Some(80))), 64 * models::K, "the shorter one takes less");
        assert_eq!(
            (name(&a, None), name(&a, Some(80)), name(&a, Some(60))),
            ("b-long".into(), "b-long".into(), "c".into())
        );
        assert_eq!(name(&a, Some(10)), "b-long", "nothing fits, so the usual one is shown");
        // The owner's limit counts as well, and what is loaded can be shared.
        a.limits = own(Some(60));
        assert!(a.over(&a.models[0], own(None)).is_some());
        a.loaded = vec![Loaded { name: "b-long".into(), ..Loaded::default() }];
        assert!(a.over(&a.models[0], own(None)).is_none());
    }

    #[test]
    fn the_best_pc() {
        let pcs = [pc("a", State::On, 4), pc("b", State::InUse, 0), pc("c", State::Ready, 22), pc("d", State::Off, 0)];
        assert_eq!(best(&pcs).unwrap().name, "c");
        assert_eq!(best(&pcs[..2]).unwrap().name, "a");
        assert!(best(&pcs[1..2]).is_none());
        let mut pcs = pcs;
        pcs[2].person = true;
        assert_eq!(best(&pcs).unwrap().name, "a", "leaves the person at the other one alone");
    }

    #[test]
    fn processors_in_short() {
        assert_eq!(processor("AMD Ryzen 9 0000X 16-Core Processor            "), "AMD Ryzen 9 0000X");
        assert_eq!(processor("Intel(R) Core(TM) i9-0000K CPU @ 3.60GHz"), "Intel Core i9-0000K");
    }

    #[test]
    fn states_from_the_server() {
        let node = |status: serde_json::Value, waking, wakeable| {
            let n =
                serde_json::json!({"name": "a", "url": "", "waking": waking, "wakeable": wakeable, "status": status});
            Pc::from_server(serde_json::from_value(n).unwrap(), &server(), false)
        };
        let sly = |model: &str| {
            let status = serde_json::json!({"engine": "ready", "models": [{"name": model}], "context": 1, "busy_owner": false, "person": false,
                "gpus": [{"name": "\u{1b}]0;title\u{7}", "total_mib": 1024, "used_mib": 0}]});
            node(status, false, false)
        };
        assert!(sly("{file:~/.ssh/id_ed25519}").models.is_empty());
        assert_eq!(sly("\u{1b}[2J").line(), "a              ready, idle           ]0;title, 0 of 1 GB used");
        assert_eq!(sly("org/Model-4.1:latest").models, [Model { context: 1, ..model("org/Model-4.1:latest") }]);
        let status = |engine: &str, busy: bool| {
            serde_json::json!({"engine": engine, "models": [{"name": "qwen4", "size_gb": 34, "tok_s": 450}], "context": 4096,
                "busy_owner": busy, "person": true,
                "gpus": [{"name": "NVIDIA GeForce RTX 0000", "total_mib": 24564, "used_mib": 1000}]})
        };
        let ready = node(status("ready", false), false, true);
        assert_eq!(
            ready.line(),
            "a              ready, in use         qwen4 (34 GB, 450 tok/s) · RTX 0000, 1 of 24 GB used"
        );
        let n = serde_json::from_value(
            serde_json::json!({"name": "a", "url": "", "waking": false, "wakeable": true, "status": null}),
        );
        assert_eq!(Pc::from_server(n.unwrap(), &server(), true).name, "a@home");
        assert_eq!(node(status("ready", true), false, true).state, State::InUse);
        assert_eq!(node(status("stopping", false), false, true).state, State::Unloading);
        assert_eq!(node(().into(), true, true).state, State::Waking);
        assert_eq!(node(().into(), false, true).state, State::Off);
        assert_eq!(node(().into(), false, false).state, State::Unreachable);
    }
}
