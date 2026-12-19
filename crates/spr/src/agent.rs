//! How Claude Code, opencode, Codex and pi are told to use the model, in each mode.

use crate::{config, editable::Editable, run::Mode, tools::Tool};
use anyhow::{Context, Result};
use fleet_common::files;
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

pub type Env = Vec<(OsString, OsString)>;

/// Where the model is and what it can take.
pub struct Model {
    pub url: String,
    pub key: String,
    pub name: String,
    pub context: u64,
}

/// What an agent is started with, besides the user's own arguments.
pub struct Start {
    pub env: Env,
    pub args: Vec<String>,
}

/// How much the agent does without asking. Each tool has some of these.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Approval {
    /// As in the user's own settings.
    Own,
    Manual,
    Edits,
    Plan,
    Auto,
    Bypass,
}

impl Approval {
    const ALL: [Approval; 6] = [Self::Own, Self::Manual, Self::Edits, Self::Plan, Self::Auto, Self::Bypass];

    /// What a tool offers in a mode.
    pub fn choices(tool: Tool, mode: Mode) -> &'static [Approval] {
        match (tool, mode) {
            (Tool::Claude, Mode::Open { my_settings: true }) => &Self::ALL,
            (Tool::Claude, Mode::Sandbox { read_only: true, .. }) => &[Self::Manual, Self::Auto, Self::Bypass],
            (Tool::Claude, _) => &[Self::Manual, Self::Edits, Self::Plan, Self::Auto, Self::Bypass],
            (Tool::Opencode, Mode::Open { my_settings: true }) => &[Self::Own, Self::Manual, Self::Bypass],
            (Tool::Opencode, _) => &[Self::Manual, Self::Bypass],
            // It asks only when its own sandbox stops it, and that does not work inside ours.
            (Tool::Codex, Mode::Sandbox { .. }) => &[Self::Bypass],
            (Tool::Codex, Mode::Open { my_settings: true }) => &[Self::Own, Self::Manual, Self::Edits, Self::Bypass],
            (Tool::Codex, _) => &[Self::Manual, Self::Edits, Self::Bypass],
            // It has no way to ask.
            (Tool::Pi, _) => &[Self::Bypass],
        }
    }

    /// What it is unless chosen. In the sandbox the agent can only harm the project, so
    /// it works by itself there; without one it asks.
    pub fn usual(tool: Tool, mode: Mode) -> Approval {
        match (tool, mode) {
            (_, Mode::Sandbox { .. }) | (Tool::Pi, _) => Self::Bypass,
            (_, Mode::Open { my_settings: true }) => Self::Own,
            (_, Mode::Open { my_settings: false }) => Self::Manual,
        }
    }

    /// On the command line, and in what the menu remembers.
    pub fn name(self) -> &'static str {
        match self {
            Self::Own => "own",
            Self::Manual => "manual",
            Self::Edits => "edits",
            Self::Plan => "plan",
            Self::Auto => "auto",
            Self::Bypass => "bypass",
        }
    }

    /// Claude Code's name for it.
    fn claude(self) -> Option<&'static str> {
        match self {
            Self::Own => None,
            Self::Manual => Some("manual"),
            Self::Edits => Some("acceptEdits"),
            Self::Plan => Some("plan"),
            Self::Auto => Some("auto"),
            Self::Bypass => Some("bypassPermissions"),
        }
    }

    fn claude_args(self) -> Vec<String> {
        self.claude().map_or(vec![], |mode| vec!["--permission-mode".into(), mode.into()])
    }

    /// opencode asks for nothing but leaving the folder unless it is told to.
    fn opencode(self) -> Value {
        match self {
            Self::Own => json!({}),
            Self::Bypass => json!({"external_directory": "allow"}),
            _ => json!({"bash": "ask", "edit": "ask", "external_directory": "ask"}),
        }
    }
}

/// Which chat to go on with.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Chat {
    #[default]
    New,
    /// The last one in the folder.
    Last,
    One(String),
}

impl Chat {
    /// The name of a chat comes from files that an agent wrote, and goes into a command.
    pub fn one(id: &str) -> Result<Self> {
        let plain = id.starts_with(|c: char| c.is_ascii_alphanumeric())
            && id.len() <= 100
            && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
        anyhow::ensure!(plain, "that is not the ID of a chat: {id:.40?}");
        Ok(Self::One(id.into()))
    }

    pub fn args(&self, tool: Tool) -> Vec<String> {
        let args = match (self, tool) {
            (Self::New, _) => vec![],
            (Self::Last, Tool::Codex) => vec!["resume", "--last"],
            (Self::Last, _) => vec!["--continue"],
            (Self::One(id), Tool::Claude) => vec!["--resume", id],
            (Self::One(id), Tool::Opencode | Tool::Pi) => vec!["--session", id],
            (Self::One(id), Tool::Codex) => vec!["resume", id],
        };
        args.into_iter().map(Into::into).collect()
    }
}

