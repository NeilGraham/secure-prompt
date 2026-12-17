//! Which files and folders of the project the agent can change, when that is neither all of
//! them nor none. The nearest rule above a path decides, so a folder passes its own on to
//! everything in it, also to what is made there later.

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Editable {
    /// The project folder itself.
    all: bool,
    /// Paths in it, with "/" between the names, that differ from what is around them.
    rules: BTreeMap<String, bool>,
}

/// What the menu remembers for a folder.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Selection {
    /// It was in use the last time, so it is proposed again.
    pub chosen: bool,
    pub paths: Editable,
}

/// What a folder or file is, with all that is in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Full,
    Partial,
    None,
}

/// A part of the project that the sandbox treats differently from what is around it.
#[cfg_attr(windows, allow(dead_code))]
#[derive(Debug, PartialEq)]
pub struct Part {
    pub path: PathBuf,
    pub editable: bool,
    /// It only has to stay where it is, because something protected is in it: if it could be
    /// moved away, another one could be put in its place.
    pub held: bool,
}

/// The folders above a path, the nearest first, without the project itself.
fn above(path: &str) -> impl Iterator<Item = &str> {
    path.rmatch_indices('/').map(|(at, _)| &path[..at])
}

impl Editable {
    /// Whether a path can be changed itself, as new files in a folder can be made. "" is the project.
    pub fn is(&self, path: &str) -> bool {
        self.rules.get(path).copied().unwrap_or_else(|| self.around(path))
    }

    fn around(&self, path: &str) -> bool {
        above(path).find_map(|p| self.rules.get(p)).copied().unwrap_or(self.all)
    }

    fn inside<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a String> {
        let within = move |p: &&String| path.is_empty() || p.strip_prefix(path).is_some_and(|r| r.starts_with('/'));
        self.rules.keys().filter(within)
    }

    pub fn state(&self, path: &str) -> State {
        match (self.inside(path).next().is_some(), self.is(path)) {
            (true, _) => State::Partial,
            (_, true) => State::Full,
            (_, false) => State::None,
        }
    }

    /// Sets a path and everything in it.
    pub fn set(&mut self, path: &str, editable: bool) {
        let inside: Vec<String> = self.inside(path).cloned().collect();
        for p in &inside {
            self.rules.remove(p);
        }
        self.rules.remove(path);
        if path.is_empty() {
            self.all = editable;
        } else if self.around(path) != editable {
            self.rules.insert(path.into(), editable);
        }
    }

    /// Off if all of it is on; else all of it on.
    pub fn toggle(&mut self, path: &str) {
        self.set(path, self.state(path) != State::Full);
    }

    /// The rules, what is around a path before what is in it.
    fn each(&self) -> impl Iterator<Item = (&str, bool)> {
        [("", self.all)].into_iter().chain(self.rules.iter().map(|(p, on)| (&p[..], *on)))
    }

    /// From the command line: paths to open, and paths to keep as they are. With only the
    /// latter, the rest can be changed.
    pub fn from_args(project: &Path, edit: &[String], keep: &[String]) -> Result<Option<Self>> {
        if edit.is_empty() && keep.is_empty() {
            return Ok(None);
        }
        let mut wanted = BTreeMap::new();
        for (path, on) in edit.iter().map(|p| (p, true)).chain(keep.iter().map(|p| (p, false))) {
            let before = wanted.insert(inner(project, path)?, on);
            ensure!(before.is_none_or(|b| b == on), "--edit and --keep do not go together for {path}");
        }
        let mut e = Self { all: edit.is_empty(), ..Self::default() };
        wanted.iter().for_each(|(path, on)| e.set(path, *on)); // in this order, folders come first
        Ok(Some(e))
    }

