//! PCs reached over SSH (direct.json, or `spr run --ssh`), for people who have an SSH
//! login there: no gateway or account is involved. The SSH session also keeps the
//! model loaded; when it ends, for any reason, the PC unloads it after the time the
//! user chose.

use crate::{
    config::{self, SshPc},
    pcs::{self, Card, Pc, State, Way},
};
use anyhow::{Context, Result, bail};
use fleet_common::{
    api::{Loaded, Machine, Model},
    http::{self, Connection},
    printable,
    room::Limits,
    wol,
};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    time::{sleep, timeout},
};

/// On the PC; see infra/windows/qwen-serve.sh.
const SERVE: &str = "bash /c/llm/qwen-serve.sh"; // and the minutes to stay loaded afterwards
const ENGINE: &str = "127.0.0.1:8080";

/// Prints what the PC is made of, then "ready", "on" or "paused", the graphics card, whether the sign-in or lock
/// screen is showing, and what is known about the model. It only looks.
const LOOK: &str = r#"
echo "machine: $(case $(uname -s) in *-10.0-[3-9]????*|*-10.0-2[2-9]???*) echo Windows 11;; *) echo Windows;; esac) | $(sed -n 's/^model name[^:]*: *//p' /proc/cpuinfo | head -1) | $(grep -c ^processor /proc/cpuinfo) | $(awk '/^MemTotal/{t=$2} /^MemFree/{f=$2} END{print t " | " f}' /proc/meminfo)"
if [ -e /c/llm/owner/pause ]; then echo paused
elif curl -s -m 2 http://127.0.0.1:8080/health | grep -q '"ok"'; then echo ready
else echo on; fi
nvidia-smi --query-gpu=name,memory.total,memory.used --format=csv,noheader,nounits | head -1
if tasklist 2>/dev/null | grep -qi '^logonui'; then echo nobody; else echo person; fi
tr -d '\r\n' < /c/llm/model.json 2>/dev/null
"#;

/// The ssh program. Under WSL it can be Windows' ssh.exe, which has the user's keys.
#[derive(Clone)]
pub struct Ssh(pub String);

impl Default for Ssh {
    fn default() -> Self {
        Ssh("ssh".into())
    }
}

impl Ssh {
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.0);
        c.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=6", "-o", "ServerAliveInterval=10"]).args(args);
        c.stderr(Stdio::null()).kill_on_drop(true);
        c
    }

    /// Runs a script there and returns what it printed.
    async fn script(&self, host: &str, script: &str) -> Option<String> {
        let mut child =
            self.command(&["--", host, "bash -s"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().ok()?;
        child.stdin.take()?.write_all(script.as_bytes()).await.ok()?;
        let out = timeout(Duration::from_secs(15), child.wait_with_output()).await.ok()?.ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub async fn look(&self, pc: &SshPc) -> Pc {
        let seen = self.script(&pc.host, LOOK).await;
        let nothing = |state| Seen { state, card: None, machine: None, person: false, models: vec![] };
        let Seen { state, card, machine, person, models } = match &seen {
            Some(text) => read_look(text),
            None => nothing(if pc.mac.is_some() { State::Off } else { State::Unreachable }),
        };
        // It has one engine with one model.
        let there = |m: &Model| Loaded { name: m.name.clone(), vram_mib: m.vram_mib, ram_mib: m.ram_mib, running: 0 };
        let loaded = models.first().filter(|_| state == State::Ready).map(there).into_iter().collect();
        Pc {
            name: pc.host.clone(),
            way: Way::Ssh(pc.clone()),
            state,
            models,
            person,
            context: 0,
            card,
            machine,
            loaded,
            together: 1,
            limits: Limits::default(),
            keep_seconds: 0,
        }
    }

    /// How long the PC keeps the model after the last session: the task there reads this file.
    pub async fn keep(&self, host: &str, minutes: u32) -> Result<()> {
        let minutes = minutes.min(config::MOST_KEEP_MINUTES);
        let written = self.script(host, &format!("echo {minutes} > /c/llm/logs/keep && echo done")).await;
        anyhow::ensure!(written.is_some_and(|w| w.trim() == "done"), "{host} did not answer");
        Ok(())
    }

    /// Wakes the PC over the local network and waits until it answers.
    pub async fn wake(&self, pc: &SshPc) -> Result<()> {
        wake_locally(pc.mac.as_deref().context("its MAC address is not known, so it cannot be woken")?)?;
        for _ in 0..30 {
            sleep(Duration::from_secs(3)).await;
            if self.script(&pc.host, "true").await.is_some() {
                return Ok(());
            }
        }
        bail!("{} did not wake up", pc.host)
    }

    /// Loads the model and opens the way to it.
    pub async fn open(&self, host: &str) -> Result<Tunnel> {
        let (way, forward) = if self.0 == "ssh" {
            let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
            (Through::Port(port), format!("127.0.0.1:{port}:{ENGINE}"))
        } else {
            // ssh.exe would open the port on the Windows side, so each connection goes
            // over the standard input and output of an ssh process instead.
            (Through::Process(self.clone(), host.into()), String::new())
        };
        let mut args = vec![];
        if !forward.is_empty() {
            args.extend(["-o", "ExitOnForwardFailure=yes", "-L", &forward]);
        }
        let serve = format!("{SERVE} {}", config::keep_minutes());
        args.extend(["--", host, &serve]);
        let mut session = self.command(&args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().context("ssh")?;
        let stdin = session.stdin.take();
        let mut lines = BufReader::new(session.stdout.take().context("ssh")?).lines();
        let first = lines.next_line().await?.with_context(|| format!("the SSH connection to {host} ended"))?;
        let ["READY", key, context] = first.split_whitespace().collect::<Vec<_>>()[..] else {
            bail!("{host}: {}", printable(first.trim()));
        };
        let (key, context) = (key.to_string(), context.parse().unwrap_or(0));
        let name = host.to_string();
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim() == "PAUSED" {
                    eprint!("\r\n[spr] The owner of {name} paused AI sharing; the model was unloaded.\r\n");
                }
            }
        });
        Ok(Tunnel { key, context, way, session, stdin })
    }
}

