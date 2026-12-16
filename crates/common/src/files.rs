//! Files and folders that only their owner may read.

use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
};

fn private(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Writes a private file.
pub fn write(path: &Path, content: &[u8]) -> io::Result<()> {
    private(path)?.write_all(content)
}

/// Opens a private file to add to its end.
pub fn append(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Replaces a private file in one step, so a crash leaves the old or the new one.
pub fn replace(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut name = path.as_os_str().to_owned();
    name.push(".new");
    let new = PathBuf::from(name);
    let mut f = private(&new)?;
    f.write_all(content)?;
    f.sync_all()?;
    drop(f);
    fs::rename(new, path)
}

fn make_dir(path: &Path, with_parents: bool) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(with_parents);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Makes a private folder, and the ones above it if needed.
pub fn create_dir(path: &Path) -> io::Result<()> {
    make_dir(path, true)
}

/// Makes a new private folder with an unpredictable name.
pub fn temp_dir(parent: &Path, prefix: &str) -> io::Result<PathBuf> {
    create_dir(parent)?;
    let path = parent.join(format!("{prefix}{}", crate::hex(&crate::random::<8>())));
    make_dir(&path, false)?;
    Ok(path)
}

/// Waits for, and holds, the lock file; dropping the result releases it.
pub fn lock(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let f = options.open(path)?;
    f.lock()?;
    Ok(f)
}