impl std::str::FromStr for Approval {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        let names = "manual, edits, plan, auto or bypass";
        Self::ALL.into_iter().find(|a| a.name() == s).with_context(|| format!("unknown: --approve {s} ({names})"))
    }
}

fn pair(name: &str, value: impl Into<OsString>) -> (OsString, OsString) {
    (name.into(), value.into())
}

fn env_without(drop: impl Fn(&str) -> bool) -> Env {
    std::env::vars_os().filter(|(name, _)| !drop(&name.to_string_lossy().to_uppercase())).collect()
}

/// The user's environment minus anything that could route traffic elsewhere, carry
/// real cloud credentials, or change what the agent does.
pub fn clean_env() -> Env {
    const PREFIXES: [&str; 10] =
        ["ANTHROPIC_", "OPENAI_", "CODEX_", "CLAUDE", "OPENCODE", "PI_", "AWS_", "GOOGLE_", "AZURE_", "GEMINI_"];
    const NAMES: [&str; 8] = [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "HF_TOKEN",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "SSH_AUTH_SOCK",
    ];
    let mut env =
        env_without(|n| n.ends_with("_PROXY") || PREFIXES.iter().any(|p| n.starts_with(p)) || NAMES.contains(&n));
    env.push(pair("DO_NOT_TRACK", "1"));
    env
}

/// Points every kind of model Claude Code knows at the one we have, and turns off
/// everything that would contact someone else, or with `online` only what nobody needs.
fn claude_env(m: &Model, online: bool) -> Env {
    let mut env: Env = [
        ("ANTHROPIC_BASE_URL", m.url.as_str()),
        ("ANTHROPIC_AUTH_TOKEN", &m.key),
        ("CLAUDE_CODE_MAX_CONTEXT_TOKENS", &m.context.to_string()),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
        ("DISABLE_TELEMETRY", "1"),
        ("DISABLE_ERROR_REPORTING", "1"),
        ("DISABLE_AUTOUPDATER", "1"),
        ("DISABLE_UPDATES", "1"),
        ("DISABLE_BUG_COMMAND", "1"),
        // Auto mode has each risky step checked, usually by Anthropic's servers. Without
        // them it would ask about every step, so let our model check.
        ("CLAUDE_CODE_AUTO_MODE_SERVER", "0"),
        ("ENABLE_TOOL_SEARCH", "false"), // llama.cpp rejects the blocks it produces
    ]
    .map(|(n, v)| pair(n, v))
    .into();
    if online {
        env.retain(|(n, _)| n != "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC");
    }
    env.extend(
        [
            "ANTHROPIC_MODEL",
            "ANTHROPIC_SMALL_FAST_MODEL",
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            "CLAUDE_CODE_SUBAGENT_MODEL",
            "CLAUDE_CODE_AUTO_MODE_MODEL",
        ]
        .map(|n| pair(n, &m.name)),
    );
    env
}

fn opencode_config(m: &Model) -> Value {
    let model = format!("home/{}", m.name);
    json!({
        "$schema": "https://opencode.ai/config.json",
        "provider": {"home": {
            "npm": "@ai-sdk/openai-compatible",
            "name": "Secure Prompt",
            "options": {"baseURL": format!("{}/v1", m.url), "apiKey": m.key},
            "models": {&m.name: {"name": m.name, "limit": {"context": m.context, "output": 32768}}},
        }},
        "model": model,
        "small_model": model,
        "share": "disabled",
        "autoupdate": false,
    })
}

/// Codex' settings, each with its value as JSON, which TOML understands for these kinds.
/// Everything that would contact OpenAI or GitHub, or stay running afterwards, is off.
/// With `online`, it may get plugins and what they need.
fn codex_settings(m: &Model, approval: Approval, online: bool) -> Vec<(String, Value)> {
    let mut all: Vec<(String, Value)> = [
        ("model", json!(m.name)),
        ("model_provider", json!("home")),
        ("model_context_window", json!(m.context)),
        ("model_providers.home.name", json!("Secure Prompt")),
        ("model_providers.home.base_url", json!(format!("{}/v1", m.url))),
        ("model_providers.home.env_key", json!(KEY)),
        ("model_providers.home.wire_api", json!("responses")),
        ("web_search", json!("disabled")), // runs on OpenAI's servers
        ("check_for_update_on_startup", json!(false)),
        ("analytics.enabled", json!(false)),
        ("feedback.enabled", json!(false)),
    ]
    .map(|(name, value)| (name.into(), value))
    .into();
    const OFF: [&str; 16] = [
        "api_key_model_discovery",
        "apps",
        "auth_elicitation",
        "browser_use",
        "browser_use_external",
        "computer_use",
        "daemon_auto_start",
        "daemon_updates",
        "enable_request_compression",
        "image_generation",
        "in_app_browser",
        "plugin_sharing",
        "plugins",
        "remote_plugin",
        "skill_mcp_dependency_install",
        "tool_suggest",
    ];
    const DOWNLOADS: [&str; 4] = ["plugins", "remote_plugin", "skill_mcp_dependency_install", "tool_suggest"];
    let off = OFF.into_iter().filter(|f| !online || !DOWNLOADS.contains(f));
    all.extend(off.map(|f| (format!("features.{f}"), json!(false))));
    let (policy, sandbox) = match approval {
        Approval::Own => return all,
        Approval::Bypass => ("never", "danger-full-access"),
        Approval::Edits => ("on-request", "workspace-write"),
        _ => ("on-request", "read-only"),
    };
    all.extend([("approval_policy".into(), json!(policy)), ("sandbox_mode".into(), json!(sandbox))]);
    all
}

