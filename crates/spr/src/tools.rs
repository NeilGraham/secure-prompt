//! The agents themselves, Claude Code, opencode, Codex and pi: spr keeps its own copies, apart
//! from any the user has. They come only from where their makers publish them, over
//! HTTPS, and must match the checksums published there.
//!
//! `curl` and `tar` do the fetching; every system spr runs on has them. So spr
//! itself has no code that talks to servers with ordinary (classical) certificates.

use crate::{agent, config};
use anyhow::{Context, Result, bail, ensure};
use fleet_common::files;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Claude,
    Opencode,
    Codex,
    Pi,
}

pub const ALL: [Tool; 4] = [Tool::Claude, Tool::Opencode, Tool::Codex, Tool::Pi];

/// A version that can be downloaded.
pub struct Release {
    tool: Tool,
    pub version: String,
    url: String,
    sha256: String,
    pub size: u64,
}

/// A copy on this computer.
#[derive(Clone)]
pub struct Installed {
    pub version: String,
    /// In a folder with everything that belongs to it.
    pub program: PathBuf,
}

impl std::str::FromStr for Tool {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        ALL.into_iter()
            .find(|t| t.name() == s)
            .with_context(|| format!("unknown tool {s:?} (claude, opencode, codex or pi)"))
    }
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Tool::Claude => "claude",
            Tool::Opencode => "opencode",
            Tool::Codex => "codex",
            Tool::Pi => "pi",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Tool::Claude => "Claude Code",
            Tool::Opencode => "opencode",
            Tool::Codex => "Codex",
            Tool::Pi => "pi",
        }
    }

    pub fn maker(self) -> &'static str {
        match self {
            Tool::Claude => "Anthropic",
            Tool::Opencode => "the opencode project",
            Tool::Codex => "OpenAI",
            Tool::Pi => "Earendil Works",
        }
    }

    /// Whether it is made to work with its maker's servers, and contacts them when it can.
    pub fn calls_its_maker(self) -> bool {
        matches!(self, Tool::Claude | Tool::Codex)
    }

    /// Where it is downloaded from.
    pub fn source(self) -> &'static str {
        match self {
            Tool::Claude => "downloads.claude.ai",
            Tool::Opencode => "github.com/anomalyco/opencode",
            Tool::Codex => "github.com/openai/codex",
            Tool::Pi => "github.com/earendil-works/pi",
        }
    }

    fn dir(self) -> PathBuf {
        config::data_dir().join("tools").join(self.name())
    }

    fn program(self) -> String {
        format!("{}{}", self.name(), std::env::consts::EXE_SUFFIX)
    }

    pub fn installed(self) -> Option<Installed> {
        let version = std::fs::read_to_string(self.dir().join("current")).ok()?;
        let dir = self.dir().join(version.trim());
        let program = dir.join(self.program());
        program.is_file().then(|| Installed { version: version.trim().into(), program })
    }

    /// The user's own copy, without the sandbox with their own settings.
    pub fn users_own(self) -> Option<PathBuf> {
        on_path(&self.program())
    }

    /// Looks up the version to install. Called only when the user asks for it.
    pub async fn latest(self) -> Result<Release> {
        match self {
            Tool::Claude => {
                const FROM: &str = "https://downloads.claude.ai/claude-code-releases";
                let version = fetch(&format!("{FROM}/stable")).await?.trim().to_string();
                plain_version(&version)?;
                let manifest = json(&format!("{FROM}/{version}/manifest.json")).await?;
                let platform = self.platform();
                let entry = &manifest["platforms"][&platform];
                let sha256 = entry["checksum"].as_str().with_context(|| format!("no version for {platform}"))?;
                let url = format!("{FROM}/{version}/{platform}/{}", self.program());
                let size = entry["size"].as_u64().unwrap_or(0);
                Ok(Release { tool: self, version, url, sha256: sha256.into(), size })
            }
            Tool::Opencode => {
                // Its own installer gets the newest version 1 from here too.
                let latest = json("https://registry.npmjs.org/opencode-ai/latest").await?;
                let version = latest["version"].as_str().context("no version")?.to_string();
                plain_version(&version)?;
                let ending = if cfg!(target_os = "linux") { "tar.gz" } else { "zip" };
                let file = format!("opencode-{}.{ending}", self.platform());
                self.on_github("anomalyco/opencode", &format!("tags/v{version}"), "v", &file).await
            }
            Tool::Codex => {
                let file = format!("codex-{}.tar.gz", codex_platform());
                self.on_github("openai/codex", "latest", "rust-v", &file).await
            }
            Tool::Pi => {
                let ending = if cfg!(windows) { "zip" } else { "tar.gz" };
                let file = format!("pi-{}.{ending}", self.platform());
                self.on_github("earendil-works/pi", "latest", "v", &file).await
            }
        }
    }

    /// A release on GitHub, which knows the checksum of each file.
    async fn on_github(self, project: &str, which: &str, prefix: &str, file: &str) -> Result<Release> {
        let release = json(&format!("https://api.github.com/repos/{project}/releases/{which}")).await?;
        let tag = release["tag_name"].as_str().context("no version")?;
        let version = tag.strip_prefix(prefix).with_context(|| format!("an unexpected version: {tag:.40?}"))?;
        plain_version(version)?;
        let assets = release["assets"].as_array().context("no files in the release")?;
        let asset = assets.iter().find(|a| a["name"] == file);
        let asset = asset.with_context(|| format!("release {version} has no {file} yet; try again later"))?;
        let sha256 = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).context("no checksum")?;
        Ok(Release {
            tool: self,
            url: format!("https://github.com/{project}/releases/download/{tag}/{file}"),
            version: version.into(),
            sha256: sha256.into(),
            size: asset["size"].as_u64().unwrap_or(0),
        })
    }

    /// This computer, in the words the maker uses.
    fn platform(self) -> String {
        let os = match std::env::consts::OS {
            "macos" => "darwin",
            "windows" if self == Tool::Claude => "win32",
            other => other,
        };
        let mut name = format!("{os}-{}", if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" });
        if self == Tool::Pi {
            return name; // there is one file for each system
        }
        #[cfg(target_arch = "x86_64")]
        if self == Tool::Opencode && !std::arch::is_x86_feature_detected!("avx2") {
            name += "-baseline";
        }
        // Systems without the usual C library, such as Alpine.
        let has = |p: &str| Path::new(p).exists();
        if os == "linux"
            && (has("/lib/ld-musl-x86_64.so.1") || has("/lib/ld-musl-aarch64.so.1"))
            && !has("/lib64/ld-linux-x86-64.so.2")
            && !has("/lib/ld-linux-aarch64.so.1")
        {
            name += "-musl";
        }
        name
    }
}

