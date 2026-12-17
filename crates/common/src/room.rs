//! Whether a model still fits on a PC: what is in use there, what is loaded, and the limit that
//! the PC's owner or the user has set. The menu and the gateway both ask here, so that they
//! never disagree.

use crate::api::{Loaded, Model};
use serde::{Deserialize, Serialize};

/// How much of a PC's memory may be in use, in percent. None: no limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Limits {
    /// Of the graphics memory.
    pub vram_pct: Option<u8>,
    /// Of the ordinary memory.
    pub ram_pct: Option<u8>,
}

impl Limits {
    pub fn none(self) -> bool {
        self == Self::default()
    }

    /// The stricter of two, for each kind of memory.
    pub fn and(self, other: Self) -> Self {
        let least = |a: Option<u8>, b: Option<u8>| a.into_iter().chain(b).min();
        Self { vram_pct: least(self.vram_pct, other.vram_pct), ram_pct: least(self.ram_pct, other.ram_pct) }
    }

    pub fn valid(self) -> bool {
        [self.vram_pct, self.ram_pct].into_iter().flatten().all(|p| (1..=100).contains(&p))
    }
}

/// Memory in use, and all there is, in MiB.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Memory {
    pub used_mib: i64,
    pub total_mib: i64,
}

/// What is known about a PC's memory, and what is loaded in it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Room<'a> {
    pub vram: Option<Memory>,
    pub ram: Option<Memory>,
    /// The one used last at the end.
    pub loaded: &'a [Loaded],
    /// How many models the engine keeps loaded at the same time.
    pub together: usize,
}

/// Why a model does not fit.
#[derive(Clone, Debug, PartialEq)]
pub struct Over {
    pub graphics: bool,
    /// What would be in use with it.
    pub would_mib: i64,
    pub total_mib: i64,
    pub pct: u8,
}

impl std::fmt::Display for Over {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let gb = |mib: i64| (mib + 512) / 1024;
        let kind = if self.graphics { "graphics memory" } else { "RAM" };
        let (would, total, pct) = (gb(self.would_mib), gb(self.total_mib), self.pct);
        write!(f, "would fill {would} of {total} GB {kind}; the limit is {pct}%")
    }
}

impl<'a> Room<'a> {
    pub fn has(&self, model: &str) -> bool {
        self.loaded.iter().any(|l| l.name == model)
    }

    /// The models that the engine ends to make place for this one: those used longest ago.
    pub fn replaced(&self, model: &str) -> &'a [Loaded] {
        match self.has(model) {
            true => &[],
            false => {
                &self.loaded[..(self.loaded.len() + 1).saturating_sub(self.together.max(1)).min(self.loaded.len())]
            }
        }
    }

    /// Whether a model can be used within the limits. One that is loaded always can: that
    /// takes nothing more. Where it is not known what a model takes, nothing speaks against it.
    pub fn check(&self, model: &Model, limits: Limits) -> Result<(), Over> {
        if self.has(&model.name) {
            return Ok(());
        }
        let leaves = self.replaced(&model.name);
        let one = |graphics, memory: Option<Memory>, needs: i64, pct: Option<u8>, freed: i64| {
            let (Some(m), Some(pct), 1..) = (memory, pct, needs) else { return Ok(()) };
            let would_mib = (m.used_mib - freed).max(0) + needs;
            match would_mib * 100 > m.total_mib * pct as i64 {
                true => Err(Over { graphics, would_mib, total_mib: m.total_mib, pct }),
                false => Ok(()),
            }
        };
        one(true, self.vram, model.vram_mib, limits.vram_pct, leaves.iter().map(|l| l.vram_mib).sum())?;
        one(false, self.ram, model.ram_mib, limits.ram_pct, leaves.iter().map(|l| l.ram_mib).sum())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(name: &str, vram: i64, ram: i64) -> Model {
        Model { name: name.into(), vram_mib: vram * 1024, ram_mib: ram * 1024, ..Model::default() }
    }

    fn loaded(name: &str, vram: i64, ram: i64) -> Loaded {
        Loaded { name: name.into(), vram_mib: vram * 1024, ram_mib: ram * 1024, running: 0 }
    }

    fn room(vram: i64, ram: i64, loaded: &[Loaded], together: usize) -> Room<'_> {
        let memory = |used: i64, total: i64| Some(Memory { used_mib: used * 1024, total_mib: total * 1024 });
        Room { vram: memory(vram, 32), ram: memory(ram, 128), loaded, together }
    }

    const MOST: Limits = Limits { vram_pct: Some(80), ram_pct: Some(80) };

    #[test]
    fn a_limit_counts_what_is_in_use_already() {
        let m = model("a", 20, 10);
        assert_eq!(room(5, 40, &[], 1).check(&m, MOST), Ok(()));
        let over = room(6, 40, &[], 1).check(&m, MOST).unwrap_err();
        assert_eq!(over.to_string(), "would fill 26 of 32 GB graphics memory; the limit is 80%");
        assert_eq!(room(6, 40, &[], 1).check(&m, Limits::default()), Ok(()), "no limit");
        let over = room(5, 100, &[], 1).check(&m, MOST).unwrap_err();
        assert!(!over.graphics && over.to_string().contains("110 of 128 GB RAM"), "{over}");
        assert_eq!(room(31, 120, &[], 1).check(&model("unknown", 0, 0), MOST), Ok(()));
        assert_eq!(Room::default().check(&m, MOST), Ok(()), "nothing is known about the PC");
    }

    #[test]
    fn a_loaded_model_can_always_be_shared() {
        let there = [loaded("a", 20, 10)];
        assert_eq!(room(31, 127, &there, 1).check(&model("a", 20, 10), MOST), Ok(()));
    }

    #[test]
    fn another_model_comes_beside_it_or_in_its_place() {
        let there = [loaded("a", 20, 10)];
        let b = model("b", 10, 10);
        // In its place, where the engine keeps one.
        assert_eq!(room(22, 40, &there, 1).check(&b, MOST), Ok(()));
        assert_eq!(room(22, 40, &there, 1).replaced("b"), &there);
        // Beside it, the two are too much together, and a small one is not.
        assert_eq!(room(22, 40, &there, 2).check(&b, MOST).unwrap_err().would_mib, 32 * 1024);
        assert_eq!(room(22, 40, &there, 2).check(&model("c", 3, 10), MOST), Ok(()));
        assert!(room(22, 40, &there, 2).replaced("b").is_empty());
        // The one used longest ago goes.
        let two = [loaded("a", 20, 10), loaded("b", 4, 4)];
        assert_eq!(room(26, 40, &two, 2).replaced("c"), &two[..1]);
    }

    #[test]
    fn the_stricter_limit_counts() {
        let own = Limits { vram_pct: Some(90), ram_pct: None };
        assert_eq!(MOST.and(own), MOST);
        assert_eq!(own.and(Limits { vram_pct: Some(95), ram_pct: Some(70) }).ram_pct, Some(70));
        assert!(MOST.valid() && !Limits { vram_pct: Some(0), ram_pct: None }.valid() && Limits::default().none());
        assert!(serde_json::from_str::<Limits>(r#"{"vram": 80}"#).is_err(), "a typing mistake is no limit");
    }
}
