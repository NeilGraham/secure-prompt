//! Starting an agent: choosing the PC, opening the way to it, and running the agent
//! in the sandbox or, when asked for, without one.

use crate::{
    account::{self, Account},
    agent::{self, Approval, Chat, Model},
    chats,
    config::{self, Direct, Login, SshPc},
    doctor,
    editable::Editable,
    models,
    pcs::{self, Pc},
    proxy::Proxy,
    sandbox, search,
    server::Server,
    session::{Session, seal_leftovers},
    setups,
    ssh::Ssh,
    term,
    tools::{Installed, Tool},
};
use anyhow::{Context, Result, bail, ensure};
use fleet_common::http::{self, Listener};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// History encrypted, and only the project can be changed, or with `read_only` not
    /// even that. Without `internet` it reaches nothing but the model; with it, public
    /// websites, and then it sees no other files of the user.
    Sandbox { read_only: bool, internet: bool },
    /// No sandbox: the internet and all files. `my_settings`: the user's own settings,
    /// plugins and history instead of separate ones.
    Open { my_settings: bool },
}

impl Mode {
    pub fn sandboxed(self) -> bool {
        !matches!(self, Mode::Open { .. })
    }
}

/// What to start. The command line and the menu both end up here.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub tool: Tool,
    pub mode: Mode,
    /// The PC's name; none takes the best one.
    pub pc: Option<String>,
    /// A PC to reach over SSH that is not in direct.json.
    pub ssh: Option<SshPc>,
    /// An entry of the PC's list, or only the model's family.
    pub model: Option<String>,
    /// The longest context to use; none for what is recommended.
    pub context: Option<u64>,
    /// None: the usual one for the tool and mode.
    pub approval: Option<Approval>,
    pub dir: PathBuf,
    /// Which parts of it can be changed, in the sandbox and without `read_only`; none: all.
    pub editable: Option<Editable>,
    pub chat: Chat,
    /// The tool itself may use the internet, where it has any.
    pub online: bool,
    /// How to start the tool, as `setups` names it; empty for the standard.
    pub setup: String,
    /// Ask afterwards whether the model stays loaded. The menu does that itself.
    pub ask: bool,
    /// Arguments for the agent itself.
    pub extra: Vec<String>,
}

const MODEL: &str = "qwen4"; // what the examples in this repository call it

/// Refuses folders that would hand the agent the whole home folder or spr's files.
fn check_project(dir: &Path) -> Result<()> {
    let within = |inner: &Path, outer: &Path| {
        let name = |p: &Path| {
            let p = sandbox::real(p);
            if cfg!(windows) { PathBuf::from(p.to_string_lossy().to_lowercase()) } else { p }
        };
        name(inner).starts_with(name(outer))
    };
    ensure!(!within(&config::home(), dir), "{} contains your home folder; choose a project folder", dir.display());
    for own in [config::dir(), config::data_dir()] {
        ensure!(!within(&own, dir) && !within(dir, &own), "{} is used by spr itself", dir.display());
    }
    Ok(())
}

/// The tool's program: spr's own copy, downloaded now if the user agrees.
async fn installed(tool: Tool) -> Result<Installed> {
    if let Some(i) = tool.installed() {
        return Ok(i);
    }
    ensure!(term::interactive(), "{} is not installed yet: run `spr install {}`", tool.title(), tool.name());
    let release = tool.latest().await.with_context(|| format!("looking for {}", tool.title()))?;
    println!(
        "{} {} is not installed yet. spr keeps its own copy, apart from any you have.",
        tool.title(),
        release.version
    );
    println!("It is made by {} and comes from {} ({} MB).", tool.maker(), tool.source(), release.megabytes());
    ensure!(term::confirm("Download it now?"), "{} is needed for this", tool.title());
    println!("Downloading...");
    release.install().await
}