/// A program that the user has installed.
pub fn on_path(program: &str) -> Option<PathBuf> {
    let dirs = std::env::var_os("PATH")?;
    let found = std::env::split_paths(&dirs).map(|d| d.join(program)).find(|p| p.is_file());
    found.or_else(|| Some(config::home().join(".local/bin").join(program)).filter(|p| p.is_file()))
}

/// This computer, in the words of Codex' files. Its Linux version runs with any C library.
fn codex_platform() -> String {
    let system = match std::env::consts::OS {
        "macos" => "apple-darwin",
        "windows" => "pc-windows-msvc.exe",
        _ => "unknown-linux-musl",
    };
    format!("{}-{system}", std::env::consts::ARCH)
}

/// It becomes part of addresses and folder names.
fn plain_version(v: &str) -> Result<()> {
    let plain = v.starts_with(|c: char| c.is_ascii_digit())
        && v.len() < 40
        && v.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c));
    ensure!(plain, "that is not a version number: {v:.40?}");
    Ok(())
}

/// One of the system's own programs. On Windows by its full path: Git brings a `tar`
/// of its own, which cannot unpack zip files.
fn system(program: &str) -> Command {
    match std::env::var_os("SystemRoot").filter(|_| cfg!(windows)) {
        Some(root) => Command::new(PathBuf::from(root).join("System32").join(program)),
        None => Command::new(program),
    }
}

