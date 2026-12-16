# Using Secure Prompt

You run Claude Code or opencode on **your own computer, in your own project folder**. The AI model runs on the PC of the person who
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

Paste your invite and choose a password. `spr` checks your computer, offers to install what is missing, and downloads Claude Code or
opencode for you. These are its own copies: any you have already, with their settings and logins, stay as they are.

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
| `Edits` | **This folder**, Nothing | What it can change. With `Nothing`, not even programs that the agent runs can change a file of yours. Good for questions and reviews; builds that write into the project fail |
| `Internet` | **Off**, On | On: it reaches public websites, and nothing on your home network. In exchange it no longer sees your files outside the project, so it cannot send them anywhere |

`spr` starts with the choices in bold each time. The agents are told where they are, so they do not try what cannot work.

Good to know:
- What the agent reads in the sandbox goes to the model PC. With internet, a web page could also trick it into sending out **this project**, so
  leave it off for work that is secret.
- With `Edits` on `This folder` it can still delete or break what is in there. Keep projects in git.
- With `Internet` off, run things like `npm install` or `git push` yourself in another terminal. With it on, git works over https, not SSH.

### Choosing a PC and a model
"In use" next to a PC means that someone is signed in there with the screen unlocked; "idle" means nobody is. You can use both; `spr` proposes an
idle one first. "Needed by its owner" means it is not available now.

Left and right change the PC; what is known about it is shown below. `Model` works the same way, and Enter there compares the size and speed of
all models of that PC. 10 tok/s is about as fast as you read.

![Comparing models](images/models.png)

### How much it asks
`Approval` in the menu, or `--approve`, sets what the agent may do without asking:

| | Claude Code | opencode |
|---|---|---|
| `manual` | Asks before each change and command | The same |
| `edits` | Changes files by itself, asks before most commands | - |
| `plan` | Only makes a plan, until you agree | - |
| `auto` | Works by itself; the model checks risky steps first, which takes a few seconds each | - |
| `bypass` | Never asks | Never asks |

In the sandbox `bypass` is usual, because little can go wrong. Without it, each start begins with `manual`, or follows your own settings with
`--my-settings`. In `auto` the same model that does the work also does the checking, so it is a help, not a guarantee. Claude Code has announced
that this way of checking ends in February 2027. Inside Claude Code, Shift+Tab switches too.

![Without a sandbox, the menu says so](images/no-sandbox.png)

## Plain commands
Everything in the menu also works without it:
```
spr run claude                     # or: spr run opencode
spr run claude --continue          # the last chat in this folder
spr run claude --pc gaming-pc ~/code/website
spr run claude --model NAME        # if the PC offers several, as `spr status` shows
spr run claude --read-only         # cannot change any file
spr run claude --internet          # public websites, but no files outside the project
spr run claude --approve manual    # asks before everything
spr run claude --no-sandbox        # add --my-settings for your own settings
spr join INVITE                    # or, in the menu, i
spr add-computer                   # an invite for another computer of yours
spr computers                      # the ones you have
spr servers
spr status                         # your PCs
spr wake gaming-pc
spr bench gaming-pc                # measure how fast its models write; the menu shows it
spr keep 15                        # PCs over SSH keep the model loaded this many minutes after you stop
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
