# Running Secure Prompt for other people

You need one always-on Linux machine for the control server and one or more PCs with a capable NVIDIA card. Clients must be able to reach
them. The addresses below (`100.64.0.x`) are placeholders. The files in `infra/` and `examples/` are in the `fleet-*` downloads and in the repository.

## 1. The network
A private network is the best choice. With Tailscale, a person you share a machine with can reach **every port** on it by default, so apply
`infra/tailscale/acl.example.hujson` with your addresses first. A home network or another VPN works the same way. If you forward ports
from the internet instead, read [what changes then](security.md#on-the-open-internet).

## 2. Control server (`fleet-server`)
1. Create a system user `fleet` and `/var/lib/fleet` (0700, owned by it), ideally on an encrypted volume: it holds the private keys and accounts.
2. Install `fleet-server` and `infra/bin/fleet-admin` in `/usr/local/bin`.
3. `fleet-admin init --url https://100.64.0.10:9443 --name home`, with the address clients will use and the name they will see.
4. Install `infra/systemd/fleet-server.service` and start it. It listens only on that address.

## 3. Model PCs (`fleet-node`)
Register each PC. This writes a bundle with private keys: copy it over SSH, then delete it.
```
fleet-admin node add gaming-pc --address 100.64.0.21:8443 --mac 02:00:00:00:00:01 --broadcast 192.0.2.255:9 \
  --out /var/lib/fleet/gaming-pc.json
```
`--address` is what clients use; add `--listen IP:PORT` if the PC itself has another one.

- **Engines:** Basalt (RTX 50 series) or llama.cpp's `llama-server`. Both must listen on `127.0.0.1` only, with an API key.
- **Linux:** `infra/linux/install-node.sh`, with a config based on `examples/node-linux-basalt.json`.
- **Windows:** run `fleet-node.exe --config C:\fleet\node.json` from a startup task under a separate, non-admin account with the "Log on as a
  batch job" right. Start from `examples/node-windows-llamacpp.json`, and allow inbound TCP 8443 from your private network only.
- **Smart App Control** on Windows blocks unsigned programs, `fleet-node.exe` included. Sign it, or reach that PC over SSH (section 6).
- **A PC that cannot run the gateway** (Smart App Control, or you do not want to install anything): let the control server's computer, or another one
  beside it, run `fleet-node` for it. See `examples/node-over-ssh.json`, `infra/linux/engine-over-ssh.sh` and `infra/windows/pc-watch.sh`. Give it two SSH
  keys of its own that are restricted to one command each in `authorized_keys`. Prompts then pass through that computer's memory too.
- **Wake-on-LAN:** turn it on in the BIOS and for the network card, and turn off Fast Startup on Windows.

**Several models on one PC:** list them in the engine's own config and, with the same names, under `models` in `node.json`; the first is the
usual one. People choose in the menu or with `--model`. Usually the engine loads one at a time and switches when asked for another, which takes as long as
loading it. If it keeps several loaded (llama.cpp's `--models-max`; Basalt's `max-loaded-models`, only for models on different cards), say how many in
`max_loaded_models` under `engine`, so that the menu counts right. For llama.cpp that takes its router: see `examples/llama-models.ini`.

**Two engines on one PC:** some models run in only one of them. List further engines under `more_engines` in `node.json`, each written like `engine`, with a port
and model names of its own. One runs at a time: a request for a model of another engine waits for the replies in progress, for up to 5 minutes, then ends
the engine that runs and starts the right one. See `examples/node-windows-two-engines.json`.

**Ports on Windows:** with WSL or Hyper-V, Windows can reserve ports such as 8080 after any restart, and the engine then cannot start. `netsh int ipv4 show dynamicport tcp`
shows where they are taken from; choose engine ports outside of that, such as 18080, in `node.json` and in the engine's own config.

**NVIDIA Cascade-3 (Nemotron-Labs-Cascade-3-30B-A3B)** needs llama.cpp, as Basalt cannot run its kind of model yet. `examples/llama-args-cascade.txt` has the arguments for
a card with 32 GB. It is made for coding and long tasks, thinks before it answers, and takes no pictures.
Leave its context at 256K there: with 1M it no longer fits on the card and writes about 8 tok/s instead of 200 to 300.

What each entry can have, all but the name optional:

| | |
|---|---|
| `name` | What the engine calls it |
| `title`, `maker`, `parameters`, `about` | For people, such as "Qwen4 35B A3B", "Alibaba", "35B (3B active)", and what it is good at |
| `family`, `quant` | Entries with the same `family` are shown as one model. With different `quant`s, people can choose the quantization |
| `context` | The longest context of this entry; without it, `context` of the engine counts. With entries of the same `quant` for different lengths, `spr` takes the shortest that is long enough for what was chosen |
| `vram_mib`, `ram_mib` | What it takes of the graphics memory and of the RAM once it is loaded, for the bars in the menu and for limits. Without them, the gateway measures it when the model is first loaded after a start of the gateway |
| `size_gb`, `tok_s` | To compare; `spr bench NAME` measures the speed |
| `speeds` | What a longer context costs. `spr bench NAME --contexts` measures it and prints this line. The menu estimates the lengths in between, and recommends the longest one that still has half of the best speed |

Users see whether someone is signed in at the PC with the screen unlocked; `"show_presence": false` under `owner` turns that off.

**Keeping the model loaded:** users can ask to keep it after their session, up to `most_keep_minutes` (120 if left out), or to unload it at once.
It is unloaded only when no request runs and nobody else asked to keep it.

**A limit:** `"limits": {"vram_pct": 80, "ram_pct": 80}` in `node.json` refuses to load a model that would bring the PC's graphics memory or RAM above that part, counting all that
is in use there. Leave one out, or both, for no limit. People see such a model in grey. Using a model that is loaded already is never refused. The limit decides
only what is loaded: an engine that fills the memory it finds, as Basalt does, needs its own settings as well (`vram-reserve-mib`, `ram-reserve-mib`).

The engine starts on the first request, stops after `idle_stop_minutes` without one (30 in the examples; 0 is never), and steps aside when the PC's owner needs the graphics card: either
automatically, or while the `flag_file` from the config exists (if it is a folder: while there is any file in it). On Linux,
`examples/fleet-owner.conf` makes such a folder, `examples/fleet-share` pauses and resumes by hand, and `examples/owner-priority-basalt.conf` with
`examples/owner-claim` does it for the owner's own model service.

## 4. People
```
fleet-admin user add alice --nodes gaming-pc       # prints an invite; without --nodes, all PCs
fleet-admin user list
fleet-admin user set alice --max-devices 3
fleet-admin user unbind alice "laptop (linux)"   # removes one of their computers, as named in the list; without a name, all
fleet-admin user reset alice      # a new invite, for someone who lost all their computers
fleet-admin user disable alice    # takes effect within about 10 seconds
```
Send the invite privately: it works once, and whoever uses it first gets the account. It must be used within 72 hours. People add their other
computers, up to `--max-devices`, and remove lost ones themselves. With Tailscale you can also tie an account to a Tailscale login: `--ts-login alice@example.com`.

## 5. Keeping no records
The server and gateway log nothing about users. The engines need help:
- **Basalt:** run `infra/basalt-no-request-log.py <install folder>` after every install or upgrade, and set `"totals-file": "off"`.
- **Windows:** `infra/windows/privacy.ps1` (encrypted page file, no hibernation file, no crash dumps). Restart afterwards.
- **Linux:** the supplied service keeps engine files in RAM and disables core dumps. Encrypt the disk.

## 6. Your own use over SSH
If you have an SSH login on a Windows model PC, you need no gateway or account for it. The PC needs `infra/windows/qwen-ondemand.ps1` as a task
named `QwenOnDemand`, and `infra/windows/qwen-serve.sh` in `C:\llm`; `infra/windows/ssh-user-path.sh` helps if programs are not found over SSH. `C:\llm\model.json`
(`{"name": "qwen4", "size_gb": 27, "tok_s": 150}`) tells the menu what it has. List your PCs in `direct.json` in spr's settings folder (see
`examples/direct.json`) and they appear in the menu, or use `spr run claude --ssh gaming-pc`. The model stays loaded for 5 minutes after the last session (`spr keep` changes that), and ends at once when someone else uses the graphics card. The settings folder is `~/.config/secure-prompt` on
Linux, `~/Library/Application Support/secure-prompt` on a Mac and `%APPDATA%\secure-prompt` on Windows.

## 7. Web search
`infra/searxng/run.sh <address>` runs a private SearXNG. People use it automatically if they can reach port 8899 on the control server's address.
