//! The user's program: runs Claude Code, opencode, Codex or pi with a model on a PC they trust.

mod account;
mod agent;
mod archive;
mod bench;
mod chats;
mod config;
mod doctor;
mod editable;
mod internet;
mod models;
mod noca;
mod pcs;
mod proxy;
mod run;
mod sandbox;
mod search;
mod server;
mod session;
mod setups;
mod ssh;
mod term;
mod tools;
mod ui;
mod usage;
mod vault;

use agent::Chat;
use anyhow::{Context, Result, bail, ensure};
use config::SshPc;
use editable::Editable;
use fleet_common::{VERSION, api::Invite, printable};
use pico_args::Arguments;
use run::{Mode, Options};
use server::Server;
use ssh::Ssh;
use std::{path::PathBuf, sync::Arc};

const USAGE: &str = "
Start
  spr                           the menu: choose a PC and start
  spr run claude|opencode|codex|pi [options] [FOLDER] [-- ARGUMENTS FOR THE TOOL]
                                start without the menu, in FOLDER (default: here)
  spr noca [--pc NAME] [--model NAME] [--context LENGTH] [-- ARGUMENTS FOR NOCA]
                                NVIDIA's agent for whole desktops, which you installed, with a
                                model of your PC; it runs outside spr's sandbox

Your PCs
  spr status                    your PCs and what they are doing
  spr wake NAME                 turn a PC on
  spr unload NAME               unload its models, unless someone else uses them or wants them kept
  spr bench NAME [--contexts] [--model NAME]
                                measure how fast its models write; with --contexts also how
                                they do with longer contexts (takes a while)
  spr keep [MINUTES|ask]        how long the model stays loaded after a session (0: unload it at
                                once); ask: ask each time, proposing the last time chosen
  spr limit [PERCENT|off] [--vram PERCENT|off] [--ram PERCENT|off]
                                how much of a PC's memory may be in use, such as 80; models
                                that would take more cannot be started

Servers and your computers
  spr join INVITE               join a server with the invite you were sent
  spr servers [leave NAME]      the servers this computer has joined
  spr add-computer [SERVER]     a code to use spr as yourself on another computer, too
  spr computers [remove NAME]   your computers; remove one that you lost

This computer
  spr install claude|opencode|codex|pi   download a tool
  spr update                    update the tools you have
  spr doctor                    check, and repair, what the sandbox needs
  spr passwd                    change your password
  spr usage                     your own record of requests (only on this computer)
  spr vault wipe                delete your encrypted history and this computer's key
  spr version                   the version of spr
  spr help                      this text

Options of spr run (without any: in the sandbox, no internet, encrypted history)
  --continue                    go on with the last chat in that folder
  --resume ID                   go on with this one (the menu lists them all)
  --pc NAME                     use this PC (default: the best one now)
  --model NAME                  if the PC has more than one model
  --context LENGTH              such as 64K or 256K (default: what is recommended there)
  --approve HOW                 manual, edits, plan, auto or bypass: what it may do without
                                asking (opencode: manual or bypass; codex: bypass in the sandbox,
                                manual, edits or bypass without it; pi: always bypass)
  --read-only                   it cannot change any file at all
  --edit PATH                   it can change only this file or folder of yours in FOLDER, with all
                                that is in it; can be given several times
  --keep PATH                   it cannot change this one; also inside one given with --edit
  --internet                    it can reach public websites; it sees no files of yours but the folder
  --online                      the tool itself may use the internet too, to download extensions,
                                plugins and language servers; this includes --internet. Not
                                recommended for claude and codex: they contact their makers
  --setup NAME                  start the tool in another way: pi has codemode; your own go in
                                setups.json
  --no-sandbox                  internet, all your files, and its chats are not encrypted
  --no-sandbox --my-settings    the same with your own settings, plugins and history
  --ssh HOST [--mac MAC]        a PC you have an SSH login to, without an invite
";

fn main() {
    term::take_given_password();
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    // What spr does for itself inside the sandbox runs before there are any threads.
    let result = match args.split_first() {
        Some((name, rest)) if name == "_probe" && rest == ["read-only"] => {
            std::process::exit(doctor::probe_read_only())
        }
        Some((name, rest)) if name == "_probe" && rest == ["files"] => std::process::exit(doctor::probe_files()),
        Some((name, rest)) if name == "_probe" && !rest.is_empty() => {
            std::process::exit(doctor::probe(&rest[0], &rest[1..]))
        }
        Some((name, rest)) if name.starts_with('_') && name != "_search" => sandbox::internal(name, rest).map(|()| 0),
        _ => main_async(args),
    };
    match result {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("spr: {e:#}");
            std::process::exit(1);
        }
    }
}