/// The variable with the key for our proxy.
const KEY: &str = "SPR_KEY";

/// What Codex knows about its own models it has to be told about ours.
fn codex_model(m: &Model) -> Value {
    const ABOUT: &str = "You are Codex, a coding agent in the user's terminal. You and the user share one project folder.\n\n\
        - Work until the task is done: look at the files first, make the change, then run or test it.\n\
        - Change only what the task needs, in the style of the code around it. Never undo changes that are not yours.\n\
        - Prefer `rg` for searching. Edit files with short scripts or here-documents in the shell.\n\
        - Do not commit, push or delete unless the user asks for it.\n\
        - Say shortly what you are doing while you work. End with what changed, how you checked it, and what is open. \
        If something failed or was not checked, say so.";
    json!({"models": [{
        "slug": m.name, "display_name": m.name, "description": "On your PC", "base_instructions": ABOUT,
        "context_window": m.context, "input_modalities": ["text"], "truncation_policy": {"mode": "tokens", "limit": 10000},
        "shell_type": "unified_exec", "supports_parallel_tool_calls": true, "supports_reasoning_summaries": true,
        "supported_reasoning_levels": [], "support_verbosity": false, "experimental_supported_tools": [],
        "visibility": "list", "supported_in_api": true, "priority": 1,
    }]})
}

/// The part of Codex' settings in which it notes the folders that the user trusts.
fn trusted_folders(config: &str) -> String {
    let mut inside = false;
    let lines = config.lines().filter(|line| {
        if line.starts_with('[') {
            inside = line.starts_with("[projects.");
        }
        inside
    });
    lines.map(|line| format!("{line}\n")).collect()
}

/// Puts Codex' settings into a folder of its own.
fn codex_folder(dir: &Path, m: &Model, mut settings: Vec<(String, Value)>, keep: &str) -> Result<Env> {
    let catalog = dir.join("models.json");
    write_json(&catalog, &codex_model(m))?;
    settings.push(("model_catalog_json".into(), json!(catalog)));
    let lines = settings.iter().map(|(name, value)| format!("{name} = {value}\n")).collect::<String>();
    files::write(&dir.join("config.toml"), (lines + keep).as_bytes())?;
    Ok(vec![pair("CODEX_HOME", dir), pair(KEY, &m.key)])
}

fn codex_search(address: &str) -> Result<[(String, Value); 2]> {
    let (command, args) = search_tool(address)?;
    Ok([("mcp_servers.web.command".into(), json!(command)), ("mcp_servers.web.args".into(), json!(args))])
}

/// Our model, as pi wants a provider described. It finds the key in the environment.
fn pi_provider(m: &Model) -> Value {
    json!({
        "name": "Secure Prompt",
        "baseUrl": format!("{}/v1", m.url),
        "api": "openai-completions",
        "apiKey": format!("${KEY}"),
        "compat": {
            "supportsDeveloperRole": false, "supportsStore": false, "maxTokensField": "max_tokens",
            "sendSessionAffinityHeaders": true, // names the conversation, as the others do
        },
        "models": [{
            "id": m.name, "name": m.name, "reasoning": true, "input": ["text"],
            "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
            "contextWindow": m.context, "maxTokens": 32768,
        }],
    })
}

fn pi_search(address: &str) -> Result<Value> {
    let (command, args) = search_tool(address)?;
    Ok(json!({"command": command, "args": args, "description": "Searches the web"}))
}

/// The model by its exact name, also in a chat that was begun with another one.
fn pi_args(m: &Model) -> Vec<String> {
    ["--provider", "home", "--model", &m.name].map(Into::into).into()
}

