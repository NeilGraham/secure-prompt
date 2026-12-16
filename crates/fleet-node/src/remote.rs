//! A model PC that cannot run the gateway itself: another computer beside it runs it and
//! reaches the PC over SSH. The engine's command then is an SSH session that runs the
//! engine there. This is the other part: a second session that tells how the PC is.

use crate::{log::log, system};
use fleet_common::api::{Gpu, Machine};
use serde::Deserialize;
use std::{
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    time::{sleep, timeout},
};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// A command that prints a line every few seconds as long as the PC can be reached;
    /// see infra/windows/pc-watch.sh.
    watch: Vec<String>,
}

/// Without a line for this long, the PC is off or out of reach.
const SILENCE: Duration = Duration::from_secs(25);
const TRY_AGAIN: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct Seen {
    gpu: Gpu,
    person: bool,
    paused: bool,
}

/// What the watch printed last, and when.
#[derive(Default)]
pub struct Sight {
    seen: Option<(Instant, Seen)>,
    machine: Option<Machine>,
}

/// How the gateway sees its PC.
#[derive(Clone)]
pub enum Eyes {
    Here,
    There(Arc<Mutex<Sight>>),
}

impl Eyes {
    pub fn new(config: Option<Config>) -> Self {
        let Some(config) = config else { return Eyes::Here };
        let seen = Arc::new(Mutex::new(Sight::default()));
        tokio::spawn(watch_for_ever(config, seen.clone()));
        Eyes::There(seen)
    }

    /// None if the PC is another one and cannot be reached.
    fn last(&self) -> Option<Seen> {
        let Eyes::There(seen) = self else { return None };
        let seen = seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.seen.as_ref().filter(|(at, _)| at.elapsed() < SILENCE).map(|(_, s)| s.clone())
    }

    pub fn reachable(&self) -> bool {
        matches!(self, Eyes::Here) || self.last().is_some()
    }

    pub async fn gpus(&self) -> Vec<Gpu> {
        match self {
            Eyes::Here => system::gpus().await,
            Eyes::There(_) => self.last().map(|s| s.gpu).into_iter().collect(),
        }
    }

    pub async fn person(&self) -> bool {
        match self {
            Eyes::Here => system::person().await,
            Eyes::There(_) => self.last().is_some_and(|s| s.person),
        }
    }

    pub async fn machine(&self) -> Option<Machine> {
        match self {
            Eyes::Here => system::machine().await,
            Eyes::There(sight) => sight.lock().unwrap_or_else(|e| e.into_inner()).machine.clone(),
        }
    }

    /// Paused at the PC itself, if that is another one.
    pub fn paused(&self) -> bool {
        self.last().is_some_and(|s| s.paused)
    }
}

async fn watch_for_ever(config: Config, sight: Arc<Mutex<Sight>>) {
    let Some((program, args)) = config.watch.split_first() else {
        return log("remote: no watch command");
    };
    let mut on = false;
    loop {
        let child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        if let Ok(mut child) = child
            && let Some(out) = child.stdout.take()
        {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Ok(Some(line))) = timeout(SILENCE, lines.next_line()).await {
                if let Some(machine) = Machine::read(&line) {
                    sight.lock().unwrap_or_else(|e| e.into_inner()).machine = Some(machine);
                }
                let Some(s) = read(&line) else { continue };
                if !std::mem::replace(&mut on, true) {
                    log("remote: the PC can be reached");
                }
                sight.lock().unwrap_or_else(|e| e.into_inner()).seen = Some((Instant::now(), s));
            }
        }
        if std::mem::replace(&mut on, false) {
            log("remote: the PC cannot be reached");
        }
        sight.lock().unwrap_or_else(|e| e.into_inner()).seen = None;
        sleep(TRY_AGAIN).await;
    }
}

/// "NVIDIA GeForce RTX 0000, 24564, 1203, 7, nobody, free"
fn read(line: &str) -> Option<Seen> {
    let mut parts = line.trim().rsplitn(3, ", ");
    let (paused, person) = (parts.next()? == "paused", parts.next()? == "person");
    Some(Seen { gpu: system::gpu(parts.next()?)?, person, paused })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_watch() {
        let seen = read("NVIDIA GeForce RTX 0000, 24564, 1203, 7, person, free\r").unwrap();
        assert_eq!((seen.gpu.used_mib, seen.person, seen.paused), (1203, true, false));
        let seen = read("NVIDIA GeForce RTX 0000, 24564, 1203, 7, nobody, paused").unwrap();
        assert!(!seen.person && seen.paused);
        assert!(read("").is_none() && read("bash: nvidia-smi: not found, or so, it says").is_none());
    }
}