fn curl(url: &str, to: Option<&Path>) -> Command {
    let mut c = system("curl");
    // -q: no settings of the user's; HTTPS only, also after redirects.
    c.args(["-q", "--fail", "--silent", "--show-error", "--location", "--proto", "=https", "--proto-redir", "=https"]);
    c.args(["--connect-timeout", "20", "--retry", "2"]);
    if let Some(file) = to {
        c.arg("--output").arg(file);
    }
    c.args(["--", url]);
    c.stdin(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
    c
}

async fn run(mut command: Command, what: &str) -> Result<Vec<u8>> {
    let program = command.as_std().get_program().to_string_lossy().into_owned();
    let out = command.output().await.with_context(|| format!("`{program}` is needed and could not be started"))?;
    ensure!(out.status.success(), "{what}: {}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(out.stdout)
}

async fn fetch(url: &str) -> Result<String> {
    Ok(String::from_utf8(run(curl(url, None), "looking up the version").await?)?)
}

async fn json(url: &str) -> Result<Value> {
    serde_json::from_str(&fetch(url).await?).with_context(|| format!("unexpected answer from {url}"))
}

impl Release {
    fn partial(&self) -> PathBuf {
        self.tool.dir().join("download")
    }

    /// How much of it has arrived.
    pub fn downloaded(&self) -> u64 {
        std::fs::metadata(self.partial()).map_or(0, |m| m.len())
    }

    pub fn megabytes(&self) -> u64 {
        self.size / 1_000_000
    }

    /// Downloads, checks and unpacks it, then makes it the current version. An older
    /// one stays until the next update, because a session may be using it.
    pub async fn install(&self) -> Result<Installed> {
        let (tool, home) = (self.tool, self.tool.dir());
        files::create_dir(&home)?;
        let partial = self.partial();
        let _ = std::fs::remove_file(&partial);
        run(curl(&self.url, Some(&partial)), "downloading").await?;
        let file = partial.clone();
        let sum = tokio::task::spawn_blocking(move || std::fs::read(file).map(|b| fleet_common::sha256(&b))).await??;
        if !sum.eq_ignore_ascii_case(&self.sha256) {
            std::fs::remove_file(&partial)?;
            bail!("the download is damaged or was changed on the way; nothing was installed");
        }

        let work = files::temp_dir(&home, "new-")?;
        let result = self.unpack(&partial, &work).await;
        let _ = std::fs::remove_file(&partial);
        let dir = home.join(&self.version);
        let result = result.and_then(|()| {
            let _ = std::fs::remove_dir_all(&dir);
            Ok(std::fs::rename(&work, &dir)?)
        });
        if let Err(e) = result {
            let _ = std::fs::remove_dir_all(&work);
            return Err(e);
        }
        let before = tool.installed().map(|i| i.version);
        files::replace(&home.join("current"), self.version.as_bytes())?;
        for old in std::fs::read_dir(&home)?.flatten().filter(|e| e.path().is_dir()) {
            let name = old.file_name().to_string_lossy().into_owned();
            if name != self.version && Some(&name) != before.as_ref() {
                let _ = std::fs::remove_dir_all(old.path());
            }
        }
        tool.installed().context("the download does not contain the program")
    }

    async fn unpack(&self, from: &Path, to: &Path) -> Result<()> {
        let program = to.join(self.tool.program());
        match self.tool {
            Tool::Claude => std::fs::rename(from, &program)?,
            Tool::Opencode | Tool::Codex | Tool::Pi => {
                let mut tar = system("tar");
                tar.arg("-xf").arg(from).arg("-C").arg(to).stdin(Stdio::null());
                run(tar, "unpacking").await?;
            }
        }
        if self.tool == Tool::Codex {
            std::fs::rename(to.join(format!("codex-{}", codex_platform())), &program)?;
        }
        if self.tool == Tool::Pi {
            lift(&to.join("pi"), to)?;
        }
        #[cfg(unix)]
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        if self.tool == Tool::Opencode {
            fetch_ripgrep(&program, to).await?;
        }
        Ok(())
    }
}

/// Moves what is in a folder to the one above, where its own name may be in the way. For a pack
/// that has everything in such a folder already, or not.
fn lift(inner: &Path, to: &Path) -> Result<()> {
    if !inner.is_dir() {
        return Ok(());
    }
    let aside = to.join(".unpacked");
    std::fs::rename(inner, &aside)?;
    for entry in std::fs::read_dir(&aside)? {
        let entry = entry?;
        std::fs::rename(entry.path(), to.join(entry.file_name()))?;
    }
    Ok(std::fs::remove_dir(aside)?)
}

/// opencode downloads its search program on first use, which is impossible in the
/// sandbox, so let it do that now.
async fn fetch_ripgrep(opencode: &Path, dir: &Path) -> Result<()> {
    let work = dir.join("first-run");
    let project = work.join("project");
    files::create_dir(&project)?;
    let mut c = Command::new(opencode);
    c.args(["debug", "rg", "files", "--limit", "1"]).current_dir(&project).stdin(Stdio::null());
    c.env_clear().envs(agent::clean_env()).envs(agent::opencode_folders(&work)).kill_on_drop(true);
    run(c, "preparing opencode").await?;
    let rg = format!("rg{}", std::env::consts::EXE_SUFFIX);
    let fetched = work.join("cache/opencode/bin").join(&rg);
    if fetched.exists() {
        std::fs::rename(fetched, dir.join(rg))?;
    } // otherwise the system has one
    Ok(std::fs::remove_dir_all(work)?)
}

/// Gets newer versions of the tools that are installed, and says what it did.
pub async fn update() -> Result<Vec<String>> {
    let mut lines = vec![];
    for tool in ALL {
        let Some(have) = tool.installed() else {
            lines.push(format!("{} is not installed. It is downloaded when you first choose it.", tool.title()));
            continue;
        };
        let newest = tool.latest().await?;
        lines.push(if newest.version == have.version {
            format!("{} {} is the newest version.", tool.title(), have.version)
        } else {
            newest.install().await?;
            format!("{} was updated from {} to {}.", tool.title(), have.version, newest.version)
        });
    }
    // The sandbox on Windows has its own copies, on the Linux side.
    #[cfg(windows)]
    if crate::sandbox::problem().is_none() {
        let out = crate::sandbox::system::inside(&config::home(), &["update".into()], None)?.output()?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        lines.extend(text.lines().map(|l| format!("For the sandbox: {l}")));
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_can_have_the_name_of_its_folder() {
        let dir = files::temp_dir(&std::env::temp_dir(), "spr-test-").unwrap();
        files::create_dir(&dir.join("pi/docs")).unwrap();
        std::fs::write(dir.join("pi/pi"), "program").unwrap();
        lift(&dir.join("pi"), &dir).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("pi")).unwrap(), "program");
        assert!(dir.join("docs").is_dir() && !dir.join(".unpacked").exists());
        lift(&dir.join("pi"), &dir).unwrap(); // it is a file now, and stays
        assert!(dir.join("pi").is_file());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn versions_are_only_versions() {
        assert!(plain_version("2.1.345").is_ok() && plain_version("1.2.3-beta.1").is_ok());
        for bad in ["", "../x", "<html>", "1/2", "v1", "1 2"] {
            assert!(plain_version(bad).is_err(), "{bad}");
        }
    }
}
