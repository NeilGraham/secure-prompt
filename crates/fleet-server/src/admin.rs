//! The admin's commands for accounts and model PCs.

use crate::{
    api::parse_quiet,
    audit, ca, fingerprint, finish, read,
    store::{Node, Store, User},
    token_key, usage,
};
use anyhow::{Context, Result, bail, ensure};
use fleet_common::{
    api::{Bundle, Invite},
    files,
    http::hyper::http::uri::Authority,
    sign::SigningKey,
    unix_now,
    wol::is_mac,
};
use pico_args::Arguments;
use std::path::{Path, PathBuf};

const INVITE_HOURS: i64 = 72;

fn name(args: &mut Arguments) -> Result<String> {
    plain_name(args.free_from_str().context("NAME")?)
}

/// Names appear in commands, files and messages, so only plain characters.
pub fn plain_name(name: String) -> Result<String> {
    let plain = name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    ensure!(plain && !name.is_empty() && !name.starts_with(['-', '.']) && name.len() <= 40, "bad name {name:?}");
    Ok(name)
}

fn list(s: &str) -> Vec<String> {
    s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect()
}

/// Applies the options given to a new or existing account.
fn set_user(user: &mut User, args: &mut Arguments) -> Result<()> {
    if let Some(logins) = args.opt_value_from_str::<_, String>("--ts-login")? {
        user.ts_logins = list(&logins);
    }
    if let Some(nodes) = args.opt_value_from_str::<_, String>("--nodes")? {
        user.nodes = (nodes != "all").then(|| list(&nodes));
    }
    if let Some(n) = args.opt_value_from_str("--max-devices")? {
        user.max_devices = n;
    }
    if let Some(wake) = args.opt_value_from_str::<_, String>("--wake")? {
        user.can_wake = match wake.as_str() {
            "yes" => true,
            "no" => false,
            _ => bail!("--wake takes yes or no"),
        };
    }
    Ok(())
}

/// Puts an account back to the start, with a new invite.
fn renew(user: &mut User) -> String {
    (user.codes, user.devices) = (vec![], vec![]);
    user.new_code(INVITE_HOURS * 3600)
}

fn print_invite(data: &Path, user: &str, code: String) -> Result<()> {
    let name = read(data, "server.name")?;
    let invite = Invite { server: read(data, "server.url")?, name, ca: fingerprint(data)?, user: user.into(), code };
    println!("Invite for {user}. It works once, within {INVITE_HOURS} hours:\n\n{invite}\n");
    println!("Whoever uses it first gets the account, so send it over an end-to-end encrypted messenger.");
    println!("They run `spr` and paste it. They add more computers themselves, without you.");
    Ok(())
}

pub fn user(data: &Path, args: &mut Arguments) -> Result<()> {
    let store = Store::open(data);
    let action = args.subcommand()?.unwrap_or_default();
    match action.as_str() {
        "list" => {
            finish(args)?;
            store.view()?.users.iter().for_each(|(name, u)| print_user(name, u));
            return Ok(());
        }
        "add" | "set" | "reset" | "disable" | "enable" | "unbind" | "delete" => {}
        _ => usage(),
    }
    let name = name(args)?;
    let invite = store.update(|state| {
        if action == "add" {
            ensure!(!state.users.contains_key(&name), "user {name} exists");
            state.users.insert(name.clone(), User { max_devices: 2, can_wake: true, ..Default::default() });
        }
        let user = state.users.get_mut(&name).with_context(|| format!("no user {name}"))?;
        let mut invite = None;
        match action.as_str() {
            "add" => {
                set_user(user, args)?;
                invite = Some(renew(user));
            }
            "set" => set_user(user, args)?,
            "reset" => invite = Some(renew(user)),
            "disable" => user.disabled = true,
            "enable" => user.disabled = false,
            "unbind" => match args.opt_free_from_str::<String>()? {
                None => (user.devices, user.codes) = (vec![], vec![]),
                Some(one) => {
                    let before = user.devices.len();
                    user.devices.retain(|d| d.name != one);
                    ensure!(user.devices.len() < before, "no computer called {one:?}; see \"user list\"");
                }
            },
            _ => drop(state.users.remove(&name)),
        }
        finish(args)?;
        state.revoke(&name); // tokens made under the old rules
        Ok(invite)
    })?;
    audit(data, &format!("user {action}"), &name)?;
    match invite {
        Some(code) => print_invite(data, &name, code)?,
        None => println!("ok"),
    }
    Ok(())
}