/// What a look at a PC shows.
#[derive(Debug, PartialEq)]
struct Seen {
    state: State,
    card: Option<Card>,
    machine: Option<Machine>,
    person: bool,
    models: Vec<Model>,
}

fn read_look(text: &str) -> Seen {
    let machine = text.lines().find_map(Machine::read);
    let mut lines = text.lines().filter(|l| !l.starts_with("machine: "));
    let word = lines.next().unwrap_or("").trim();
    let fields: Vec<&str> = lines.next().unwrap_or("").split(',').map(str::trim).collect();
    let number = |i: usize| fields.get(i).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
    let card = (number(1) > 0).then(|| Card::new(fields[0], number(2), number(1)));
    let state = match word {
        "ready" => State::Ready,
        "paused" => State::InUse,
        // The same limit as in qwen-serve.sh, which would refuse to start.
        _ if number(2) > 3000 => State::InUse,
        _ => State::On,
    };
    let person = lines.next().is_some_and(|l| l.trim() == "person");
    // One model, or a list of them.
    let text = lines.next().unwrap_or("");
    let models = serde_json::from_str::<Model>(text).map(|m| vec![m]).or_else(|_| serde_json::from_str(text));
    Seen { state, card, machine, person, models: pcs::known(models.unwrap_or_default()) }
}

/// Sends the wake-up packet on every network this computer is connected to.
fn wake_locally(mac: &str) -> Result<()> {
    let mut sent = false;
    for i in if_addrs::get_if_addrs()? {
        if let if_addrs::IfAddr::V4(v4) = &i.addr
            && let (false, Some(broadcast)) = (i.is_loopback(), v4.broadcast)
        {
            sent |= wol::send(mac, &format!("{broadcast}:9")).is_ok();
        }
    }
    anyhow::ensure!(sent, "the wake-up packet could not be sent on any network");
    Ok(())
}

enum Through {
    Port(u16),
    Process(Ssh, String),
}

/// An open SSH session with the model loaded at its other end.
pub struct Tunnel {
    /// The engine's key.
    pub key: String,
    pub context: u64,
    way: Through,
    session: Child,
    /// The far side unloads the model when this closes.
    stdin: Option<ChildStdin>,
}

impl Tunnel {
    pub async fn connect(&self) -> Result<Connection> {
        match &self.way {
            Through::Port(port) => http::Client::plain().connect(&format!("http://127.0.0.1:{port}/").parse()?).await,
            Through::Process(ssh, host) => {
                let mut child =
                    ssh.command(&["-W", ENGINE, "--", host]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
                let (out, input) = (child.stdout.take().context("ssh")?, child.stdin.take().context("ssh")?);
                Ok(Connection::new(tokio::io::join(out, input), child))
            }
        }
    }

    pub async fn close(mut self) {
        drop(self.stdin.take());
        let _ = timeout(Duration::from_secs(5), self.session.wait()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looking_at_a_pc() {
        let look = |s: &str| read_look(&s.replace('|', "\r\n").replace('¦', "|"));
        let card = |used| Some(Card::new("RTX 0000", used, 24564));
        let seen = look(
            "machine: Windows 11 ¦ Ryzen ¦ 16 ¦ 64638772 ¦ 60444468|ready|NVIDIA GeForce RTX 0000, 24564, 21000|person|{\"name\":\"qwen4\",\"size_gb\":27}",
        );
        assert_eq!((seen.state, seen.card, seen.person), (State::Ready, card(21000), true));
        let machine = seen.machine.unwrap();
        assert_eq!((machine.threads, machine.ram_mib, machine.ram_used_mib), (16, 63123, 4096));
        assert_eq!(seen.models, [Model { name: "qwen4".into(), size_gb: 27, ..Model::default() }]);
        assert_eq!(look("on|RTX 0000, 24564, 900|nobody|{\"name\":\"{file:x}\"}").models, []);
        assert_eq!(look("on|RTX 0000, 24564, 9000").state, State::InUse);
        assert_eq!(look("paused|").state, State::InUse);
        assert_eq!(look("on"), Seen { state: State::On, card: None, machine: None, person: false, models: vec![] });
    }
}