fn usage() -> ! {
    eprint!("Secure Prompt (spr) {VERSION}\n{USAGE}");
    std::process::exit(2)
}

#[tokio::main]
async fn main_async(args: Vec<String>) -> Result<i32> {
    // Everything after "--" is for the agent.
    let (own, extra) = match args.iter().position(|a| a == "--") {
        Some(at) => (args[..at].to_vec(), args[at + 1..].to_vec()),
        None => (args, vec![]),
    };
    if own.first().is_some_and(|a| a == "help") || own.iter().any(|a| a == "--help" || a == "-h") {
        print!("Secure Prompt (spr) {VERSION}\n{USAGE}");
        return Ok(0);
    }
    let mut args = Arguments::from_vec(own.into_iter().map(Into::into).collect());
    let command = args.subcommand()?.unwrap_or_default();
    match command.as_str() {
        "" if term::interactive() => {
            finish(args)?;
            return ui::menu().await;
        }
        "run" => {
            let (options, ssh) = run_options(&mut args, extra)?;
            finish(args)?;
            return run::run(options, ssh, None).await;
        }
        "noca" => {
            let ssh_pc = ssh_pc(&mut args)?;
            let options = noca::Options {
                pc: args.opt_value_from_str("--pc")?,
                ssh: ssh_pc,
                model: args.opt_value_from_str("--model")?,
                context: context(&mut args)?,
                ask: !args.contains("--no-ask"),
                extra,
            };
            finish(args)?;
            return noca::run(options, Ssh::default(), None).await;
        }
        "join" => {
            let invite = args.finish().iter().map(|a| a.to_string_lossy()).collect::<String>();
            join(invite.parse()?).await?;
            doctor::run().await?;
            println!("\nReady. Start in a project folder with `spr`, or `spr run claude`.");
        }
        "servers" => {
            let leave = name_after(&mut args, "leave")?;
            finish(args)?;
            servers(leave).await?;
        }
        "add-computer" => {
            let name: Option<String> = args.opt_free_from_str()?;
            finish(args)?;
            let (invite, minutes) = one_server(&*account::ask()?, name.as_deref())?.new_invite().await?;
            println!(
                "Run `spr` on the other computer and paste this within {minutes} minutes. It works once.\n\n{invite}"
            );
        }
        "computers" => {
            let remove = name_after(&mut args, "remove")?;
            finish(args)?;
            computers(remove).await?;
        }
        "status" => {
            finish(args)?;
            status().await?;
        }
        "passwd" => {
            finish(args)?;
            let account = account::ask()?;
            account.vault.set_password(&term::new_password()?)?;
            println!("Password changed on this computer.");
        }
        "bench" => {
            let (model, contexts) = (args.opt_value_from_str("--model")?, args.contains("--contexts"));
            let name: String = args.free_from_str().unwrap_or_else(|_| usage());
            finish(args)?;
            let (servers, direct) = reachable()?;
            let pc = pcs::choose(Some(&name), &servers, &direct, &Ssh::default()).await?;
            bench::run(pc, model, contexts).await?;
        }
        "unload" => {
            let name: String = args.free_from_str().unwrap_or_else(|_| usage());
            finish(args)?;
            let (servers, direct) = reachable()?;
            let (pcs, _) = pcs::list(&servers, &direct, &Ssh::default()).await;
            let pc =
                pcs.iter().find(|p| p.name == name).with_context(|| format!("there is no PC called {name} for you"))?;
            let names = pc.loaded.iter().map(|l| l.name.clone()).collect::<Vec<_>>().join(", ");
            let kept = pcs::keep(pc, &Ssh::default(), 0).await?;
            let names = if names.is_empty() { "The model".to_string() } else { names };
            println!("{}", pcs::kept_words(&pc.name, &names, 0, &kept));
        }
        "wake" => {
            let name: String = args.free_from_str().unwrap_or_else(|_| usage());
            finish(args)?;
            wake(&name).await?;
        }
        "keep" => {
            let what: Option<String> = args.opt_free_from_str()?;
            finish(args)?;
            match what.as_deref() {
                None => {}
                Some("ask") => config::remember(&config::Last { ask_after: Some(true), ..config::last() }),
                Some(n) => {
                    let minutes: u32 = n.parse().with_context(|| format!("not a number of minutes, or ask: {n}"))?;
                    ensure!(minutes <= config::MOST_KEEP_MINUTES, "at most {} minutes", config::MOST_KEEP_MINUTES);
                    let last = config::last();
                    config::remember(&config::Last { keep_minutes: Some(minutes), ask_after: Some(false), ..last });
                }
            }
            let minutes = match config::keep_minutes() {
                0 => "it is unloaded at once".to_string(),
                m => format!("it stays loaded {m} minutes"),
            };
            let ask = if config::ask_after() { "You are asked each time; proposed: " } else { "" };
            println!("After a session: {ask}{minutes}. The PC's owner can allow less.");
        }
        "limit" => {
            let (vram, ram) = (args.opt_value_from_fn("--vram", percent)?, args.opt_value_from_fn("--ram", percent)?);
            let both: Option<Option<u8>> = args.opt_free_from_fn(percent)?;
            finish(args)?;
            let mut last = config::last();
            let before = last.limits;
            last.limits.vram_pct = vram.or(both).unwrap_or(before.vram_pct);
            last.limits.ram_pct = ram.or(both).unwrap_or(before.ram_pct);
            if last.limits != before {
                config::remember(&last);
            }
            let show = |p: Option<u8>| p.map_or("no limit".into(), |p| format!("at most {p}% in use"));
            println!("Graphics memory: {}", show(last.limits.vram_pct));
            println!("RAM:             {}", show(last.limits.ram_pct));
            println!(
                "This is yours, for every PC. The owner of a PC can set a limit there, too; the stricter one counts."
            );
        }
        "install" => {
            let tool: tools::Tool = args.free_from_str::<String>().unwrap_or_else(|_| usage()).parse()?;
            finish(args)?;
            install(tool).await?;
        }
        "update" => {
            finish(args)?;
            update().await?;
        }
        "doctor" => {
            finish(args)?;
            doctor::run().await?;
        }
        "usage" => usage::print(),
        "vault" if args.subcommand()?.as_deref() == Some("wipe") => {
            if term::confirm("Delete your encrypted history and this computer's key? This cannot be undone.") {
                std::fs::remove_dir_all(config::vault_dir())?;
            }
        }
        "version" => println!("{VERSION} {}/{}", std::env::consts::OS, std::env::consts::ARCH),
        "_search" => search::serve(&args.free_from_str::<String>()?).await?,
        _ => usage(),
    }
    Ok(0)
}