/// Puts pi's settings into a folder of its own, and unless it is `online` keeps it from calling
/// its makers.
fn pi_folder(dir: &Path, m: &Model, search: Option<&str>, online: bool) -> Result<Env> {
    write_json(&dir.join("models.json"), &json!({"providers": {"home": pi_provider(m)}}))?;
    let servers = search.map(pi_search).transpose()?.map_or(json!({}), |web| json!({"web": web}));
    write_json(&dir.join("mcp.json"), &json!({"mcpServers": servers}))?;
    // The user may have changed the others.
    let path = dir.join("settings.json");
    let mut settings: Value =
        std::fs::read(&path).ok().and_then(|s| serde_json::from_slice(&s).ok()).unwrap_or_default();
    if !settings.is_object() {
        settings = json!({});
    }
    for (name, value) in [("defaultProvider", "home"), ("defaultModel", &m.name[..])] {
        settings[name] = value.into();
    }
    settings["enableAnalytics"] = false.into();
    write_json(&path, &settings)?;
    Ok(vec![
        pair("PI_CODING_AGENT_DIR", dir),
        // Not where a project's settings want them: they would not be kept, or not encrypted.
        pair("PI_CODING_AGENT_SESSION_DIR", dir.join("sessions")),
        // spr gets new versions of it.
        pair(if online { "PI_SKIP_VERSION_CHECK" } else { "PI_OFFLINE" }, "1"),
        pair(KEY, &m.key),
    ])
}

/// For pi with the user's own settings: a small extension that adds our model for this time.
fn pi_extension(m: &Model, search: Option<&str>) -> Result<String> {
    let web = match search {
        Some(address) => format!("  pi.registerMcpServer(\"web\", {});\n", pi_search(address)?),
        None => String::new(),
    };
    Ok(format!("export default (pi) => {{\n  pi.registerProvider(\"home\", {});\n{web}}};\n", pi_provider(m)))
}

/// Keeps all of opencode's own files under one folder.
pub fn opencode_folders(dir: &Path) -> Env {
    let mut env: Env = [
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_CACHE_HOME", "cache"),
        ("npm_config_cache", "cache/npm"),
    ]
    .map(|(name, sub)| pair(name, dir.join(sub)))
    .into();
    env.extend(
        ["AUTOUPDATE", "MODELS_FETCH", "LSP_DOWNLOAD", "DEFAULT_PLUGINS", "SHARE"]
            .map(|n| pair(&format!("OPENCODE_DISABLE_{n}"), "1")),
    );
    env
}

/// Lets opencode get language servers and plugins. Sharing chats and updating itself stay off.
fn opencode_online(env: &mut Env) {
    env.retain(|(n, _)| n != "OPENCODE_DISABLE_LSP_DOWNLOAD" && n != "OPENCODE_DISABLE_DEFAULT_PLUGINS");
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    if let Some(dir) = path.parent() {
        files::create_dir(dir)?;
    }
    Ok(files::write(path, &serde_json::to_vec_pretty(value)?)?)
}

/// For git where the user's own settings are hidden: only the name for commits.
fn git_name() -> Env {
    let mut env: Env = vec![pair("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" })];
    for (setting, what) in [("user.name", "NAME"), ("user.email", "EMAIL")] {
        let found = std::process::Command::new("git").args(["config", "--global", "--get", setting]).output().ok();
        let found = found.and_then(|o| String::from_utf8(o.stdout).ok()).unwrap_or_default();
        if !found.trim().is_empty() {
            env.push(pair(&format!("GIT_AUTHOR_{what}"), found.trim()));
            env.push(pair(&format!("GIT_COMMITTER_{what}"), found.trim()));
        }
    }
    env
}

/// Skips the questions a new installation asks; its login is replaced by our key.
fn claude_first_run(dir: &Path) -> Result<()> {
    let state = dir.join(".claude.json");
    if !state.exists() {
        write_json(&state, &json!({"hasCompletedOnboarding": true, "theme": "dark"}))?;
    }
    Ok(())
}

/// Skips the question whether to trust the folder: here it is the sandbox that keeps what is
/// in there from doing harm.
fn claude_trusts(dir: &Path, project: &Path) -> Result<()> {
    let path = dir.join(".claude.json");
    let mut state: Value = serde_json::from_slice(&std::fs::read(&path)?).unwrap_or(Value::Null);
    if !state.is_object() {
        return Ok(()); // not something to repair here
    }
    let folder = &mut state["projects"][&*project.to_string_lossy()];
    if folder.is_null() || folder.is_object() {
        folder["hasTrustDialogAccepted"] = true.into();
        write_json(&path, &state)?;
    }
    Ok(())
}

/// What the sandbox allows.
pub struct Around {
    pub read_only: bool,
    /// Only these parts of the project can be changed, if there is a choice.
    pub editable: Option<Editable>,
    pub internet: bool,
    /// The tool itself may use it too, to download what it can be extended with.
    pub online: bool,
    /// Where web search is found in there.
    pub search: Option<String>,
}