fn print_user(name: &str, u: &User) {
    let state = match (u.disabled, u.devices.is_empty()) {
        (true, _) => "disabled",
        (_, false) => "active",
        _ if u.codes.iter().any(|c| c.expires > unix_now()) => "invited",
        _ => "invite expired",
    };
    let nodes = u.nodes.as_ref().map_or("all".into(), |n| n.join(","));
    let devices: Vec<_> = u.devices.iter().map(|d| d.name.as_str()).collect();
    let wake = if u.can_wake { "yes" } else { "no" };
    println!("{name:<12} {state:<14} pcs={nodes} wake={wake} devices={}/{} {devices:?}", devices.len(), u.max_devices);
}

/// Applies the options given to a new or existing model PC; "" clears one.
fn set_node(node: &mut Node, args: &mut Arguments) -> Result<()> {
    let mut text = |flag| -> Result<Option<String>> { Ok(args.opt_value_from_str::<_, String>(flag)?) };
    if let Some(machine) = text("--machine")? {
        node.machine = machine;
    }
    for (flag, value) in [("--mac", &mut node.mac), ("--broadcast", &mut node.broadcast), ("--quiet", &mut node.quiet)]
    {
        if let Some(new) = text(flag)? {
            *value = (!new.is_empty()).then_some(new);
        }
    }
    ensure!(node.mac.as_deref().is_none_or(is_mac), "--mac looks like 02:00:00:00:00:01");
    ensure!(node.mac.is_some() == node.broadcast.is_some(), "waking needs both --mac and --broadcast");
    let bad_quiet = node.quiet.as_deref().is_some_and(|q| parse_quiet(q).is_none());
    ensure!(!bad_quiet, "--quiet looks like 23:00-07:00");
    Ok(())
}

pub fn node(data: &Path, args: &mut Arguments) -> Result<()> {
    let store = Store::open(data);
    match args.subcommand()?.as_deref() {
        Some("add") => {
            let out: PathBuf = args.value_from_str("--out")?;
            let address: Authority = args.value_from_str("--address")?;
            ensure!(address.port().is_some(), "--address looks like 100.64.0.21:8443");
            let listen = args.opt_value_from_str("--listen")?.unwrap_or_else(|| address.to_string());
            let name = name(args)?;
            let report_key = SigningKey::generate();
            let node = |args: &mut Arguments| {
                let mut node = Node {
                    machine: name.clone(),
                    address: address.to_string(),
                    mac: None,
                    broadcast: None,
                    quiet: None,
                    report_key: report_key.public(),
                };
                set_node(&mut node, args).map(|()| node)
            };
            let node = node(args)?;
            finish(args)?;
            let cert = ca::issue(&crate::ca(data)?, address.host())?;
            let bundle = Bundle {
                node: name.clone(),
                listen,
                server: read(data, "server.url")?,
                ca: fingerprint(data)?,
                cert_pem: cert.cert,
                key_pem: cert.key,
                report_key,
                token_key: token_key(data)?.public(),
            };
            store.update(|state| {
                ensure!(!state.nodes.contains_key(&name), "node {name} exists (remove it first to re-key)");
                files::write(&out, &serde_json::to_vec_pretty(&bundle)?).context("writing the bundle")?;
                state.nodes.insert(name.clone(), node);
                Ok(())
            })?;
            println!("node {name} registered; its bundle is in {}", out.display());
            println!("It contains private keys: copy it to that PC over SSH, then delete it here.");
        }
        Some("set") => {
            let name = name(args)?;
            store.update(|state| {
                set_node(state.nodes.get_mut(&name).with_context(|| format!("no node {name}"))?, args)?;
                finish(args)
            })?;
            println!("ok");
        }
        Some("remove") => {
            let name = name(args)?;
            finish(args)?;
            // Users limited to this node keep its name in their list: an empty list
            // must never turn into "all nodes".
            store.update(|state| state.nodes.remove(&name).map(drop).with_context(|| format!("no node {name}")))?;
            println!("ok");
        }
        Some("list") => {
            finish(args)?;
            for (name, n) in store.view()?.nodes {
                let or_dash = |v: Option<String>| v.unwrap_or("-".into());
                let (mac, broadcast, quiet) = (or_dash(n.mac), or_dash(n.broadcast), or_dash(n.quiet));
                println!(
                    "{name:<12} machine={} {} mac={mac} broadcast={broadcast} quiet={quiet}",
                    n.machine, n.address
                );
            }
        }
        _ => usage(),
    }
    Ok(())
}