/// "80", "80%" or "off".
fn percent(text: &str) -> Result<Option<u8>> {
    if text == "off" {
        return Ok(None);
    }
    let number = text.trim_end_matches('%').parse().ok().filter(|p| (1..=100).contains(p));
    number.map(Some).with_context(|| format!("not a percentage from 1 to 100, or off: {text}"))
}

/// The NAME in "leave NAME", if that is there.
fn name_after(args: &mut Arguments, word: &str) -> Result<Option<String>> {
    match args.opt_free_from_str::<String>()? {
        None => Ok(None),
        Some(w) if w == word => Ok(Some(args.free_from_str()?)),
        Some(w) => bail!("not understood: {w}"),
    }
}

/// Refuses anything on the command line that was not understood.
fn finish(args: Arguments) -> Result<()> {
    let left = args.finish();
    ensure!(left.is_empty(), "not understood: {}", left.join(" ".as_ref()).to_string_lossy());
    Ok(())
}

fn ssh_pc(args: &mut Arguments) -> Result<Option<SshPc>> {
    let (host, mac) = (args.opt_value_from_str("--ssh")?, args.opt_value_from_str("--mac")?);
    Ok(host.map(|host| SshPc { host, mac }))
}

fn context(args: &mut Arguments) -> Result<Option<u64>> {
    let given = args.opt_value_from_str::<_, String>("--context")?;
    given.map(|c| models::read_context(&c).with_context(|| format!("not a context length: {c}"))).transpose()
}