impl Around {
    /// Told to the agents, so that they do not waste time on what cannot work. It only
    /// informs them: the sandbox is what stops them.
    fn told(&self) -> String {
        let internet = match (self.internet, &self.search) {
            (false, _) => {
                "- **No internet:** no web search, web pages, downloads, package installs, remote git or APIs, and no \
                 DNS. A failed connection is not a fault to repair or try again.\n\
                 - **Do not start agents or tasks for research on the web.** They have no internet either and can only \
                 guess. Use the files here and what you know; say what you could not check, and ask the user for \
                 anything you need from outside. To install packages or push, ask the user to do it."
            }
            (true, search) => {
                let web = "- **Internet:** public websites over HTTPS only, through the proxy in HTTPS_PROXY, which most \
                           programs use by themselves. No SSH, no other protocols, and nothing on the local network.";
                return self.page(&match search {
                    Some(_) => format!("{web} Search with the tool \"search\" of the server \"web\"."),
                    None => format!("{web} There is no web search, so open pages by their address."),
                });
            }
        };
        self.page(internet)
    }

    fn page(&self, internet: &str) -> String {
        let chosen = self.editable.as_ref().map(|e| {
            format!(
                "- **Files:** the user chose what can be changed in the project folder: {}. Everything else there is \
                 read-only, and fails to change by any tool, command or program. Do not look for other ways; if a \
                 change is needed elsewhere, show it as a diff in your answer.{}",
                e.words(40),
                if self.internet { " The user's other files are hidden." } else { "" }
            )
        });
        let files = match (self.read_only, self.internet) {
            (false, _) if chosen.is_some() => chosen.as_deref().unwrap_or_default(),
            (true, _) => {
                "- **Read-only:** the project folder cannot be changed, by any tool, command or program. Do not try \
                 other ways, and do not plan or hand out work that edits files. Read, search, explain and review; show \
                 a wanted change as a diff in your answer. Programs that write into the project, such as builds, fail."
            }
            (false, true) => {
                "- **Files:** you see and can change the project folder. The user's other files are hidden."
            }
            (false, false) => {
                "- **Files:** only the project folder can be changed. Everything else is read-only or hidden."
            }
        };
        format!(
            "# Where you are: a sandbox\n\n\
             This holds for you and for every agent you start. Nothing in here can change it, so do not look for a way \
             around it.\n\n{internet}\n{files}\n\
             - **Scratch files** go in the folder that $TMPDIR names, or /tmp if it is not set. They are gone afterwards.\n"
        )
    }
}

/// A web search tool for the agent, as each of them wants it described.
fn search_tool(address: &str) -> Result<(String, Vec<String>)> {
    Ok((std::env::current_exe()?.to_string_lossy().into_owned(), vec!["_search".into(), address.into()]))
}

fn claude_search(address: &str) -> Result<[String; 2]> {
    let (command, args) = search_tool(address)?;
    let server = json!({"mcpServers": {"web": {"command": command, "args": args}}});
    Ok(["--mcp-config".into(), server.to_string()])
}

fn opencode_search(address: &str) -> Result<Value> {
    let (command, args) = search_tool(address)?;
    let command: Vec<String> = std::iter::once(command).chain(args).collect();
    Ok(json!({"web": {"type": "local", "command": command}}))
}