/// Runs the agent and returns its exit code. `account` is what the menu has unlocked
/// already.
pub async fn run(o: Options, ssh: Ssh, account: Option<Arc<Account>>) -> Result<i32> {
    ensure!(o.dir.is_dir(), "{} is not a folder", o.dir.display());
    if let Some(a) = o.approval {
        ensure!(
            Approval::choices(o.tool, o.mode).contains(&a),
            "{} has no \"{}\" approval in this mode",
            o.tool.title(),
            a.name()
        );
    }
    setups::args(o.tool, &o.setup)?; // before anything is woken or loaded
    let secure = o.mode.sandboxed();
    let (direct, logins) = (config::direct()?, config::logins()?);
    let over_ssh = over_ssh(o.ssh.as_ref(), o.pc.as_deref(), &direct, &logins);
    if secure {
        check_project(&o.dir)?;
        doctor::set_up()?;
        #[cfg(windows)]
        {
            if let Some(to) = &over_ssh {
                awake(ssh.look(to).await, &ssh).await?; // from here: WSL is not on the local network
            }
            return run_in_wsl(&o, over_ssh, account.map(|a| a.password.clone()));
        }
    }
    let account = match account {
        Some(account) => Some(account),
        None if secure || (over_ssh.is_none() && !logins.is_empty()) => Some(account::ask()?),
        None => None, // no sandbox, over SSH, needs nothing of ours
    };
    let servers = account.as_ref().map_or(vec![], |a| a.servers.clone());
    let own = match o.mode {
        Mode::Open { my_settings: true } => o.tool.users_own(),
        _ => None,
    };
    let program = match own {
        Some(program) => program,
        None => installed(o.tool).await?.program,
    };

    let search = match o.mode {
        Mode::Sandbox { internet: true, .. } => Some(search::address().await),
        _ => None,
    };
    let which = Which { pc: o.pc.as_deref(), model: o.model.as_deref(), context: o.context };
    let (pc, proxy, model) = reach(which, over_ssh.as_ref(), &servers, &direct, &ssh, search).await?;
    let used = model.name.clone();
    let result = match (&account, o.mode) {
        (Some(a), Mode::Sandbox { .. }) => run_secure(&o, a, proxy.clone(), model, &program).await,
        (None, Mode::Sandbox { .. }) => bail!("the sandbox needs the encrypted history"),
        (_, Mode::Open { my_settings }) => run_open(&o, my_settings, proxy.clone(), model, &program).await,
    };
    afterwards(&pc, &ssh, o.ask, o.tool.title(), &used).await; // before the way there is closed
    proxy.close().await;
    result
}

/// The PC to reach over SSH, if it is one of those.
pub fn over_ssh(given: Option<&SshPc>, pc: Option<&str>, direct: &Direct, logins: &[Login]) -> Option<SshPc> {
    let first = pc.is_none() && logins.is_empty();
    given.or_else(|| direct.pcs.iter().find(|p| first || Some(&p.host[..]) == pc)).cloned()
}

/// What was asked for; the rest is chosen.
pub struct Which<'a> {
    pub pc: Option<&'a str>,
    pub model: Option<&'a str>,
    pub context: Option<u64>,
}

/// Chooses the PC and the model, and opens the way there. The model has no address yet.
pub async fn reach(
    which: Which<'_>,
    over_ssh: Option<&SshPc>,
    servers: &[Arc<Server>],
    direct: &Direct,
    ssh: &Ssh,
    search: Option<Option<String>>,
) -> Result<(Pc, Arc<Proxy>, Model)> {
    let pc = match over_ssh {
        Some(to) => awake(ssh.look(to).await, ssh).await?,
        None => pcs::choose(which.pc, servers, direct, ssh).await?,
    };
    let own = config::last().limits;
    let wanted = which.model.map(String::from).or_else(|| pc.usual_model(own).map(|m| m.name.clone()));
    let context = which.context.or_else(|| {
        let kind = models::pick(&pc.models, wanted.as_deref(), None)?.0;
        Some(pc.usual_context(&models::forms(&pc.models, &kind), own))
    });
    let picked = models::pick(&pc.models, wanted.as_deref(), context.filter(|c| *c > 0));
    ensure!(picked.is_some() || pc.models.is_empty() || which.model.is_none(), "{} has no such model", pc.name);
    if let Some((model, _)) = &picked
        && let Some(over) = pc.over(model, own)
    {
        bail!("{} cannot be loaded on {} now: it {over} (`spr limit` shows yours)", model.name, pc.name);
    }
    let (proxy, context) = Proxy::open(&pc, ssh, search).await?;
    let (name, context) = match picked {
        Some((model, wanted)) => (model.name, if wanted > 0 { wanted } else { context }),
        None => (which.model.unwrap_or(MODEL).into(), which.context.map_or(context, |c| c.min(context))),
    };
    let model = Model { url: String::new(), key: proxy.key.clone(), name, context };
    eprintln!("Using {} on {}, {}K context.", model.name, proxy.pc, context / 1024);
    Ok((pc, Arc::new(proxy), model))
}

/// Whether the model stays loaded after the session, as asked or as set.
pub async fn afterwards(pc: &Pc, ssh: &Ssh, ask: bool, tool: &str, model: &str) {
    let mut minutes = config::keep_minutes();
    if config::ask_after() && !ask {
        minutes = config::keep_at_least(minutes); // until the menu has the answer
    } else if config::ask_after()
        && term::interactive()
        && let Some(chosen) = term::ask_keep(tool, model, &pc.name, minutes)
    {
        if chosen > 0 && chosen != minutes {
            config::remember(&config::Last { keep_minutes: Some(chosen), ..config::last() });
        }
        minutes = chosen;
    }
    match tokio::time::timeout(Duration::from_secs(20), pcs::keep(pc, ssh, minutes)).await {
        Ok(Ok(kept)) => eprintln!("{}", pcs::kept_words(&pc.name, model, minutes, &kept)),
        Ok(Err(e)) => eprintln!("{} could not be told what to do with the model: {e:#}", pc.name),
        Err(_) => eprintln!("{} did not answer; the model unloads when its time is up.", pc.name),
    }
}