fn run_options(args: &mut Arguments, extra: Vec<String>) -> Result<(Options, Ssh)> {
    let my_settings = args.contains("--my-settings");
    let (read_only, online) = (args.contains("--read-only"), args.contains("--online"));
    let internet = args.contains("--internet") || online;
    let ask = !args.contains("--no-ask");
    let setup = args.opt_value_from_str("--setup")?.unwrap_or_default();
    let mode = match args.contains("--no-sandbox") {
        true if read_only => bail!("--read-only needs the sandbox"),
        true => Mode::Open { my_settings },
        false => Mode::Sandbox { read_only, internet },
    };
    ensure!(!mode.sandboxed() || !my_settings, "--my-settings works only with --no-sandbox");
    let chat = match (args.contains("--continue"), args.opt_value_from_str::<_, String>("--resume")?) {
        (true, None) => Chat::Last,
        (false, Some(id)) => Chat::one(&id)?,
        (false, None) => Chat::New,
        (true, Some(_)) => bail!("--continue and --resume do not go together"),
    };
    let (edit, keep): (Vec<String>, Vec<String>) = (args.values_from_str("--edit")?, args.values_from_str("--keep")?);
    ensure!(
        (edit.is_empty() && keep.is_empty()) || matches!(mode, Mode::Sandbox { read_only: false, .. }),
        "--edit and --keep need the sandbox, and do not go together with --read-only"
    );
    let ssh_pc = ssh_pc(args)?;
    let ssh = args.opt_value_from_str("--ssh-program")?.map_or_else(Ssh::default, Ssh);
    let pc = args.opt_value_from_str("--pc")?;
    let model = args.opt_value_from_str("--model")?;
    let context = context(args)?;
    let approval = args.opt_value_from_str::<_, String>("--approve")?.map(|a| a.parse()).transpose()?;
    let tool = args.free_from_str::<String>().unwrap_or_else(|_| usage()).parse()?;
    let dir = args.opt_free_from_str::<String>()?.unwrap_or(".".into());
    ensure!(!dir.starts_with('-'), "not understood: {dir}");
    let dir = std::path::absolute(PathBuf::from(dir))?;
    let editable = Editable::from_args(&dir, &edit, &keep)?;
    Ok((
        Options {
            tool,
            mode,
            pc,
            ssh: ssh_pc,
            model,
            context,
            approval,
            dir,
            editable,
            chat,
            online,
            setup,
            ask,
            extra,
        },
        ssh,
    ))
}

/// The servers' PCs need the password; those over SSH do not.
fn reachable() -> Result<(Vec<Arc<Server>>, config::Direct)> {
    let servers = if config::logins()?.is_empty() { vec![] } else { account::ask()?.servers.clone() };
    Ok((servers, config::direct()?))
}

async fn join(invite: Invite) -> Result<()> {
    println!("An invite for {} from the server \"{}\" ({}).", invite.user, invite.name, invite.server);
    let (user, name) = (invite.user.clone(), invite.name.clone());
    server::join(&account::ask()?.vault, invite).await?;
    println!("\nWelcome, {user}. This computer has joined {name}.");
    Ok(())
}

/// The server with this name, or the only one.
fn one_server(account: &account::Account, name: Option<&str>) -> Result<Arc<Server>> {
    let mut fitting = account.servers.iter().filter(|s| name.is_none_or(|n| n == s.login.name));
    let first = fitting.next().context("there is no such server here; `spr servers` lists them")?;
    ensure!(fitting.next().is_none(), "which server? `spr servers` lists them");
    Ok(first.clone())
}

async fn servers(leave: Option<String>) -> Result<()> {
    if config::logins()?.is_empty() {
        println!("None yet. Join one with `spr join INVITE`.");
        return Ok(());
    }
    let account = account::ask()?;
    if let Some(name) = leave {
        one_server(&account, Some(&name))?.leave().await?;
        println!("This computer has left {name}.");
        return Ok(());
    }
    for s in &account.servers {
        let state = match s.nodes().await {
            Ok(pcs) => format!("{} PCs", pcs.len()),
            Err(e) => format!("{e:#}"),
        };
        println!("{:<14} {} at {}: {state}", s.login.name, s.login.user, s.login.url);
    }
    Ok(())
}

async fn computers(remove: Option<String>) -> Result<()> {
    let account = account::ask()?;
    for s in &account.servers {
        for c in s.computers().await? {
            if remove.as_ref() == Some(&c.name) {
                s.remove_computer(&c.id).await?;
                println!("{}: removed {}", s.login.name, printable(&c.name));
            } else if remove.is_none() {
                println!("{:<14} {}{}", s.login.name, printable(&c.name), if c.this { "  (this one)" } else { "" });
            }
        }
    }
    Ok(())
}