/// The sandbox: everything the agent keeps goes into `data`, which is sealed in the
/// vault afterwards, except the folders in `NOT_KEPT`.
pub fn secure(
    tool: Tool,
    m: &Model,
    approval: Approval,
    around: &Around,
    project: &Path,
    data: &Path,
) -> Result<Start> {
    let (mut env, mut args) = (clean_env(), vec![]);
    if around.internet {
        let proxy = m.url.replacen("http://", &format!("http://spr:{}@", m.key), 1);
        for name in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
            env.push(pair(name, &proxy));
        }
        for name in ["NO_PROXY", "no_proxy"] {
            env.push(pair(name, "127.0.0.1,localhost"));
        }
        env.extend(git_name());
    } else {
        env.push(pair("NO_PROXY", "*"));
    }
    let tmp = data.join("tmp");
    files::create_dir(&tmp)?;
    if cfg!(target_os = "macos") {
        // The system's own folder for these is not writable in the sandbox.
        env.push(pair("TMPDIR", &tmp));
        env.push(pair("CLAUDE_CODE_TMPDIR", &tmp));
    }
    match tool {
        Tool::Claude => {
            let dir = data.join("claude");
            let mut no = vec!["WebSearch"]; // runs on Anthropic's servers
            if !around.internet {
                no.push("WebFetch");
            }
            if around.read_only {
                no.extend(["Edit", "Write", "NotebookEdit"]);
            }
            let settings = json!({
                "permissions": {"deny": no},
                // The sandbox is what its warning about never asking recommends.
                "skipDangerousModePermissionPrompt": true,
                "skipWebFetchPreflight": true, // would ask Anthropic about every site
                "cleanupPeriodDays": 3650,
                "includeCoAuthoredBy": false,
                "enableAllProjectMcpServers": false,
            });
            write_json(&dir.join("settings.json"), &settings)?;
            claude_first_run(&dir)?;
            claude_trusts(&dir, project)?;
            env.push(pair("CLAUDE_CONFIG_DIR", &dir));
            env.push(pair("CLAUDE_CODE_IDE_SKIP_AUTO_INSTALL", "1"));
            env.extend(claude_env(m, around.online));
            args = approval.claude_args();
            args.push("--allow-dangerously-skip-permissions".into()); // lets Shift+Tab reach it
            // Agents that it starts do not get the first, but most get the second.
            let about = around.told();
            files::create_dir(&dir.join("rules"))?;
            files::write(&dir.join("rules/sandbox.md"), about.as_bytes())?;
            args.extend(["--append-system-prompt".into(), about]);
            if let Some(address) = &around.search {
                args.extend(claude_search(address)?);
            }
        }
        Tool::Opencode => {
            let mut config = opencode_config(m);
            config["permission"] = approval.opencode();
            if !around.internet {
                config["permission"]["webfetch"] = "deny".into();
            }
            if let Some(address) = &around.search {
                config["mcp"] = opencode_search(address)?;
            }
            if around.read_only {
                config["permission"]["edit"] = "deny".into();
            }
            let about = data.join("config/opencode/sandbox.md");
            files::create_dir(&data.join("config/opencode"))?;
            files::write(&about, around.told().as_bytes())?;
            config["instructions"] = json!([about]);
            write_json(&data.join("config/opencode/opencode.json"), &config)?;
            env.extend(opencode_folders(data));
            if around.online {
                opencode_online(&mut env);
            }
        }
        Tool::Codex => {
            let dir = data.join("codex");
            files::create_dir(&dir)?;
            let mut settings = codex_settings(m, approval, around.online);
            settings.push((format!("projects.{}.trust_level", json!(project)), json!("trusted")));
            if let Some(address) = &around.search {
                settings.extend(codex_search(address)?);
            }
            env.extend(codex_folder(&dir, m, settings, "")?);
            files::write(&dir.join("AGENTS.md"), around.told().as_bytes())?;
        }
        Tool::Pi => {
            env.extend(pi_folder(&data.join("pi"), m, around.search.as_deref(), around.online)?);
            args = pi_args(m);
            args.push("--approve".into()); // trusts the project's settings, as with the others
            args.extend(["--append-system-prompt".into(), around.told()]);
            if around.read_only {
                args.extend(["--exclude-tools", "edit,write"].map(String::from));
            }
        }
    }
    Ok(Start { env, args })
}

/// Whether something in the session's folder is worth keeping.
pub fn kept(path: &Path) -> bool {
    const NOT: [&str; 6] = ["tmp", "cache", "codex/.tmp", "codex/tmp", "codex/shell_snapshots", "pi/bin"];
    // Codex notes there where its chats are, and the next session has another folder. It
    // makes them again from the chats.
    let noted = ["codex/state_", "codex/logs_"];
    !NOT.iter().any(|dir| path.starts_with(dir)) && !noted.iter().any(|n| path.to_string_lossy().starts_with(n))
}