    /// The same as arguments, for the spr on the Linux side of Windows.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn args(&self) -> Vec<String> {
        let name = |p: &str| if p.is_empty() { ".".to_string() } else { p.to_string() };
        self.each().flat_map(|(p, on)| [if on { "--edit" } else { "--keep" }.into(), name(p)]).collect()
    }

    /// In words, at most so many paths.
    pub fn words(&self, most: usize) -> String {
        let list = |on: bool| {
            let all: Vec<&str> = self.rules.iter().filter(|(_, o)| **o == on).map(|(p, _)| &p[..]).collect();
            let more = if all.len() > most { format!(" and {} more", all.len() - most) } else { String::new() };
            (!all.is_empty()).then(|| all[..all.len().min(most)].join(", ") + &more)
        };
        match (self.all, list(true), list(false)) {
            (true, None, None) => "everything in the folder".into(),
            (false, None, None) => "nothing yet".into(),
            (true, None, Some(not)) => format!("everything but {not}"),
            (true, Some(on), Some(not)) => format!("everything but {not}; though {on}"),
            (false, Some(on), None) => on,
            (false, Some(on), Some(not)) => format!("{on}; but not {not}"),
            (true, Some(on), None) | (false, None, Some(on)) => on, // cannot be: rules only say what is different
        }
    }

    /// What the sandbox has to do inside the project, in order, and the paths that are not there
    /// any more. A path through a link is refused: it could lead out of the project.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn parts(&self, project: &Path) -> Result<(Vec<Part>, Vec<String>)> {
        let (mut parts, mut gone) = (BTreeMap::new(), vec![]);
        for (path, &on) in &self.rules {
            if !is_there(project, path)? {
                gone.push(path.clone());
                continue;
            }
            if !on {
                for p in above(path).filter(|p| self.is(p)) {
                    parts.entry(p.to_string()).or_insert((true, false)).1 = true;
                }
            }
            parts.entry(path.clone()).or_insert((on, false)).0 = on;
        }
        let part = |(path, (editable, held)): (String, (bool, bool))| Part { path: project.join(path), editable, held };
        Ok((parts.into_iter().map(part).collect(), gone))
    }

    pub fn whole(&self) -> bool {
        self.all
    }
}

/// A path in the project, as the rules name it.
fn inner(project: &Path, path: &str) -> Result<String> {
    let given = if cfg!(windows) { path.replace('\\', "/") } else { path.into() };
    let given = Path::new(&given);
    let given = given.strip_prefix(project).unwrap_or(given);
    let mut names = vec![];
    for c in given.components() {
        match c {
            Component::CurDir => {}
            Component::Normal(name) => names.push(name.to_str().context("a name that is not text")?),
            _ => bail!("{path} is not in {}", project.display()),
        }
    }
    let name = names.join("/");
    ensure!(name.is_empty() || is_there(project, &name)?, "there is no {name} in {}", project.display());
    Ok(name)
}

/// Whether a path is there, and is what it seems: no part of it a link.
fn is_there(project: &Path, path: &str) -> Result<bool> {
    let mut at = project.to_path_buf();
    for name in path.split('/') {
        at.push(name);
        match at.symlink_metadata() {
            Ok(m) if m.is_symlink() => bail!("{} is a link. Choose what it leads to instead.", at.display()),
            Ok(_) => {}
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Ok(false),
            Err(e) => return Err(e).with_context(|| at.display().to_string()),
        }
    }
    Ok(true)
}

/// Something in a folder of the project, to choose from.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub folder: bool,
    /// A link, or a name that is not text: it cannot have a rule of its own.
    pub fixed: bool,
}