fn approval(o: &Options) -> Approval {
    o.approval.unwrap_or(Approval::usual(o.tool, o.mode))
}

async fn awake(pc: Pc, ssh: &Ssh) -> Result<Pc> {
    if pc.state.usable() {
        return Ok(pc);
    }
    ensure!(pc.state == pcs::State::Off, "{} is {}", pc.name, pc.state.words());
    eprintln!("{} is off; waking it...", pc.name);
    pcs::wake(&pc, ssh).await
}

async fn run_secure(o: &Options, a: &Account, proxy: Arc<Proxy>, mut model: Model, program: &Path) -> Result<i32> {
    if seal_leftovers(&a.vault) > 0 {
        eprintln!("Stored the history of a session that had ended unexpectedly.");
    }
    let session = Session::start(&a.vault, o.tool)?;
    let search = proxy.search_address("{url}");
    let Mode::Sandbox { read_only, internet } = o.mode else { bail!("not a sandbox") };
    let editable = o.editable.as_ref().filter(|_| !read_only);
    let outcome = async {
        let (listener, port) = sandbox::listen(&session.root)?;
        model.url = format!("http://127.0.0.1:{port}");
        let server = tokio::spawn(http::serve(listener, None, move |req, _| proxy.clone().answer(req)));
        let search = search.map(|s| s.replace("{url}", &model.url));
        let around =
            agent::Around { read_only, editable: editable.cloned(), internet, online: o.online && internet, search };
        let start = agent::secure(o.tool, &model, approval(o), &around, &o.dir, &session.data())?;
        let mut env = start.env;
        let program_dir = program.parent().context("program folder")?;
        add_to_path(&mut env, program_dir);
        let mut job = sandbox::Job {
            program,
            program_dir,
            args: [start.args, o.chat.args(o.tool), setups::args(o.tool, &o.setup)?, o.extra.clone()].concat(),
            project: &o.dir,
            read_only,
            editable,
            internet,
            session: &session.root,
            port,
        };
        let can = if internet { "reaches public websites only" } else { "has no internet" };
        let edits = match editable {
            _ if read_only => "cannot change any file".into(),
            Some(e) => format!("can change only what you chose: {}", e.words(6)),
            None => "can change only this folder".into(),
        };
        eprintln!("SANDBOX: {} {can}, and {edits}.", o.tool.title());
        if o.online {
            eprintln!("{} itself may use the internet too, to download what it can be extended with.", o.tool.title());
        }
        if let Some(e) = editable {
            for path in e.parts(&sandbox::real(&o.dir))?.1 {
                eprintln!("{path} is not there any more, so your choice for it does not count.");
            }
        }
        let mut command = sandbox::command(&job)?;
        command.env_clear().envs(env.clone()).current_dir(&o.dir);
        let code = wait_for(command).await;
        if o.tool == Tool::Opencode {
            job.args = list_of_chats();
            if let Ok(mut ask) = sandbox::command(&job) {
                ask.env_clear().envs(env).current_dir(&o.dir);
                keep_list(ask, &session.data()).await;
            }
        }
        server.abort();
        let _ = server.await; // so that the proxy is ours alone again
        code
    }
    .await;
    // Whatever happened, what the agent wrote is kept.
    session.seal(&a.vault)?;
    outcome
}

async fn run_open(o: &Options, my_settings: bool, proxy: Arc<Proxy>, mut model: Model, program: &Path) -> Result<i32> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    model.url = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(http::serve(Listener::Tcp(listener), None, move |req, _| proxy.clone().answer(req)));
    let search = search::address().await;
    if search.is_none() {
        eprintln!("(No web search: no search service can be reached. Opening web pages still works.)");
    }
    let start = agent::open(o.tool, &model, my_settings, approval(o), search.as_deref(), o.online)?;
    let mut env = start.env;
    if let Some(dir) = program.parent().filter(|_| !my_settings) {
        add_to_path(&mut env, dir);
    }
    eprintln!("NO SANDBOX: the agent can use the internet and any file you can.");
    eprintln!("Pages it visits, searches and tools can see what it sends them.");
    let mut command = Command::new(program);
    command.args(start.args).args(o.chat.args(o.tool)).args(setups::args(o.tool, &o.setup)?).args(&o.extra);
    command.env_clear().envs(env.clone()).current_dir(&o.dir);
    let code = wait_for(command).await;
    if o.tool == Tool::Opencode && !my_settings {
        let mut ask = Command::new(program);
        ask.args(list_of_chats()).env_clear().envs(env).current_dir(&o.dir);
        keep_list(ask, &agent::open_dir(o.tool)).await;
    }
    server.abort();
    let _ = server.await;
    code
}