/// Without the sandbox: the internet, web search and all files. By default with settings and
/// history of its own, kept by spr; or with the user's. `online` is for the tool itself.
pub fn open(
    tool: Tool,
    m: &Model,
    my_settings: bool,
    approval: Approval,
    search: Option<&str>,
    online: bool,
) -> Result<Start> {
    let mut env = env_without(|n| {
        n.starts_with("ANTHROPIC_")
            || ["CLAUDE_CODE_OAUTH_TOKEN", "CLAUDECODE", "CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX"]
                .contains(&n)
            || n.starts_with("OPENAI_")
            || (!my_settings
                && (n == "CLAUDE_CONFIG_DIR"
                    || n == "CODEX_HOME"
                    || n.starts_with("OPENCODE")
                    || n.starts_with("PI_")
                    || n.starts_with("XDG_")))
    });
    // A proxy for the internet must not get the requests to ours.
    let direct = std::env::var("NO_PROXY").unwrap_or_default();
    env.push(pair("NO_PROXY", format!("127.0.0.1,localhost,{direct}").trim_end_matches(',')));
    let dir = open_dir(tool);
    let mut args = vec![];
    match tool {
        Tool::Claude => {
            let settings = json!({"skipWebFetchPreflight": true});
            args = approval.claude_args();
            if !my_settings {
                claude_first_run(&dir)?;
                env.push(pair("CLAUDE_CONFIG_DIR", dir));
            }
            env.extend(claude_env(m, online));
            if let Some(address) = search {
                args.extend(claude_search(address)?);
            }
            // Anthropic's web search runs on their servers and cannot work with another
            // model; "web" replaces it. Opening pages works, minus a check that would
            // ask Anthropic about every site.
            args.extend(["--settings".into(), settings.to_string(), "--disallowedTools=WebSearch".into()]);
        }
        Tool::Opencode => {
            let mut config = opencode_config(m);
            if approval != Approval::Own {
                config["permission"] = approval.opencode();
            }
            if !my_settings {
                files::create_dir(&dir)?;
                env.extend(opencode_folders(&dir));
                if online {
                    opencode_online(&mut env);
                }
            }
            if let Some(address) = search {
                config["mcp"] = opencode_search(address)?;
            }
            env.push(pair("OPENCODE_CONFIG_CONTENT", config.to_string()));
        }
        Tool::Codex => {
            let mut settings = codex_settings(m, approval, online);
            if let Some(address) = search {
                settings.extend(codex_search(address)?);
            }
            if my_settings {
                // Given for this time only, on top of the user's own.
                env.push(pair(KEY, &m.key));
                args.extend(settings.iter().flat_map(|(name, value)| ["-c".into(), format!("{name}={value}")]));
            } else {
                files::create_dir(&dir)?;
                let before = std::fs::read_to_string(dir.join("config.toml")).unwrap_or_default();
                env.extend(codex_folder(&dir, m, settings, &trusted_folders(&before))?);
            }
        }
        Tool::Pi => {
            args = pi_args(m);
            if my_settings {
                let extension = config::data_dir().join("open/pi-own/secure-prompt.js");
                files::create_dir(extension.parent().context("folder")?)?;
                files::write(&extension, pi_extension(m, search)?.as_bytes())?;
                args.extend(["--extension".into(), extension.to_string_lossy().into_owned()]);
                env.push(pair(KEY, &m.key));
            } else {
                env.extend(pi_folder(&dir, m, search, online)?);
            }
        }
    }
    Ok(Start { env, args })
}