/// What is in a folder: folders first, by name.
pub fn entries(dir: &Path) -> Vec<Entry> {
    let entry = |e: std::fs::DirEntry| {
        let kind = e.file_type().ok()?;
        let name = e.file_name();
        let fixed = kind.is_symlink() || name.to_str().is_none();
        Some(Entry { name: name.to_string_lossy().into_owned(), folder: kind.is_dir(), fixed })
    };
    let mut all: Vec<Entry> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(entry).collect();
    all.sort_by_key(|e| (!e.folder, e.name.to_lowercase()));
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use State::*;

    #[test]
    fn a_folder_passes_its_own_on() {
        let mut e = Editable::default();
        assert_eq!((e.state(""), e.state("src/a")), (None, None));
        e.toggle("src");
        assert_eq!((e.state("src"), e.state("src/a/b.rs"), e.state("docs"), e.state("")), (Full, Full, None, Partial));
        e.toggle("src/a");
        assert_eq!(
            (e.state("src"), e.state("src/a"), e.state("src/a/b.rs"), e.state("src/c")),
            (Partial, None, None, Full)
        );
        assert!(e.is("src") && !e.is("src/a/new"), "new files take after their folder");
        e.toggle("src/a/b.rs");
        assert_eq!((e.state("src/a"), e.state("src/a/b.rs")), (Partial, Full));
        // A partial folder becomes full, with all that is in it; then nothing of it is left.
        e.toggle("src");
        assert_eq!((e.state("src"), e.state("src/a"), e.rules.len()), (Full, Full, 1));
        e.toggle("src");
        assert_eq!(e, Editable::default());
        // Names that only start alike are not inside.
        e.toggle("a");
        e.toggle("ab");
        e.toggle("a");
        assert_eq!((e.state("a"), e.state("ab")), (None, Full));
        e.toggle("");
        assert_eq!((e.state(""), e.rules.len()), (Full, 0));
        e.toggle("ab");
        e.toggle("ab");
        assert_eq!(e.state(""), Full, "back as it was");
    }

    #[test]
    fn in_words() {
        let words = |on: &[&str], off: &[&str], all: bool| {
            let mut e = Editable { all, ..Editable::default() };
            on.iter().for_each(|p| e.set(p, true));
            off.iter().for_each(|p| e.set(p, false));
            e.words(2)
        };
        assert_eq!(words(&[], &[], false), "nothing yet");
        assert_eq!(words(&["a", "b", "c"], &["a/x"], false), "a, b and 1 more; but not a/x");
        assert_eq!(words(&[], &["a"], true), "everything but a");
    }

    #[cfg(unix)]
    #[test]
    fn what_the_sandbox_is_told() {
        let dir = fleet_common::files::temp_dir(&std::env::temp_dir(), "spr-test-").unwrap();
        std::fs::create_dir_all(dir.join("src/a/keep")).unwrap();
        std::os::unix::fs::symlink("/etc", dir.join("link")).unwrap();
        let args = |edit: &[&str], keep: &[&str]| {
            let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            Editable::from_args(&dir, &own(edit), &own(keep))
        };
        assert_eq!(args(&[], &[]).unwrap(), Option::None);
        for bad in ["../x", "/etc", "link", "link/hosts", "missing"] {
            assert!(args(&[bad], &[]).is_err(), "{bad}");
        }
        assert!(args(&["src"], &["./src/"]).is_err());
        let e = args(&["src"], &["src/a/keep"]).unwrap().unwrap();
        assert!(!e.whole());
        let part = |path: &str, editable, held| Part { path: dir.join(path), editable, held };
        let (parts, gone) = e.parts(&dir).unwrap();
        assert_eq!(parts, [part("src", true, true), part("src/a", true, true), part("src/a/keep", false, false)]);
        assert!(gone.is_empty());
        let own: Vec<String> = e.args();
        assert_eq!(own, ["--keep", ".", "--edit", "src", "--keep", "src/a/keep"]);
        assert_eq!(args(&["src"], &[".", "src/a/keep"]).unwrap().unwrap(), e);
        assert!(args(&[], &["src/a"]).unwrap().unwrap().whole());
        // What was chosen can be gone, or be something else by now.
        std::fs::remove_dir(dir.join("src/a/keep")).unwrap();
        assert_eq!(e.parts(&dir).unwrap().1, ["src/a/keep"]);
        std::os::unix::fs::symlink("/etc", dir.join("src/a/keep")).unwrap();
        assert!(e.parts(&dir).is_err());
        assert_eq!(
            entries(&dir).iter().map(|e| (&e.name[..], e.folder, e.fixed)).collect::<Vec<_>>(),
            [("src", true, false), ("link", false, true)]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