fn list_of_chats() -> Vec<String> {
    ["db", chats::OPENCODE_ASK, "--format", "json"].map(Into::into).into()
}

/// Keeps opencode's answer about its chats for the history. Without one, the list from
/// before stays.
async fn keep_list(ask: Command, dir: &Path) {
    let mut ask = tokio::process::Command::from(ask);
    ask.stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(15), ask.output()).await
        && serde_json::from_slice::<Vec<serde_json::Value>>(&out.stdout).is_ok()
    {
        let _ = fleet_common::files::write(&dir.join(chats::OPENCODE_LIST), &out.stdout);
    }
}

/// What came with the tool (opencode's search program) is found first.
fn add_to_path(env: &mut agent::Env, dir: &Path) {
    let path = env.iter().find(|(n, _)| n.eq_ignore_ascii_case("PATH")).map(|(_, v)| v.clone()).unwrap_or_default();
    env.retain(|(n, _)| !n.eq_ignore_ascii_case("PATH"));
    let dirs = std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&path));
    env.push(("PATH".into(), std::env::join_paths(dirs).unwrap_or(path.clone())));
}

/// Runs the agent in this terminal. Ctrl-C is for the agent, not for us: its files
/// must still be stored afterwards.
pub async fn wait_for(command: Command) -> Result<i32> {
    ignore_ctrl_c();
    let mut command = tokio::process::Command::from(command);
    let status = command.status().await.context("the agent could not be started")?;
    Ok(status.code().unwrap_or(1))
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn ignore_ctrl_c() {
    // SAFETY: sets a flag of this process. What we start inherits it, so the sandbox's
    // own helpers ignore Ctrl-C too, while the agents install a handler of their own.
    unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
}

#[cfg(windows)]
fn ignore_ctrl_c() {
    tokio::spawn(async { while tokio::signal::ctrl_c().await.is_ok() {} });
}

/// The sandbox on Windows: the same command, inside WSL2.
#[cfg(windows)]
fn run_in_wsl(o: &Options, over_ssh: Option<SshPc>, password: Option<String>) -> Result<i32> {
    let mut args: Vec<String> = vec!["run".into(), o.tool.name().into()];
    match (over_ssh, &o.pc) {
        (Some(pc), _) => {
            args.extend(["--ssh".into(), pc.host, "--ssh-program".into(), sandbox::system::ssh_for_wsl()?])
        }
        (None, Some(pc)) => args.extend(["--pc".into(), pc.clone()]),
        _ => {}
    }
    if let Some(model) = &o.model {
        args.extend(["--model".into(), model.clone()]);
    }
    if let Some(context) = o.context {
        args.extend(["--context".into(), context.to_string()]);
    }
    if let Mode::Sandbox { read_only, internet } = o.mode {
        args.extend(read_only.then(|| "--read-only".into()));
        args.extend(internet.then(|| "--internet".into()));
        args.extend(o.editable.iter().filter(|_| !read_only).flat_map(Editable::args));
    }
    if let Some(a) = o.approval {
        args.extend(["--approve".into(), a.name().into()]);
    }
    args.extend(o.online.then(|| "--online".into()));
    args.extend((!o.ask).then(|| "--no-ask".into()));
    if !o.setup.is_empty() {
        args.extend(["--setup".into(), o.setup.clone()]);
    }
    match &o.chat {
        Chat::New => {}
        Chat::Last => args.push("--continue".into()),
        Chat::One(id) => args.extend(["--resume".into(), id.clone()]),
    }
    args.push("--".into());
    args.extend(o.extra.iter().cloned());
    ignore_ctrl_c();
    Ok(sandbox::system::inside(&o.dir, &args, password.as_deref())?.status()?.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_home_folder_is_never_a_project() {
        let home = config::home();
        assert!(check_project(&home).is_err());
        assert!(check_project(home.parent().unwrap()).is_err());
        assert!(check_project(Path::new(if cfg!(windows) { "C:\\" } else { "/" })).is_err());
        assert!(check_project(&config::dir()).is_err());
        assert!(check_project(&config::dir().join("vault")).is_err());
        let project = fleet_common::files::temp_dir(&std::env::temp_dir(), "spr-test-").unwrap();
        assert!(check_project(&project).is_ok());
        std::fs::remove_dir(project).unwrap();
    }
}
