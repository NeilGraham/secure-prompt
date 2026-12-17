# Secure Prompt (`spr`)

Use Claude Code, opencode, Codex or pi with an AI model that runs on a PC you trust, such as a gaming PC at a friend's home, instead of a company's servers.

![The menu: choosing a PC, a model, a tool and a mode](docs/images/main.png)

- **Secure by default.** Agents run in a sandbox: no internet unless you allow it, and they can change only your project folder, or nothing at all. Your chats are encrypted.
- **Post-quantum encryption** on every connection, with keys of your own.
- **No records.** The PCs that run the model keep no prompts, replies or lists of who asked what.

## Install
Mac, Linux, or inside WSL2 on Windows:
```
curl -fsSL https://raw.githubusercontent.com/NeilGraham/secure-prompt/main/install.sh | sh
```
On Windows, see the [user guide](docs/user-guide.md#windows). Then run `spr` and paste the invite you were sent. It does the rest.

## How it fits together
```
 your computer                                 the model owner's place
 spr ───────── who may use what ───────────►  fleet-server   accounts and the list of PCs; never sees prompts
  ├ encrypted chats
  └ agent in a sandbox
      └ local proxy ── post-quantum TLS ───►  fleet-node     on each model PC, in front of Basalt or llama.cpp
```
Any network that connects the two works: [Tailscale](https://tailscale.com), another VPN, or your home network.

| Read | For |
|---|---|
| [User guide](docs/user-guide.md) | Using someone's model PCs |
| [Admin guide](docs/admin-guide.md) | Sharing your own |
| [Security design](docs/security.md) | What is protected, how, and what is not |
| [Development](docs/development.md) | Building, testing, and where things are |

Not made or endorsed by Anthropic, OpenAI, the opencode project, Earendil Works, or any engine's makers. [MIT licence](LICENSE).
