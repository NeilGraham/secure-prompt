//! A folder's files as one compressed archive, and back.
//!
//! The agent controls what is in the folder, so links are never followed when
//! reading it, and an archive can never write outside the folder it is unpacked to.

use anyhow::{Result, ensure};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tar::{Archive, Builder, EntryType, Header};

pub struct Entry {
    modified: u64,
    kind: Kind,
}

#[derive(Clone, PartialEq, Debug)]
enum Kind {
    Dir,
    File { data: Vec<u8>, executable: bool },
    Link(PathBuf),
}

/// Limits, because the agent decides what is there and all of it goes through memory.
/// A chat is a few megabytes at most.
const LARGEST_FILE: u64 = 100 << 20;
const MOST_FILES: usize = 50_000;
const MOST_BYTES: u64 = 500 << 20;

/// Files and folders by relative path.
#[derive(Default)]
pub struct Tree(BTreeMap<PathBuf, Entry>);

/// Only paths made of plain names: not absolute, no "..".
fn inside(path: &Path) -> bool {
    path.components().all(|c| matches!(c, Component::Normal(_)))
}

impl Tree {
    /// Reads a folder. Anything but files, folders and links is left out.
    pub fn read(dir: &Path) -> Result<Self> {
        let mut tree = Tree::default();
        tree.add(dir, Path::new(""), &mut 0)?;
        Ok(tree)
    }

    fn add(&mut self, root: &Path, at: &Path, bytes: &mut u64) -> Result<()> {
        for entry in fs::read_dir(root.join(at))? {
            let entry = entry?;
            let (path, meta) = (at.join(entry.file_name()), entry.metadata()?); // of a link itself
            let kind = if meta.is_dir() {
                self.add(root, &path, bytes)?;
                Kind::Dir
            } else if meta.is_symlink() {
                Kind::Link(fs::read_link(entry.path())?)
            } else if meta.is_file() {
                let Ok(data) = read_file(&entry.path()) else { continue };
                *bytes += data.len() as u64;
                Kind::File { data, executable: executable(&meta) }
            } else {
                continue;
            };
            // Not later than now: a time from the future would win every merge.
            let modified = meta.modified()?.min(SystemTime::now());
            let modified = modified.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            self.0.insert(path, Entry { modified, kind });
            ensure!(*bytes <= MOST_BYTES && self.0.len() <= MOST_FILES, "there are too many files in it");
        }
        Ok(())
    }

    /// Adds what only `other` has, and takes its files where they are newer. Where one
    /// has a folder and the other a file, the folder stays: files inside it need it.
    pub fn merge(&mut self, other: Tree) {
        for (path, theirs) in other.0 {
            let take = self.0.get(&path).is_none_or(|ours| match (&ours.kind, &theirs.kind) {
                (Kind::Dir, _) => false,
                (_, Kind::Dir) => true,
                _ => ours.modified < theirs.modified,
            });
            if take {
                self.0.insert(path, theirs);
            }
        }
    }

    /// Every file with the time it changed.
    pub fn files(&self) -> impl Iterator<Item = (&Path, u64, &[u8])> {
        self.0.iter().filter_map(|(path, e)| match &e.kind {
            Kind::File { data, .. } => Some((&**path, e.modified, &data[..])),
            _ => None,
        })
    }

    pub fn keep(&mut self, wanted: impl Fn(&Path) -> bool) {
        self.0.retain(|path, _| wanted(path));
    }

    pub fn pack(&self) -> Result<Vec<u8>> {
        let mut tar = Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
        for (path, entry) in &self.0 {
            let mut h = Header::new_gnu();
            h.set_mtime(entry.modified);
            h.set_size(0);
            h.set_mode(0o600);
            match &entry.kind {
                Kind::Dir => {
                    h.set_entry_type(EntryType::Directory);
                    tar.append_data(&mut h, path, &[][..])?;
                }
                Kind::Link(target) => {
                    h.set_entry_type(EntryType::Symlink);
                    tar.append_link(&mut h, path, target)?;
                }
                Kind::File { data, executable } => {
                    h.set_size(data.len() as u64);
                    h.set_mode(if *executable { 0o700 } else { 0o600 });
                    tar.append_data(&mut h, path, &data[..])?;
                }
            }
        }
        Ok(tar.into_inner()?.finish()?)
    }

