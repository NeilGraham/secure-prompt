## What is new

- **pi** can be used, next to Claude Code, opencode and Codex, with its chats in the same encrypted list.
- **Loaded models** are marked in the menu, and have a part of their own in the bars for graphics memory and RAM. Several people can use one at the same time.
- **Limits:** `spr limit 80`, or `?` in the menu, keeps part of every PC's memory free. The owner of a PC can set a limit there as well, which the PC itself enforces. Models that
  would go over it are grey: they can be looked at and not started.
- **Edits: Selected** lets you choose which files and folders the agent can change, down to single files in nested folders. The sandbox enforces it. As a command: `--edit` and `--keep`.
- **A new main menu:** choices in groups with symbols, the chosen ones highlighted. It uses the whole window: a tall one shows every fact on a line of its own and what the PC has in use, with what the chosen model would add; a wide one has the explanations beside the choices. Rows that open a list say so, and Enter opens it, also the list of chats.
- **After a session** the menu asks whether to unload the model or keep it loaded for the next one, and how long. `spr keep` sets it once for all. `u` in the menu, or `spr unload PC`, unloads what nobody uses. A PC that does so shows as *unloading*.
- **What a model would take** is shown before it is loaded: the PC's graphics memory and RAM as they would be with it, with a colour and a size for other programs, for what stays loaded and for the new model.
- **A Start button** is the last row of the menu. After choosing a chat to resume, one more Enter starts it.
- **Online** lets the tool itself use the internet, to download extensions, plugins and language servers. It is off at every start, and not recommended for Claude Code and Codex.
- **Setups** start a tool in another way: pi with codemode, or your own from `setups.json`.
- **NOCA**, NVIDIA's agent for whole desktops, can use a model of your PC: `spr noca`, or `?` in the menu. You install it yourself, and it runs outside spr's sandbox. Linux, Mac and WSL2.
- **Several engines on one PC:** `more_engines` lets a PC offer models of Basalt and of llama.cpp, one at a time. With it, NVIDIA's **Cascade-3** 30B can be offered; see the admin guide.
- When no model was chosen yet, the menu proposes the first one that fits.

**Update everything together:** the server, the model PCs and every computer with `spr`. With an older server or model PC, the menu does not know what is loaded.

## Which file do I need?

On a Mac or Linux, the [install command](https://github.com/NeilGraham/secure-prompt#install) picks the right one and checks it.

| Your computer | Download |
|---|---|
| Windows, most PCs | `spr-windows-amd64.zip` |
| Windows, ARM (untested) | `spr-windows-arm64.zip` |
| Mac, M1 or newer | `spr-mac-apple-silicon.tar.gz` |
| Mac, Intel | `spr-mac-intel.tar.gz` |
| Linux, most PCs | `spr-linux-amd64.tar.gz` |
| Linux, ARM | `spr-linux-arm64.tar.gz` |

`user-guide.md` inside explains the rest. `SHA256SUMS` lets you check a download. The `fleet-*` files are only for people running the server side.
