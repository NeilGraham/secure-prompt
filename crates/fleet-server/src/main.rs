//! The control server: accounts, tokens, the list of model PCs and Wake-on-LAN.
//! It never sees prompts; clients talk to the model PCs directly.

mod admin;
mod api;
mod ca;
mod store;

use anyhow::{Context, Result, ensure};
use api::{Call, Server};
use fleet_common::{
    VERSION,
    api::ErrorReply,
    files,
    http::{self, Listener, hyper::Uri},
    sign::SigningKey,
    tls, unix_now,
};
use pico_args::Arguments;
use std::{
    net::IpAddr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

const USAGE: &str = "
  fleet-server init --url https://HOST:PORT --name NAME   (what users call it, such as: home)
  fleet-server serve [--listen IP:PORT]        (default: the address in --url)
  fleet-server user add NAME [--nodes A,B] [--max-devices N] [--wake yes|no] [--ts-login ACCOUNT,...]
  fleet-server user set NAME [the same options; --nodes all]
  fleet-server user reset|disable|enable|delete NAME
  fleet-server user unbind NAME [COMPUTER]     (all of them, or the one with this name)
  fleet-server user list
  fleet-server node add NAME --address HOST:PORT --out BUNDLE.json [--listen IP:PORT] [--machine M]
                             [--mac MAC --broadcast IP:9] [--quiet 23:00-07:00]
  fleet-server node set NAME [--machine M] [--mac MAC] [--broadcast IP:9] [--quiet 23:00-07:00]
  fleet-server node remove NAME
  fleet-server node list
  fleet-server fingerprint

All commands take --data DIR (default /var/lib/fleet).
";

fn main() {
    let mut args = Arguments::from_env();
    if let Err(e) = run(&mut args) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run(args: &mut Arguments) -> Result<()> {
    let data = args.opt_value_from_str("--data")?.unwrap_or_else(|| PathBuf::from("/var/lib/fleet"));
    match args.subcommand()?.as_deref() {
        Some("init") => init(&data, args),
        Some("serve") => serve(&data, args),
        Some("user") => admin::user(&data, args),
        Some("node") => admin::node(&data, args),
        Some("fingerprint") => {
            finish(args)?;
            println!("{}", fingerprint(&data)?);
            Ok(())
        }
        Some("version") => {
            println!("{VERSION}");
            Ok(())
        }
        _ => usage(),
    }
}

fn usage() -> ! {
    eprint!("fleet-server {VERSION}\n{USAGE}");
    std::process::exit(2)
}

/// Refuses anything on the command line that was not understood.
fn finish(args: &mut Arguments) -> Result<()> {
    let left = std::mem::replace(args, Arguments::from_vec(vec![])).finish();
    ensure!(left.is_empty(), "not understood: {left:?}");
    Ok(())
}

fn read(data: &Path, name: &str) -> Result<String> {
    let path = data.join(name);
    Ok(std::fs::read_to_string(&path).with_context(|| path.display().to_string())?.trim().to_string())
}

fn ca(data: &Path) -> Result<ca::Pair> {
    Ok(ca::Pair { cert: read(data, "ca.pem")? + "\n", key: read(data, "ca.key")? })
}

fn token_key(data: &Path) -> Result<SigningKey> {
    read(data, "token.key")?.try_into()
}

fn fingerprint(data: &Path) -> Result<String> {
    tls::pem_fingerprint(&read(data, "ca.pem")?)
}

fn init(data: &Path, args: &mut Arguments) -> Result<()> {
    let url: Uri = args.value_from_str("--url")?;
    let name = admin::plain_name(args.value_from_str("--name")?)?;
    finish(args)?;
    let (Some("https"), Some(address), Some(_)) = (url.scheme_str(), url.authority(), url.port()) else { usage() };
    files::create_dir(data)?;
    ensure!(!data.join("ca.pem").exists(), "{} is already initialised", data.display());
    let ca = ca::create()?;
    let server = ca::issue(&ca, address.host())?;
    for (name, content) in [
        ("server.url", format!("https://{address}\n")),
        ("server.name", format!("{name}\n")),
        ("server.pem", server.cert),
        ("server.key", server.key),
        ("token.key", SigningKey::generate().into()),
        ("ca.key", ca.key),
        ("ca.pem", ca.cert), // last: its presence means the folder is complete
    ] {
        files::write(&data.join(name), content.as_bytes())?;
    }
    println!("initialised {}", data.display());
    Ok(())
}

#[tokio::main]
async fn serve(data: &Path, args: &mut Arguments) -> Result<()> {
    let listen: Option<String> = args.opt_value_from_str("--listen")?;
    finish(args)?;
    let listen = match listen {
        Some(l) => l,
        None => read(data, "server.url")?.trim_start_matches("https://").into(),
    };
    let tls = tls::server(&read(data, "server.pem")?, &read(data, "server.key")?)?;
    let server = Arc::new(Server::new(store::Store::open(data), token_key(data)?, tailscale_login));
    server.store.view()?; // stop now if the state cannot be read
    let listener = tokio::net::TcpListener::bind(&listen).await.with_context(|| format!("listen on {listen}"))?;
    eprintln!("fleet-server {VERSION} listening on https://{listen} (TLS 1.3, X25519MLKEM768 only)");
    http::serve(Listener::Tcp(listener), Some(tls), move |req, from| {
        let server = server.clone();
        async move {
            let (head, body) = req.into_parts();
            let Ok(Ok(body)) = tokio::time::timeout(Duration::from_secs(30), http::read(body, 64 << 10)).await else {
                return http::json(400, &ErrorReply { error: "bad request".into() });
            };
            // File locks and asking Tailscale take a while, so not on the network threads.
            tokio::task::spawn_blocking(move || {
                let call = Call { headers: &head.headers, body: &body, from };
                server.answer(head.method.as_str(), head.uri.path(), call)
            })
            .await
            .unwrap_or_else(|_| http::reply(500, "text/plain", "internal error"))
        }
    })
    .await;
    Ok(())
}

/// Asks the local Tailscale service which account is behind an address.
fn tailscale_login(ip: IpAddr) -> Option<String> {
    let command = tokio::process::Command::new("tailscale")
        .args(["whois", "--json", &ip.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::runtime::Handle::current()
        .block_on(async { tokio::time::timeout(Duration::from_secs(5), command).await })
        .ok()?
        .ok()
        .filter(|o| o.status.success())?;
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    v.pointer("/UserProfile/LoginName")?.as_str().map(String::from)
}

/// Records admin actions only (accounts added, reset, disabled), never what users do.
fn audit(data: &Path, action: &str, name: &str) -> Result<()> {
    use std::io::Write;
    let line = serde_json::json!({"time": unix_now(), "action": action, "name": name});
    Ok(writeln!(files::append(&data.join("audit.jsonl"))?, "{line}")?)
}
