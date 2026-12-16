//! The gateway's own log: starts, stops and errors, never anything about users.

use anyhow::{Context, Result};
use std::{fs::File, io::Write, path::Path, sync::OnceLock};

static FILE: OnceLock<File> = OnceLock::new();

pub fn to_file(path: &Path) -> Result<()> {
    let file = fleet_common::files::append(path).with_context(|| path.display().to_string())?;
    let _ = FILE.set(file);
    Ok(())
}

pub fn log(message: &str) {
    let time =
        time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).unwrap_or_default();
    let line = format!("{} {message}\n", time.get(..19).unwrap_or(""));
    let _ = match FILE.get() {
        Some(mut f) => f.write_all(line.as_bytes()),
        None => std::io::stderr().write_all(line.as_bytes()),
    };
}
