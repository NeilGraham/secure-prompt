//! The engines of this PC. Usually there is one. With several, such as Basalt and llama.cpp for
//! a model that Basalt does not know, only one runs at a time, because each fills the graphics
//! card: a request for a model of another one waits until nobody uses the first, and ends it.

use crate::engine::{Config, Engine, State};
use anyhow::{Context, Result, ensure};
use fleet_common::api::Model;
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{OwnedRwLockReadGuard, RwLock},
    time::timeout,
};

/// How long a request waits for those that use another engine.
const TURN_WAIT: Duration = Duration::from_secs(5 * 60);

pub struct Engines {
    all: Vec<Engine>,
    /// What all of them offer together.
    pub models: Vec<Model>,
    /// The one that runs, or ran last. Each request holds it until its reply ends.
    turn: Arc<RwLock<usize>>,
    /// The same, for those who only look.
    now: AtomicUsize,
}

/// Keeps the engine from being changed for another until dropped.
pub type InUse = OwnedRwLockReadGuard<usize>;

impl Engines {
    pub fn new(first: &Config, more: &[Config]) -> Result<Self> {
        let configs = || std::iter::once(first).chain(more);
        let (mut names, mut addresses) = (HashSet::new(), HashSet::new());
        for c in configs().filter(|_| !more.is_empty()) {
            ensure!(c.max_loaded_models == 1, "with more_engines, max_loaded_models has to be 1");
            ensure!(addresses.insert(&c.url), "two engines cannot both be at {}", c.url);
            ensure!(!c.models.is_empty(), "with more_engines, each needs its models");
            for m in &c.models {
                ensure!(names.insert(&m.name), "two engines cannot both have a model called {}", m.name);
            }
        }
        let read = |p: &PathBuf| std::fs::read_to_string(p).with_context(|| p.display().to_string());
        let key = |text: String| text.lines().next().unwrap_or("").trim().to_string();
        let all = configs().map(|c| Ok(Engine::new(c.clone(), key(read(&c.api_key_file)?)))).collect::<Result<_>>()?;
        let mut models = first.models.clone();
        // What is said for all models of the PC is the length of the first engine.
        models.extend(more.iter().flat_map(|c| {
            c.models.iter().map(|m| Model { context: if m.context > 0 { m.context } else { c.context }, ..m.clone() })
        }));
        Ok(Self { all, models, turn: Arc::default(), now: AtomicUsize::new(0) })
    }

    pub fn all(&self) -> &[Engine] {
        &self.all
    }

    /// The one that runs, or ran last.
    pub fn now(&self) -> &Engine {
        &self.all[self.now.load(Ordering::Relaxed)]
    }

    pub fn state(&self) -> State {
        self.now().state()
    }

    /// The engine with this model, or the one there is now, for as long as the second part is
    /// kept. If another one runs, it is ended once nobody uses it.
    pub async fn take(&self, model: Option<&str>) -> Result<(&Engine, InUse), &'static str> {
        let wanted = model.and_then(|m| self.all.iter().position(|e| e.offers(m)));
        let wait = async {
            let turn = self.turn.clone().read_owned().await;
            if wanted.is_none_or(|w| w == *turn) {
                return turn;
            }
            drop(turn);
            let mut turn = self.turn.clone().write_owned().await;
            if let Some(w) = wanted.filter(|w| *w != *turn) {
                self.all[*turn].end().await;
                *turn = w;
                self.now.store(w, Ordering::Relaxed);
            }
            turn.downgrade()
        };
        let turn = timeout(TURN_WAIT, wait).await.map_err(|_| "someone else is using another model on this PC")?;
        Ok((&self.all[*turn], turn))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn config(key: &std::path::Path, port: u16, model: &str, together: usize) -> Config {
        serde_json::from_value(serde_json::json!({
            "kind": "llama.cpp", "cmd": "/bin/sh", "args": ["-c", "sleep 62.9"], "dir": "/", "api_key_file": key,
            "url": format!("http://127.0.0.1:{port}"), "models": [{"name": model}], "context": 100 * port as u64,
            "max_loaded_models": together,
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn one_engine_runs_at_a_time() {
        let dir = fleet_common::files::temp_dir(&std::env::temp_dir(), "fleet-test-").unwrap();
        let key = dir.join("key");
        std::fs::write(&key, "secret\n").unwrap();
        let (a, b) = (config(&key, 7, "a", 1), config(&key, 8, "b", 1));
        assert!(Engines::new(&a, &[config(&key, 7, "b", 1)]).is_err(), "the same address");
        assert!(Engines::new(&a, &[config(&key, 8, "a", 1)]).is_err(), "the same name");
        assert!(Engines::new(&a, &[config(&key, 8, "b", 2)]).is_err(), "several loaded");
        assert!(Engines::new(&config(&key, 7, "a", 2), &[]).is_ok());

        let engines = Engines::new(&a, &[b]).unwrap();
        assert_eq!(engines.models.iter().map(|m| m.context).collect::<Vec<_>>(), [0, 800]);
        let (first, using) = engines.take(Some("a")).await.unwrap();
        first.start();
        assert_eq!(engines.state(), State::Starting);
        // While someone uses the first, nobody gets the second.
        let soon = Duration::from_millis(200);
        assert!(timeout(soon, engines.take(Some("b"))).await.is_err());
        assert!(timeout(soon, engines.take(None)).await.is_ok() && first.state() == State::Starting);
        drop(using);
        let (second, _using) = engines.take(Some("b")).await.unwrap();
        assert!(second.offers("b") && first.state() == State::Stopped, "ended although it was only starting");
        assert!(std::ptr::eq(engines.now(), second));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