/// What spr keeps without the sandbox.
pub fn open_dir(tool: Tool) -> PathBuf {
    config::data_dir().join("open").join(tool.name())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn going_on_with_a_chat() {
        assert!(Chat::one("--dangerously").is_err() && Chat::one("a b").is_err() && Chat::one("").is_err());
        let one = Chat::one("ses_1-a").unwrap();
        assert_eq!(one.args(Tool::Opencode), ["--session", "ses_1-a"]);
        assert_eq!(one.args(Tool::Codex), ["resume", "ses_1-a"]);
        assert_eq!(
            (one.args(Tool::Pi), Chat::Last.args(Tool::Pi)),
            (vec!["--session".to_string(), "ses_1-a".into()], vec!["--continue".to_string()])
        );
        assert_eq!(Chat::Last.args(Tool::Claude), ["--continue"]);
        assert!(Chat::New.args(Tool::Claude).is_empty());
    }

    #[test]
    fn codex_remembers_trusted_folders() {
        let config = "model = \"a\"\n[projects.\"/p\"]\ntrust_level = \"trusted\"\n\n[tui]\nx = 1\n";
        assert_eq!(trusted_folders(config), "[projects.\"/p\"]\ntrust_level = \"trusted\"\n\n");
        assert_eq!(trusted_folders("model = \"a\"\n"), "");
    }

    #[test]
    fn secure_mode_hides_the_web_and_names_only_our_model() {
        let dir = files::temp_dir(&std::env::temp_dir(), "spr-test-").unwrap();
        let m = Model { url: "http://127.0.0.1:1".into(), key: "k".into(), name: "qwen4".into(), context: 4096 };
        let mut around = Around { read_only: false, editable: None, internet: false, online: false, search: None };
        let start = secure(Tool::Claude, &m, Approval::Auto, &around, "/p".as_ref(), &dir).unwrap();
        let get = |name: &str| start.env.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.to_str().unwrap());
        assert_eq!(get("ANTHROPIC_BASE_URL"), Some("http://127.0.0.1:1"));
        assert_eq!(get("ANTHROPIC_DEFAULT_OPUS_MODEL"), Some("qwen4"));
        assert_eq!(get("CLAUDE_CONFIG_DIR"), dir.join("claude").to_str());
        let state: Value = serde_json::from_slice(&std::fs::read(dir.join("claude/.claude.json")).unwrap()).unwrap();
        assert!(state["projects"]["/p"]["hasTrustDialogAccepted"] == true && state["hasCompletedOnboarding"] == true);
        let told = std::fs::read_to_string(dir.join("claude/rules/sandbox.md")).unwrap();
        assert!(told.contains("No internet") && told.contains("only the project folder can be changed"));
        assert!(start.args.contains(&told));
        around.read_only = true;
        secure(Tool::Opencode, &m, Approval::Manual, &around, "/p".as_ref(), &dir).unwrap();
        let config = std::fs::read_to_string(dir.join("config/opencode/opencode.json")).unwrap();
        let config: Value = serde_json::from_str(&config).unwrap();
        assert_eq!(config["permission"]["edit"], "deny", "read-only");
        let told = std::fs::read_to_string(config["instructions"][0].as_str().unwrap()).unwrap();
        assert!(told.contains("No internet") && told.contains("**Read-only:**"));
        assert_eq!((&config["permission"]["webfetch"], &config["model"]), (&json!("deny"), &json!("home/qwen4")));
        // With the internet, everything but the model goes through the proxy.
        around = Around {
            read_only: false,
            editable: Some(Editable::default()),
            internet: true,
            online: false,
            search: Some("http://127.0.0.1:1/k".into()),
        };
        let start = secure(Tool::Claude, &m, Approval::Bypass, &around, "/p".as_ref(), &dir).unwrap();
        let get = |name: &str| start.env.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.to_str().unwrap());
        assert_eq!(
            (get("HTTPS_PROXY"), get("NO_PROXY")),
            (Some("http://spr:k@127.0.0.1:1"), Some("127.0.0.1,localhost"))
        );
        let told = std::fs::read_to_string(dir.join("claude/rules/sandbox.md")).unwrap();
        assert!(told.contains("public websites") && !told.contains("No internet"), "{told}");
        assert!(told.contains("the user chose what can be changed in the project folder: nothing yet"), "{told}");
        assert!(start.args.contains(&"--mcp-config".into()));
        secure(Tool::Codex, &m, Approval::Bypass, &around, "/p".as_ref(), &dir).unwrap();
        let config = std::fs::read_to_string(dir.join("codex/config.toml")).unwrap();
        for line in [
            "model_providers.home.base_url = \"http://127.0.0.1:1/v1\"\n",
            "features.plugins = false\n",
            "sandbox_mode = \"danger-full-access\"\n",
            "projects.\"/p\".trust_level = \"trusted\"\n",
        ] {
            assert!(config.contains(line), "{line} {config}");
        }
        assert!(std::fs::read_to_string(dir.join("codex/AGENTS.md")).unwrap().contains("public websites"));

        around.read_only = true;
        files::create_dir(&dir.join("pi")).unwrap();
        std::fs::write(dir.join("pi/settings.json"), r#"{"theme": "light", "defaultModel": "old"}"#).unwrap();
        let start = secure(Tool::Pi, &m, Approval::Bypass, &around, "/p".as_ref(), &dir).unwrap();
        let get = |name: &str| start.env.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.to_str().unwrap());
        assert_eq!((get("SPR_KEY"), get("PI_OFFLINE")), (Some("k"), Some("1")));
        // Only if the user says so do the tools themselves go online, and never to update or share.
        around.online = true;
        let names = |tool| -> Vec<String> {
            let start = secure(tool, &m, Approval::Bypass, &around, "/p".as_ref(), &dir).unwrap();
            start.env.iter().map(|(n, _)| n.to_string_lossy().into_owned()).collect()
        };
        let has = |tool, name: &str| names(tool).iter().any(|n| n == name);
        assert!(!has(Tool::Pi, "PI_OFFLINE") && has(Tool::Pi, "PI_SKIP_VERSION_CHECK"));
        assert!(!has(Tool::Opencode, "OPENCODE_DISABLE_LSP_DOWNLOAD") && has(Tool::Opencode, "OPENCODE_DISABLE_SHARE"));
        assert!(
            !has(Tool::Claude, "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC") && has(Tool::Claude, "DISABLE_TELEMETRY")
        );
        names(Tool::Codex);
        let config = std::fs::read_to_string(dir.join("codex/config.toml")).unwrap();
        assert!(!config.contains("features.plugins") && config.contains("analytics.enabled = false"));
        assert_eq!(get("PI_CODING_AGENT_DIR"), dir.join("pi").to_str());
        assert_eq!(start.args[..5], ["--provider", "home", "--model", "qwen4", "--approve"]);
        assert_eq!(start.args[start.args.len() - 2..], ["--exclude-tools", "edit,write"]);
        assert!(start.args.iter().any(|a| a.contains("public websites") && a.contains("**Read-only:**")));
        let read = |name: &str| -> Value {
            serde_json::from_slice(&std::fs::read(dir.join("pi").join(name)).unwrap()).unwrap()
        };
        let home = &read("models.json")["providers"]["home"];
        assert_eq!((&home["baseUrl"], &home["apiKey"]), (&json!("http://127.0.0.1:1/v1"), &json!("$SPR_KEY")));
        assert_eq!(home["models"][0]["contextWindow"], 4096);
        assert!(read("mcp.json")["mcpServers"]["web"]["command"].is_string());
        assert_eq!(
            (&read("settings.json")["theme"], &read("settings.json")["defaultModel"]),
            (&json!("light"), &json!("qwen4"))
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
