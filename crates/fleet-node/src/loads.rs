//! Which models the engine has loaded and what they take, and whether another one may be
//! loaded. Nothing of it is stored, and it never says whose requests they are.

use crate::{engine::State, gateway::Gateway};
use fleet_common::{
    api::{Gpu, Loaded, Machine, Model},
    room::{Memory, Room},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::Instant,
};

#[derive(Default)]
pub struct Loads {
    uses: Mutex<HashMap<String, Use>>,
    learned: Mutex<Learned>,
    /// Two models that are wanted at the same moment are looked at one after the other.
    gate: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Use {
    running: u32,
    /// One of those requests was let in, so the engine has it or is loading it.
    admitted: bool,
    last: Option<Instant>,
}

/// Graphics memory and ordinary memory, in MiB.
type Takes = (i64, i64);

/// What models take, for those whose configuration does not say.
#[derive(Default)]
struct Learned {
    /// In use before anything was loaded.
    idle: Option<Takes>,
    takes: HashMap<String, Takes>,
}

/// How the PC is now.
pub struct Look {
    pub gpus: Vec<Gpu>,
    pub machine: Option<Machine>,
    /// The one used last at the end.
    pub loaded: Vec<Loaded>,
}

impl Look {
    fn vram(&self) -> Option<Memory> {
        self.gpus.first().map(|g| Memory { used_mib: g.used_mib, total_mib: g.total_mib })
    }

    fn ram(&self) -> Option<Memory> {
        self.machine.as_ref().map(|m| Memory { used_mib: m.ram_used_mib, total_mib: m.ram_mib })
    }
}

/// A request that a model is answering, until it is dropped.
pub struct Using {
    loads: Arc<Loads>,
    model: String,
}

impl Drop for Using {
    fn drop(&mut self) {
        if let Some(u) = self.loads.uses().get_mut(&self.model) {
            (u.running, u.last) = (u.running - 1, Some(Instant::now()));
            u.admitted &= u.running > 0;
        }
    }
}

impl Learned {
    /// Takes note of what is in use. A model that was not loaded before takes what is in use
    /// more than without any, less what the others take.
    fn see(&mut self, stopped: bool, loaded: &[String], used: Option<Takes>) {
        let Some(used) = used else { return };
        if loaded.is_empty() {
            if stopped {
                self.idle = Some(used);
            }
            return;
        }
        let new: Vec<_> = loaded.iter().filter(|l| !self.takes.contains_key(*l)).collect();
        if let (&[new], Some(idle)) = (&new[..], self.idle) {
            let others = loaded.iter().filter_map(|l| self.takes.get(l)).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
            let rest = |used: i64, idle: i64, others: i64| (used - idle - others).max(0);
            self.takes.insert(new.clone(), (rest(used.0, idle.0, others.0), rest(used.1, idle.1, others.1)));
        }
    }
}

impl Loads {
    fn uses(&self) -> MutexGuard<'_, HashMap<String, Use>> {
        self.uses.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn learned(&self) -> MutexGuard<'_, Learned> {
        self.learned.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Notes a request for a model.
    pub fn using(self: &Arc<Self>, model: &str) -> Using {
        self.uses().entry(model.into()).or_default().running += 1;
        Using { loads: self.clone(), model: model.into() }
    }

    /// The model with what it takes: as configured, else as seen.
    pub fn known(&self, m: &Model) -> Model {
        let (vram, ram) = self.learned().takes.get(&m.name).copied().unwrap_or_default();
        let or = |said: i64, seen: i64| if said > 0 { said } else { seen };
        Model { vram_mib: or(m.vram_mib, vram), ram_mib: or(m.ram_mib, ram), ..m.clone() }
    }

    fn entry(&self, g: &Gateway, name: &str) -> Loaded {
        let offered = g.config.engine.models.iter().find(|m| m.name == name).cloned();
        let m = self.known(&offered.unwrap_or_else(|| Model { name: name.into(), ..Model::default() }));
        let running = self.uses().get(name).map_or(0, |u| u.running);
        Loaded { name: m.name, vram_mib: m.vram_mib, ram_mib: m.ram_mib, running }
    }