async fn status() -> Result<()> {
    let (servers, direct) = reachable()?;
    let (pcs, trouble) = pcs::list(&servers, &direct, &Ssh::default()).await;
    pcs.iter().for_each(|p| println!("{}", p.line()));
    trouble.map_or(Ok(()), |t| Err(anyhow::anyhow!(t)))
}

async fn wake(name: &str) -> Result<()> {
    let (servers, direct) = reachable()?;
    let (pcs, _) = pcs::list(&servers, &direct, &Ssh::default()).await;
    let pc = pcs.iter().find(|p| p.name == name).with_context(|| format!("there is no PC called {name} for you"))?;
    if !pc.state.usable() {
        println!("Waking {name}. This can take a few minutes...");
        println!("{}", pcs::wake(pc, &Ssh::default()).await?.line());
    } else {
        println!("{}", pc.line());
    }
    Ok(())
}

async fn install(tool: tools::Tool) -> Result<()> {
    // The sandbox on Windows has its own copy, on the Linux side.
    #[cfg(windows)]
    if sandbox::problem().is_none() {
        println!("For the sandbox:");
        sandbox::system::inside(&config::home(), &["install".into(), tool.name().into()], None)?.status()?;
        println!("Without the sandbox:");
    }
    let release = tool.latest().await?;
    if tool.installed().is_some_and(|i| i.version == release.version) {
        println!("{} {} is the newest version.", tool.title(), release.version);
        return Ok(());
    }
    println!("Downloading {} {} ({} MB) from {}...", tool.title(), release.version, release.megabytes(), tool.source());
    release.install().await?;
    println!("Installed.");
    Ok(())
}

async fn update() -> Result<()> {
    tools::update().await?.iter().for_each(|line| println!("{line}"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Options> {
        let mut args = Arguments::from_vec(line.split_whitespace().map(Into::into).collect());
        let options = run_options(&mut args, vec!["-x".into()])?.0;
        finish(args).map(|()| options)
    }

    #[test]
    fn run_takes_its_options_in_any_order() {
        let o = parse("claude --no-sandbox . --pc gaming-pc --my-settings").unwrap();
        assert_eq!((o.tool, o.mode), (tools::Tool::Claude, Mode::Open { my_settings: true }));
        assert_eq!((o.pc.as_deref(), o.extra), (Some("gaming-pc"), vec!["-x".to_string()]));
        assert_eq!(parse("--no-sandbox claude").unwrap().mode, Mode::Open { my_settings: false });
        assert_eq!(
            parse("claude --read-only --internet").unwrap().mode,
            Mode::Sandbox { read_only: true, internet: true }
        );
        let o = parse("pi --online --setup codemode").unwrap();
        assert_eq!((o.mode, o.online), (Mode::Sandbox { read_only: false, internet: true }, true));
        assert_eq!((o.setup.as_str(), o.ask), ("codemode", true));
        let e = parse("claude --edit src --keep src/ui").unwrap().editable.unwrap();
        assert_eq!(e.words(9), "src; but not src/ui");
        assert_eq!(parse("claude").unwrap().editable, None);
        assert_eq!(parse("claude --approve bypass").unwrap().approval, Some(agent::Approval::Bypass));
        let o = parse("opencode --continue --ssh alice@192.0.2.1 --mac 02:00:00:00:00:01").unwrap();
        assert_eq!(
            (o.mode, o.chat, &o.extra[..]),
            (Mode::Sandbox { read_only: false, internet: false }, Chat::Last, &["-x".to_string()][..])
        );
        assert_eq!(o.ssh.unwrap().host, "alice@192.0.2.1");
    }

    #[test]
    fn limits_are_percentages() {
        assert_eq!(
            (percent("80").unwrap(), percent("75%").unwrap(), percent("off").unwrap()),
            (Some(80), Some(75), None)
        );
        assert!(["0", "101", "-5", "", "most"].iter().all(|p| percent(p).is_err()));
    }

    #[test]
    fn mistakes_are_not_ignored() {
        for line in [
            "vim",
            "claude --no-sandbx",
            "claude --my-settings",
            "claude . extra",
            "claude --pc",
            "claude --approve all",
            "claude --resume ../x",
            "codex --approve plan --resume a --continue",
            "claude --no-sandbox --read-only",
            "claude --no-sandbox --edit src",
            "claude --read-only --keep src",
            "claude --edit ../outside",
        ] {
            assert!(parse(line).is_err(), "{line}");
        }
    }
}
