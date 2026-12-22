//! NOCA, NVIDIA's agent for whole desktops, with a model on one of the user's PCs. It is not one
//! of the tools: the user installs it, and it works outside spr's sandbox, with a sandbox and a
//! target machine of its own. spr only lends the model to NOCA's router, and takes it back.

use crate::{
    account::{self, Account},
    config::{self, SshPc},
    proxy::Proxy,
    run::{self, Which},
    ssh::Ssh,
    tools,
};
use anyhow::{Context, Result, bail, ensure};
use fleet_common::{
    files,
    http::{self, Listener},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
};

/// What to start. The command line and the menu both end up here.
pub struct Options {
    pub pc: Option<String>,
    pub ssh: Option<SshPc>,
    pub model: Option<String>,
    pub context: Option<u64>,
    pub ask: bool,
    /// For NOCA itself; without any, its own menu.
    pub extra: Vec<String>,
}

/// Our name in NOCA's list of places that have models.
const PROVIDER: &str = "secure-prompt";
/// The names under which NOCA asks for its models.
const ROUTES: [&str; 2] = ["noca/planning", "noca/general"];
/// The variable with the key for our proxy. NOCA stores this name, never the key.
const KEY: &str = "SPR_KEY";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Route {
    alias: String,
    provider: String,
    model: String,
    capability: String,
    timeout: u64,
}

struct Noca {
    program: PathBuf,
    key: String,
    /// The user's own routes while ours are in their place.
    before: PathBuf,
}

impl Noca {
    async fn ask(&self, args: &[&str]) -> Result<String> {
        let mut command = tokio::process::Command::new(&self.program);
        command.args(args).env(KEY, &self.key).stdin(Stdio::null()).kill_on_drop(true);
        let out = command.output().await.context("NOCA could not be started")?;
        let why = String::from_utf8_lossy(&out.stderr);
        ensure!(out.status.success(), "noca {}: {}", args.join(" "), why.trim());
        Ok(String::from_utf8(out.stdout)?)
    }

    async fn list(&self, what: &str) -> Result<Value> {
        let text = self.ask(&["--output", "json", "router", what, "list"]).await?;
        Ok(serde_json::from_str::<Value>(&text).context("an unexpected answer from NOCA")?[format!("{what}s")].take())
    }

    async fn routes(&self) -> Result<Vec<Route>> {
        Ok(serde_json::from_value(self.list("route").await?)?)
    }

    async fn knows_us(&self) -> Result<bool> {
        Ok(self.list("provider").await?.as_array().is_some_and(|all| all.iter().any(|p| p["name"] == PROVIDER)))
    }

    /// NOCA starts its router without `lsof`, and then can neither use nor end it. Its router must not run yet: it would have to start again to learn our key, and lose the
    /// keys that the user gave it.
    async fn check(&self) -> Result<()> {
        // The only places where NOCA looks for it.
        let lsof = ["/usr/bin/lsof", "/usr/sbin/lsof"].iter().any(|p| Path::new(p).is_file());
        ensure!(lsof, "NOCA needs the program lsof. Install it with your system's package manager");
        let status: Value = serde_json::from_str(&self.ask(&["--output", "json", "router", "status"]).await?)?;
        if status["healthy"] != true || self.before.exists() {
            return Ok(()); // or it is one that we left behind
        }
        ensure!(
            status["pid"].as_i64().is_some_and(|pid| pid > 0),
            "another program uses {}, which NOCA's model router needs",
            status["listen"].as_str().unwrap_or("the port")
        );
        bail!("NOCA's model router is running already. End your tasks, run `noca router stop`, and try again")
    }

    async fn set(&self, there: &[Route], r: &Route) -> Result<()> {
        let timeout = r.timeout.to_string();
        let mut args = match there.iter().any(|t| t.alias == r.alias) {
            true => vec!["router", "route", "update", &r.alias],
            false => vec!["router", "route", "add", "--alias", &r.alias],
        };
        args.extend(["--provider", &r.provider, "--model", &r.model, "--capability", &r.capability]);
        args.extend(["--timeout", &timeout]);
        self.ask(&args).await.map(drop)
    }