    pub fn unpack(data: &[u8]) -> Result<Self> {
        let mut tree = Tree::default();
        for entry in Archive::new(GzDecoder::new(data)).entries()? {
            let mut entry = entry?;
            let path = entry.path()?.into_owned();
            let kind = match entry.header().entry_type() {
                EntryType::Directory => Kind::Dir,
                EntryType::Symlink => Kind::Link(entry.link_name()?.unwrap_or_default().into_owned()),
                EntryType::Regular => {
                    let mut data = Vec::new();
                    entry.read_to_end(&mut data)?;
                    Kind::File { data, executable: entry.header().mode()? & 0o100 != 0 }
                }
                _ => continue,
            };
            tree.0.insert(path, Entry { modified: entry.header().mtime()?, kind });
        }
        Ok(tree)
    }

    /// Writes everything into a new, empty folder. Links come last, so nothing is
    /// ever written through one; those pointing out of the folder are dropped.
    pub fn write(&self, dir: &Path) -> Result<()> {
        let safe = |p: &&PathBuf| inside(p);
        for path in self.0.keys().filter(safe) {
            if let (Kind::Dir, p) = (&self.0[path].kind, dir.join(path)) {
                fleet_common::files::create_dir(&p)?;
            }
        }
        for path in self.0.keys().filter(safe) {
            let (entry, to) = (&self.0[path], dir.join(path));
            if let Kind::File { data, executable } = &entry.kind {
                fleet_common::files::write(&to, data)?;
                let file = fs::File::options().write(true).open(&to)?;
                file.set_modified(UNIX_EPOCH + Duration::from_secs(entry.modified))?;
                #[cfg(unix)]
                if *executable {
                    fs::set_permissions(&to, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
                }
                #[cfg(not(unix))]
                let _ = executable;
            }
        }
        #[cfg(unix)]
        for path in self.0.keys().filter(safe) {
            if let Kind::Link(target) = &self.0[path].kind
                && inside(target)
            {
                std::os::unix::fs::symlink(target, dir.join(path))?;
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
fn read_file(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::os::unix::fs::OpenOptionsExt;
    // Not through a link, and without waiting if it is a pipe by now.
    let f = fs::File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    let mut data = Vec::new();
    f.take(LARGEST_FILE + 1).read_to_end(&mut data)?;
    if data.len() as u64 > LARGEST_FILE { Err(std::io::ErrorKind::FileTooLarge.into()) } else { Ok(data) }
}

#[cfg(not(unix))]
fn read_file(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::new();
    fs::File::open(path)?.take(LARGEST_FILE).read_to_end(&mut data)?;
    Ok(data)
}

#[cfg(unix)]
fn executable(meta: &fs::Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o100 != 0
}

#[cfg(not(unix))]
fn executable(_: &fs::Metadata) -> bool {
    false
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn temp() -> PathBuf {
        fleet_common::files::temp_dir(&std::env::temp_dir(), "spr-test-").unwrap()
    }

    #[test]
    fn round_trip() {
        let (from, to) = (temp(), temp());
        fs::create_dir_all(from.join("a/b")).unwrap();
        fs::create_dir(from.join("empty")).unwrap();
        fs::write(from.join("a/b/f.txt"), "hello").unwrap();
        fs::write(from.join("a/run"), "#!").unwrap();
        fs::set_permissions(from.join("a/run"), fs::Permissions::from_mode(0o755)).unwrap();
        symlink("b/f.txt", from.join("a/good")).unwrap();
        symlink("/etc/passwd", from.join("a/absolute")).unwrap();
        symlink("../../x", from.join("a/up")).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(from.join("socket")).unwrap();

        Tree::unpack(&Tree::read(&from).unwrap().pack().unwrap()).unwrap().write(&to).unwrap();
        assert_eq!(fs::read_to_string(to.join("a/good")).unwrap(), "hello");
        assert_eq!(fs::metadata(to.join("a/run")).unwrap().permissions().mode() & 0o777, 0o700);
        assert!(to.join("empty").is_dir());
        for gone in ["a/absolute", "a/up", "socket"] {
            assert!(fs::symlink_metadata(to.join(gone)).is_err(), "{gone}");
        }
        fs::remove_dir_all(from).unwrap();
        fs::remove_dir_all(to).unwrap();
    }

    /// A folder filled by hostile hands: huge files are left out, too many refused.
    #[test]
    fn limits() {
        let dir = temp();
        fs::write(dir.join("chat"), "x").unwrap();
        fs::File::create(dir.join("huge")).unwrap().set_len(LARGEST_FILE + 1).unwrap();
        let future = SystemTime::now() + Duration::from_secs(1 << 30);
        fs::File::options().write(true).open(dir.join("chat")).unwrap().set_modified(future).unwrap();
        let tree = Tree::read(&dir).unwrap();
        assert_eq!(tree.0.keys().collect::<Vec<_>>(), [Path::new("chat")]);
        assert!(tree.0[Path::new("chat")].modified < future.duration_since(UNIX_EPOCH).unwrap().as_secs() - 1000);
        for i in 0..6 {
            fs::File::create(dir.join(format!("large-{i}"))).unwrap().set_len(LARGEST_FILE).unwrap();
        }
        assert!(Tree::read(&dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    /// An archive made by hostile hands.
    #[test]
    fn nothing_is_written_outside() {
        let top = temp();
        let (dir, outside) = (top.join("in"), top.join("out"));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(&outside).unwrap();
        let file = || Kind::File { data: b"x".into(), executable: false };
        let mut tree = Tree::default();
        for (path, kind) in [
            ("../out/up", file()),
            ("link", Kind::Link(outside.clone())),
            ("sub/../../out/dots", file()),
            ("ok", file()),
        ] {
            tree.0.insert(path.into(), Entry { modified: 1, kind });
        }
        tree.0.insert(outside.join("absolute"), Entry { modified: 1, kind: file() });
        tree.write(&dir).unwrap();
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        assert!(dir.join("ok").exists() && fs::symlink_metadata(dir.join("link")).is_err());
        fs::remove_dir_all(top).unwrap();
    }

    /// One session made a file where the other made a folder: it must still unpack.
    #[test]
    fn merging_a_file_with_a_folder() {
        let file = || Kind::File { data: b"x".into(), executable: false };
        let with_file = || Tree([("a".into(), Entry { modified: 9, kind: file() })].into());
        let with_folder = || {
            let dir = Entry { modified: 1, kind: Kind::Dir };
            Tree([("a".into(), dir), ("a/chat".into(), Entry { modified: 1, kind: file() })].into())
        };
        for (mut ours, theirs) in [(with_file(), with_folder()), (with_folder(), with_file())] {
            ours.merge(theirs);
            let dir = temp();
            ours.write(&dir).unwrap();
            assert!(dir.join("a/chat").is_file());
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn merging_keeps_the_newer_of_each() {
        let tree = |files: &[(&str, u64, &str)]| {
            Tree(
                files
                    .iter()
                    .map(|(p, modified, data)| {
                        (
                            p.into(),
                            Entry {
                                modified: *modified,
                                kind: Kind::File { data: data.as_bytes().into(), executable: false },
                            },
                        )
                    })
                    .collect(),
            )
        };
        let mut ours = tree(&[("both", 5, "ours"), ("newer", 1, "ours"), ("mine", 1, "ours")]);
        ours.merge(tree(&[("both", 4, "theirs"), ("newer", 2, "theirs"), ("yours", 1, "theirs")]));
        let got: Vec<_> = ours
            .0
            .iter()
            .map(|(p, e)| {
                (
                    p.to_str().unwrap(),
                    match &e.kind {
                        Kind::File { data, .. } => std::str::from_utf8(data).unwrap(),
                        _ => "",
                    },
                )
            })
            .collect();
        assert_eq!(got, [("both", "ours"), ("mine", "ours"), ("newer", "theirs"), ("yours", "theirs")]);
    }
}
