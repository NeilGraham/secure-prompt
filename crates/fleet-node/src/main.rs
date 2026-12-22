//! Runs on each model PC and is the only thing there that can be reached from the
//! tailnet. It checks access tokens, forwards a short list of API calls to the
//! local engine (Basalt or llama-server on 127.0.0.1), starts and stops the engine
//! (on demand, when idle, and when the PC's owner needs the graphics card), and
//! sends signed reports without any content to the control server.

mod engine;
mod engines;
mod gateway;
mod isolate;
mod loads;
mod log;
mod owner;
mod remote;
mod report;
mod system;

use anyhow::{Context, Result, ensure};
use fleet_common::{
    VERSION,
    api::Bundle,
    http::{self, Listener},
    room::Limits,
    tls,
};
use gateway::Gateway;
use log::log;
use serde::Deserialize;
use std::{path::PathBuf, sync::Arc, time::Duration};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The file made by `fleet-server node add`.
    bundle: PathBuf,
    /// Where to write log messages; without it, to standard error.
    log: Option<PathBuf>,
    engine: engine::Config,
    /// Others, for models that the first does not know. Only one of them runs at a time.
    #[serde(default)]
    more_engines: Vec<engine::Config>,
    /// If the PC with the engine is another one.
    remote: Option<remote::Config>,
    #[serde(default)]
    owner: owner::Config,
    /// Stop the engine after this long without requests; 0 keeps it loaded.
    #[serde(default)]
    idle_stop_minutes: u64,
    /// Load the model at once, instead of with the first request.
    #[serde(default)]
    start_on_boot: bool,
    #[serde(default = "two")]
    max_concurrent_per_user: usize,
    /// How much of the PC's memory may be in use when a model is loaded. Without it, no limit.
    #[serde(default)]
    limits: Limits,
    /// The longest time a user can ask to keep the model loaded after a session.
    #[serde(default = "most_keep")]
    most_keep_minutes: u32,
}

fn most_keep() -> u32 {
    120
}

fn two() -> usize {
    2
}

const REPORT_EVERY: Duration = Duration::from_secs(10);
const WATCH_EVERY: Duration = Duration::from_secs(5);

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        log(&format!("stopping: {e:#}"));
        eprintln!("fleet-node: {e:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let mut args = pico_args::Arguments::from_env();
    if args.contains("--version") {
        println!("{VERSION}");
        return Ok(());
    }
    let path: PathBuf = args.opt_value_from_str("--config")?.unwrap_or_else(|| "node.json".into());
    ensure!(args.finish().is_empty(), "usage: fleet-node [--config node.json]");
    let read = |p: &PathBuf| std::fs::read_to_string(p).with_context(|| p.display().to_string());
    let config: Config = serde_json::from_str(&read(&path)?).with_context(|| path.display().to_string())?;
    ensure!(config.limits.valid(), "limits are percentages from 1 to 100");
    if let Some(file) = &config.log {
        log::to_file(file)?;
    }
    let bundle: Bundle = serde_json::from_str(&read(&config.bundle)?).context("bundle")?;
    let tls = tls::server(&bundle.cert_pem, &bundle.key_pem)?;
    let server = http::Client::pinned(&bundle.ca)?;

    let listen = bundle.listen.clone();
    let description = format!("{} on https://{listen}", bundle.node);
    let gateway = Arc::new(Gateway::new(config, bundle)?);
    for engine in gateway.engines.all() {
        engine.end_orphan().await;
    }
    if gateway.config.start_on_boot {
        gateway.engines.now().start();
    }
    tokio::spawn(report::report_for_ever(gateway.clone(), server));
    tokio::spawn(owner::watch_for_ever(gateway.clone()));

    // The tailnet interface may come up after this service at boot, so keep trying.
    let listener = loop {
        match tokio::net::TcpListener::bind(&listen).await {
            Ok(l) => break l,
            Err(e) => log(&format!("listen on {listen}: {e} (trying again)")),
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    };
    log(&format!("fleet-node {VERSION}: {description}"));
    http::serve(Listener::Tcp(listener), Some(tls), move |req, from| gateway.clone().answer(req, from)).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    /// The examples people start from must stay valid.
    #[test]
    fn example_configs_load() {
        for text in [
            include_str!("../../../examples/node-linux-basalt.json"),
            include_str!("../../../examples/node-windows-llamacpp.json"),
            include_str!("../../../examples/node-windows-two-engines.json"),
            include_str!("../../../examples/node-over-ssh.json"),
        ] {
            serde_json::from_str::<super::Config>(text).unwrap();
        }
    }
}