    /// Has NOCA's router use our proxy, after noting what it used before.
    async fn lend(&self, url: &str, model: &str) -> Result<()> {
        self.take_back().await?; // if the last time ended without that
        let there = self.routes().await?;
        let own: Vec<_> = there.iter().filter(|r| ROUTES.contains(&&r.alias[..])).collect();
        files::write(&self.before, &serde_json::to_vec(&own)?)?;
        let how = ["--type", "local", "--base-url", url, "--api-key-env", KEY];
        let first = match self.knows_us().await? {
            true => vec!["router", "provider", "update", PROVIDER],
            false => vec!["router", "provider", "create", "--name", PROVIDER],
        };
        self.ask(&[&first[..], &how].concat()).await?;
        for alias in ROUTES {
            let (provider, capability) = (PROVIDER.into(), "chat".into());
            // Loading a model and thinking take their time.
            let route = Route { alias: alias.into(), provider, model: model.into(), capability, timeout: 1800 };
            self.set(&there, &route).await?;
        }
        self.ask(&["router", "start"]).await.map(drop)
    }

    /// Puts the user's own routes back, except where the user has changed ours.
    async fn take_back(&self) -> Result<()> {
        let Ok(before) = std::fs::read(&self.before) else { return Ok(()) };
        let before: Vec<Route> = serde_json::from_slice(&before).context("NOCA's routes from before")?;
        // The routes are put back even if it cannot be ended.
        let ended = self.ask(&["router", "stop"]).await;
        let there = self.routes().await?;
        for ours in there.iter().filter(|r| r.provider == PROVIDER && ROUTES.contains(&&r.alias[..])) {
            match before.iter().find(|b| b.alias == ours.alias && b.provider != PROVIDER) {
                Some(own) => self.set(&there, own).await?,
                None => drop(self.ask(&["router", "route", "remove", &ours.alias]).await?),
            }
        }
        if self.knows_us().await? && !self.routes().await?.iter().any(|r| r.provider == PROVIDER) {
            self.ask(&["router", "provider", "delete", PROVIDER]).await?;
        }
        std::fs::remove_file(&self.before)?;
        ended.map(drop)
    }
}

pub async fn run(o: Options, ssh: Ssh, account: Option<Arc<Account>>) -> Result<i32> {
    ensure!(cfg!(unix), "NOCA needs Linux or a Mac. On Windows, use spr inside WSL2");
    let program = tools::on_path("noca").context(
        "NOCA is not installed. Set it up first, with a target machine and a sandbox: https://docs.nvidia.com/noca",
    )?;
    files::create_dir(&config::data_dir())?;
    let mut noca = Noca { program, key: String::new(), before: config::data_dir().join("noca-routes.json") };
    noca.check().await?; // before anything is woken or loaded

    let (direct, logins) = (config::direct()?, config::logins()?);
    let over_ssh = run::over_ssh(o.ssh.as_ref(), o.pc.as_deref(), &direct, &logins);
    let account = match account {
        None if over_ssh.is_none() && !logins.is_empty() => Some(account::ask()?),
        account => account,
    };
    let servers = account.map_or(vec![], |a| a.servers.clone());
    let which = Which { pc: o.pc.as_deref(), model: o.model.as_deref(), context: o.context };
    let (pc, proxy, model) = run::reach(which, over_ssh.as_ref(), &servers, &direct, &ssh, None).await?;
    noca.key = proxy.key.clone();
    let result = with_model(&noca, proxy.clone(), &model.name, &o.extra).await;
    let back = noca.take_back().await.context("your own NOCA routes could not be put back");
    run::afterwards(&pc, &ssh, o.ask, "NOCA", &model.name).await;
    proxy.close().await;
    back.and(result)
}

async fn with_model(noca: &Noca, proxy: Arc<Proxy>, model: &str, extra: &[String]) -> Result<i32> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(http::serve(Listener::Tcp(listener), None, move |req, _| proxy.clone().answer(req)));
    let outcome = async {
        noca.lend(&url, model).await?;
        eprintln!("NOT IN SPR'S SANDBOX: NOCA controls the machine that you linked it to, and what is on its screen");
        eprintln!("goes to the model. It needs a model that can read pictures. Its tasks stop when you leave it.");
        let mut command = Command::new(&noca.program);
        command.env(KEY, &noca.key);
        match extra {
            [] => command.arg("tui"),
            _ => command.args(extra),
        };
        run::wait_for(command).await
    }
    .await;
    server.abort();
    let _ = server.await;
    outcome
}
