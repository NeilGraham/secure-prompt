//! The PC's owner comes first: noticing that they need the graphics card, and
//! stopping the engine then, or when nobody has used it for a while.

use crate::{WATCH_EVERY, engine::State, gateway::Gateway, log::log};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    /// Claimed while this file exists or, if it is a folder, while it holds any
    /// file, so several claims (a manual pause, a local model service) can overlap.
    flag_file: Option<PathBuf>,
    /// The card counts as in use from this load on; 0 turns the check off.
    gpu_busy_pct: i64,
    /// Tell users whether someone is at the PC, so they can prefer another one.
    pub show_presence: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self { flag_file: None, gpu_busy_pct: 0, show_presence: true }
    }
}

/// Checks in a row (one every 5 s) before it counts as in use, and as free again.
const BUSY_CHECKS: u32 = 3;
const FREE_CHECKS: u32 = 24;
const FREE_BELOW_PCT: i64 = 15;

/// How long the owner waits for a request that is being answered.
const FINISH_WITHIN: Duration = Duration::from_secs(15);

/// Counts checks, so a short peak changes nothing.
#[derive(Default)]
struct Watch {
    high: u32,
    low: u32,
    gpu_busy: bool,
}

impl Watch {
    /// `load` is the card's load while no request of ours can be the cause.
    fn check(&mut self, config: &Config, claimed: bool, load: Option<i64>) -> Option<&'static str> {
        match load {
            Some(l) if config.gpu_busy_pct > 0 && l >= config.gpu_busy_pct => {
                (self.high, self.low) = (self.high + 1, 0)
            }
            Some(l) if l < FREE_BELOW_PCT => (self.high, self.low) = (0, self.low + 1),
            _ => {}
        }
        if self.high >= BUSY_CHECKS {
            self.gpu_busy = true;
        } else if self.low >= FREE_CHECKS {
            self.gpu_busy = false;
        }
        match (claimed, self.gpu_busy && config.gpu_busy_pct > 0) {
            (true, _) => Some("paused by the owner"),
            (false, true) => Some("graphics card in use by another program"),
            (false, false) => None,
        }
    }
}

fn claimed(flag: &Path) -> bool {
    match std::fs::read_dir(flag) {
        Ok(mut files) => files.next().is_some(),
        Err(_) => flag.exists(),
    }
}

pub async fn watch_for_ever(gateway: Arc<Gateway>) {
    let config = &gateway.config;
    let mut watch = Watch::default();
    let mut waited = Duration::ZERO;
    loop {
        tokio::time::sleep(WATCH_EVERY).await;
        let claimed = config.owner.flag_file.as_deref().is_some_and(claimed) || gateway.eyes.paused();
        let load = gateway.eyes.gpus().await.first().map(|g| g.busy_pct);

        let mut live = gateway.live();
        let idle = if live.active == 0 { live.last_request.elapsed() } else { Duration::ZERO };
        let quiet = idle > Duration::from_secs(20) && gateway.engines.state() != State::Starting;
        let busy = watch.check(&config.owner, claimed, load.filter(|_| quiet));
        if busy != live.busy {
            log(&format!("owner: {}", busy.unwrap_or("not using the PC")));
        }
        live.busy = busy;
        // New requests are refused from here on; those running get a moment to finish.
        waited = if busy.is_some() { waited + WATCH_EVERY } else { Duration::ZERO };
        let for_owner = busy.is_some() && (live.active == 0 || waited > FINISH_WITHIN);
        // Still holding `live`, so no request can start in between.
        let over = live.loaded_until(config.idle_stop_minutes).is_some_and(|until| until <= std::time::Instant::now());
        if for_owner || !gateway.eyes.reachable() || (live.active == 0 && idle > Duration::ZERO && over) {
            gateway.engines.now().stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flag_is_a_file_or_a_folder_with_files() {
        let dir = fleet_common::files::temp_dir(&std::env::temp_dir(), "fleet-test-").unwrap();
        assert!(!claimed(&dir) && !claimed(&dir.join("pause")));
        std::fs::write(dir.join("pause"), "").unwrap();
        assert!(claimed(&dir) && claimed(&dir.join("pause")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_busy_card_counts_after_a_while_and_so_does_a_free_one() {
        let config = Config { gpu_busy_pct: 40, ..Default::default() };
        let mut w = Watch::default();
        let mut busy = |claimed, load| w.check(&config, claimed, load).is_some();
        assert!(!busy(false, Some(90)) && !busy(false, Some(90)) && !busy(false, None));
        assert!(busy(false, Some(90)));
        assert!(busy(false, Some(20)) && (1..FREE_CHECKS).all(|_| busy(false, Some(5))));
        assert!(!busy(false, Some(5)));
        assert!(busy(true, None) && !busy(false, None));
    }
}
