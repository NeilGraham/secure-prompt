# Using Secure Prompt

You run Claude Code, opencode, Codex or pi on **your own computer, in your own project folder**. The AI model runs on the PC of the person who
invited you. Your prompts go only there, through an encrypted connection.

## Start
1. If the person who invited you uses Tailscale, install it and accept the machines they share with you.
2. Install `spr`. On a Mac, on Linux, or inside WSL2:
   ```
   curl -fsSL https://raw.githubusercontent.com/NeilGraham/secure-prompt/main/install.sh | sh
   ```
3. Open a new terminal, go to a project folder, and run:
   ```
   spr
   ```

Paste your invite and choose a password. `spr` checks your computer, offers to install what is missing, and downloads the tool you
chose. This is its own copy: any you have already, with its settings and logins, stays as it is.

From then on it is: `spr`, password, Enter.

The password encrypts your chats and never leaves the computer you type it on. **Nobody can recover them if you forget it.** An invite works
once, and says who you are: the menu shows, for example, "You are alice on home".

### Your other computers, and other servers
- **Another computer of yours:** on one that works already, press `?`, choose `Servers and computers`, then `a`. Paste what it shows into `spr` on
  the other computer within 10 minutes. You are the same user there. Each computer has its own password and its own chats.
- **PCs of someone else as well:** use their invite the same way (`i`). Then the menu shows everyone's PCs together, such as `gaming-pc@home`.
- **A lost computer:** `spr computers remove NAME` on another one shuts it out. If it was your only one, ask the owner for a new invite.

![Choosing a password](images/setup-password.png)