    pub async fn look(&self, g: &Gateway) -> Look {
        // First what is loaded, so that all of it is in the memory that is looked at next.
        let mut names = g.engine.loaded(g.api_key()).await;
        let (gpus, machine) = tokio::join!(g.eyes.gpus(), g.eyes.machine());
        let used = gpus.first().zip(machine.as_ref()).map(|(g, m)| (g.used_mib, m.ram_used_mib));
        self.learned().see(matches!(g.engine.state(), State::Stopped | State::Failed), &names, used);
        names.sort_by_key(|n| self.uses().get(n).and_then(|u| u.last));
        let loaded = names.iter().map(|n| self.entry(g, n)).collect();
        Look { gpus, machine, loaded }
    }

    /// Whether the model may be used now, within the limits of the PC's owner. One that is
    /// loaded always may, by several people at once. An error is a message for the user.
    pub async fn admit(&self, g: &Gateway, name: &str) -> Result<(), String> {
        let limits = g.config.limits;
        if limits.none() {
            return Ok(());
        }
        let Some(model) = g.config.engine.models.iter().find(|m| m.name == name) else {
            return Err("this PC does not offer such a model".into());
        };
        let _one_at_a_time = self.gate.lock().await;
        if self.uses().get(name).is_some_and(|u| u.admitted) {
            return Ok(());
        }
        let look = self.look(g).await;
        let (mut vram, mut ram, mut loaded) = (look.vram(), look.ram(), look.loaded);
        // What was let in a moment ago will take its part, too.
        let coming: Vec<String> = {
            let there = |n: &String| loaded.iter().any(|l| l.name == *n);
            self.uses().iter().filter(|(n, u)| u.admitted && !there(n)).map(|(n, _)| n.clone()).collect()
        };
        for l in coming.iter().map(|n| self.entry(g, n)) {
            vram.iter_mut().for_each(|m| m.used_mib += l.vram_mib);
            ram.iter_mut().for_each(|m| m.used_mib += l.ram_mib);
            loaded.push(l);
        }
        let room = Room { vram, ram, loaded: &loaded, together: g.config.engine.max_loaded_models };
        room.check(&self.known(model), limits).map_err(|over| format!("{name} cannot be loaded now: it {over}"))?;
        self.uses().entry(name.into()).or_default().admitted = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learns_what_a_model_takes() {
        let mut l = Learned::default();
        let names = |n: &[&str]| n.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        l.see(false, &names(&["early"]), Some((9000, 9000)));
        assert!(l.takes.is_empty(), "it was there before we looked");
        l.see(true, &[], Some((1000, 30_000)));
        l.see(false, &[], Some((15_000, 31_000))); // loading
        l.see(false, &names(&["a"]), Some((21_000, 40_000)));
        assert_eq!(l.takes["a"], (20_000, 10_000));
        l.see(false, &names(&["a"]), Some((25_000, 50_000)));
        assert_eq!(l.takes["a"], (20_000, 10_000), "the rest is somebody else's");
        l.see(false, &names(&["a", "b"]), Some((24_000, 41_000)));
        assert_eq!(l.takes["b"], (3_000, 1_000));
        l.see(false, &names(&["a", "b", "c"]), None);
        assert!(!l.takes.contains_key("c"));
    }

    #[test]
    fn requests_are_counted_until_they_end() {
        let loads = Arc::new(Loads::default());
        let (one, two) = (loads.using("a"), loads.using("a"));
        loads.uses().get_mut("a").unwrap().admitted = true;
        drop(one);
        assert!(loads.uses()["a"].admitted && loads.uses()["a"].running == 1);
        drop(two);
        assert!(!loads.uses()["a"].admitted && loads.uses()["a"].last.is_some());
    }
}