### Windows
Download `spr-windows-amd64.zip` from the [Releases page](https://github.com/NeilGraham/secure-prompt/releases), unpack it into a folder that
stays there, and run `spr.exe` in Windows Terminal. The sandbox needs Linux inside Windows (WSL2): `spr` offers to install it. It uses the
distribution called Ubuntu, or the one named in the environment variable `SPR_WSL_DISTRO`.

## The sandbox
Agents run in a sandbox, which the operating system enforces. It does not rely on the model behaving.

| In the menu | Choices | What it means |
|---|---|---|
| `Sandbox` | **On**, Off | Off: the agent can use the internet and change anything you can, and its chats are not encrypted |
| `Edits` | **This folder**, Nothing, Selected | What it can change. With `Nothing`, not even programs that the agent runs can change a file of yours. Good for questions and reviews; builds that write into the project fail. `Selected`: only the files and folders you choose, [see below](#choosing-what-it-can-change) |
| `Internet` | **Off**, On | On: it reaches public websites, and nothing on your home network. In exchange it no longer sees your files outside the project, so it cannot send them anywhere |
| `Online` | **Off**, On | On: the tool itself may use the internet, too, to download what it can be extended with; see [below](#tools-that-go-online) |

`spr` starts with the choices in bold each time. The agents are told where they are, so they do not try what cannot work.

Good to know:
- What the agent reads in the sandbox goes to the model PC. With internet, a web page could also trick it into sending out **this project**, so
  leave it off for work that is secret.
- With `Edits` on `This folder` it can still delete or break what is in there. Keep projects in git.
- With `Internet` off, run things like `npm install` or `git push` yourself in another terminal. With it on, git works over https, not SSH.

### Tools that go online
`Internet` is for what the agent does: web pages, `git`, `npm`. `Online`, below `Tool`, is for the tool itself. Without it, the tool contacts nobody but your model.

- **opencode and pi** can then download plugins, language servers and extensions, such as with `pi install`. Packages from npm need `npm` on this computer.
- **Claude Code and Codex: not recommended.** They are made to work with Anthropic's and OpenAI's servers and can contact them by themselves. spr asks before it allows that. Telemetry
  and updating themselves stay off, but spr cannot promise what their makers learn.

In the sandbox, the tool and the commands it runs have the same network, so `Online` turns `Internet` on as well, and your files outside the project are hidden. It is never remembered for
the next start. What was downloaded is kept with the tool's encrypted history. As a command: `spr run pi --online`.

### Setups
A tool can be started in different ways, with `Setup` below `Tool` or `--setup NAME`. pi has **Codemode**: the model can also write small scripts that call many tools at once and return
only what matters. For your own, make `setups.json` in spr's settings folder, with the arguments the tool gets (see `examples/setups.json`):
```json
{ "pi": [ { "name": "look only", "about": "It cannot run or change anything.", "args": ["--tools", "read,grep,find,ls"] } ] }
```

### NOCA
[NOCA](https://github.com/NVIDIA/NOCA) is NVIDIA's agent for whole desktops: it looks at a screen, and clicks and types. spr can lend it a model of your PC, with `spr noca` or
`?` → `Start NOCA` in the menu. It is an early version, and different from the tools above:

- **You install it yourself**, on Linux, a Mac or inside WSL2, and link the machine it may control, as [its guide](https://docs.nvidia.com/noca) says. It needs the program `lsof`.
- **It does not run in spr's sandbox**, and its history is not encrypted by spr. It has a sandbox of its own. Give it a virtual machine rather than your own desktop.
- **It needs a model that can read pictures.** NVIDIA's Cascade-3 cannot.
- While it runs, NOCA's names `noca/planning` and `noca/general` lead to your PC. Afterwards your own routes are put back, and its model router is ended. If spr was
  killed in between, the next `spr noca` puts them back. Its tasks stop when you leave it.
- If its model router runs already, spr changes nothing and says so: `noca router stop` first. The router always uses port 8090.

What comes after `--` goes to NOCA: `spr noca --model NAME -- task status TARGET`. Without it, NOCA's own menu opens.

### Choosing what it can change
Set `Edits` to `Selected` and press Enter. The list shows the folder you work in; the first line stands for all of it.

| | |
|---|---|
| `●` | All of it can be changed, also what is added later |
| `◐` | Part of it: something in there is different |
| `○` | It can only be read |

Space switches a file or a folder, with everything in it. The right arrow goes into a folder, where you can switch single parts of it again; the left arrow
goes back up. At the start nothing is selected.

- The sandbox enforces it, also for programs that the agent runs, and it cannot move a protected file or folder away either.
- `spr` remembers it for each folder, and proposes it there the next time if it was in use.
- A folder that can be changed is better than a single file: some programs save by putting a new file in the place of the old one, which fails for a single one.
- With `.git` read-only, the agent cannot commit.
- A link has no switch of its own. What it leads to decides.
- If the same file has a second name (a hard link) in a part that can be changed, it can be changed through that.

![Choosing what can be changed](images/edits.png)

As a command: `spr run claude --edit src --keep src/generated`. With only `--keep`, everything else can be changed. Plain commands do not use what the menu remembers.

### Choosing a PC and a model
"In use" next to a PC means that someone is signed in there with the screen unlocked; "idle" means nobody is. You can use both; `spr` proposes an
idle one first. "Needed by its owner" means it is not available now.

Left and right change the PC; what is known about it is shown below. `Model` works the same way, and Enter there compares all models of that PC.
10 tok/s is about as fast as you read. Two more rows appear where there is something to choose:

- `Quant`: how strongly the model was compressed. More bits (`Q4` rather than `Q3`) make fewer mistakes, but need more memory and can be slower.
- `Context`: how much the model can keep in mind, which is your chat and the files it has read. Below you see how fast it still is when all
  of that is full, how long reading it again would take, and how much graphics memory it needs. "About" marks an estimate between two
  measured lengths. spr starts with the longest one that is recommended. When a chat gets longer, the tool sums up its older part.

**Loaded models** have a dot (`●`). They answer at once, and several people can use one at the same time; when more ask than it can answer together,
the others wait a moment. In the bars for graphics memory and RAM, the thick part is what the loaded models take and the thin part is everything else.
Choosing another model loads it beside the first or in its place, as the PC is set up; `Memory` below the model says which.

**After a session** you are back in the menu, which asks first what becomes of the model: `▼ Unload now`, or `● Keep` it loaded for your next session, and how long (←→, then Enter).
Until you answer, it stays as long as the last time. It unloads only if nobody else uses it or asked to keep it, and the PC's owner sets the longest time. Ctrl+C does not end the menu
there. `u` unloads later what is loaded on the chosen PC and not in use; until that is done, the PC shows as *unloading*. `spr keep 15` answers once for all, `spr keep ask` asks again.

![After a session: unload the model, or keep it](images/after.png)

**A limit** keeps part of a PC free for other things. Press `?` to set yours, for graphics memory and for RAM, or use `spr limit 80`. It counts everything
in use there, not only models. The owner can set one, too, and the stricter one counts. Models that would go over it are grey with a cross (`×`): you can look
at them and see what is missing, and not start them. A model that is loaded already can always be used, because that takes nothing more.

![What a longer context costs](images/context.png)

![In a tall window: every fact, and what the PC would have in use with the chosen model](images/main-tall.png)

![Comparing models](images/models.png)

### How much it asks
`Approval` in the menu, or `--approve`, sets what the agent may do without asking:

| | Claude Code | opencode | Codex | pi |
|---|---|---|---|---|
| `manual` | Asks before each change and command | The same | The same, but only without the sandbox | - |
| `edits` | Changes files by itself, asks before most commands | - | Changes files in the folder, asks for anything beyond it; only without the sandbox | - |
| `plan` | Only makes a plan, until you agree | - | - | - |
| `auto` | Works by itself; the model checks risky steps first, which takes a few seconds each | - | - | - |
| `bypass` | Never asks | Never asks | Never asks | Never asks |

Codex asks only when its own sandbox stops it, and that one does not work inside spr's. pi has no way to ask at all, so without the sandbox it can
change or delete any of your files at once.

In the sandbox `bypass` is usual, because little can go wrong. Without it, each start begins with `manual`, or follows your own settings with
`--my-settings`. In `auto` the same model that does the work also does the checking, so it is a help, not a guarantee. Claude Code has announced
that this way of checking ends in February 2027. Inside Claude Code, Shift+Tab switches too.

![Without a sandbox, the menu says so](images/no-sandbox.png)

## Your chats
`Chat`, the last row of the menu, starts a new chat or, with the right arrow, shows all the chats on this computer: from every tool and folder,
the newest first, with the titles that the tools gave them. Type to search, press right to read the last messages, and Enter to go on with one.
spr then takes the tool and the folder that the chat belongs to. Ctrl+A shows only those of the chosen folder.

![All chats, with a search](images/chats.png)

Chats made without the sandbox are marked "no sandbox", and going on with one turns the sandbox off. Those of your own installations
are listed while `Settings` is on `My own` (not opencode's).

## Plain commands
Everything in the menu also works without it:
```
spr run claude                     # or opencode, codex or pi
spr run claude --continue          # the last chat in this folder
spr run claude --pc gaming-pc ~/code/website
spr run claude --model NAME        # if the PC offers several, as `spr status` shows
spr run claude --context 128K      # a shorter or longer context than recommended
spr run claude --read-only         # cannot change any file
spr run claude --edit src          # can change only this; --keep PATH protects one
spr run claude --internet          # public websites, but no files outside the project
spr run claude --approve manual    # asks before everything
spr run claude --no-sandbox        # add --my-settings for your own settings
spr noca                           # NVIDIA's agent for desktops, with a model of your PC
spr join INVITE                    # or, in the menu, i
spr add-computer                   # an invite for another computer of yours
spr computers                      # the ones you have
spr servers
spr status                         # your PCs
spr wake gaming-pc
spr bench gaming-pc                # measure how fast its models write; the menu shows it
spr bench gaming-pc --contexts     # and what longer contexts cost there (takes a while)
spr limit 80                       # at most 80% of a PC's memory in use; also --vram 80, --ram off, off
spr keep 15                        # keep the model loaded 15 minutes after a session; 0 unloads it; ask asks
spr unload gaming-pc               # unload it now, unless someone else uses it
spr update                         # newer versions of the tools
spr doctor                         # check and repair the sandbox
spr usage                          # your own record of requests
spr passwd
```
The menu follows your terminal's background. If it guesses wrong, set `SPR_THEME` to `light` or `dark`. `NO_COLOR` turns colours off.

The first message after a break takes 15-40 seconds while the model loads.

## If something goes wrong
| Message | What to do |
|---|---|
| The server cannot be reached | Is your network connected, for example Tailscale? Did you accept the shared machines? |
| needed by its owner | Choose another PC, or try later |
| you have reached your number of computers | `spr computers remove NAME`, or ask the owner to allow more |
| not accepted | The invite was used already, or this computer was removed. Make a new invite on another computer of yours, or ask the owner |
| command not found: spr | Open a new terminal window |

## Where your data is
| What | Where |
|---|---|
| Your chats | Your computer only, encrypted. During a session they are in memory, not on disk |
| Your record of requests (times, token counts) | Your computer only: `spr usage` |
| On the owner's side | Your user name, your computers' names and the fingerprints of their keys, and for an hour when one was removed. No password in any form, and no prompts, replies, logins or requests |

**The honest limit:** the PC running the model has your text in memory while it answers, so you are trusting its owner not to change the
software to capture it.
