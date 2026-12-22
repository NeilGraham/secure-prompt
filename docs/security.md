# Security design

## What it protects
| Threat | Protection |
|---|---|
| Someone recording traffic, now or to decrypt it later | TLS 1.3 with the hybrid X25519MLKEM768 key exchange only, and ML-DSA-65 certificates from a private CA. Classical-only connections and certificates are refused |
| Someone posing as the server | The CA's fingerprint is in the invite, so even the first connection is checked |
| Someone posing as you | Each computer has its own key, encrypted with your password. Every request must prove that key for its own connection, so nothing that could be stolen on the way or on a model PC works anywhere else |
| A stolen access token | Worth nothing without that key. Also valid for only 15 minutes and for named PCs. Signed with Ed25519 and ML-DSA-65; both must verify |
| Guessing or stealing a password | There is none on the server. A computer gets in with a random code of 144 bits that works once, from the owner's invite (72 hours) or from a computer of the user that is in already (10 minutes). The server keeps only its hash |
| The agent leaking data | No network except a local proxy to the model; see below |
| One user learning about another's prompts | Each prompt starts with a secret tag per user, so engines never reuse one user's cache for another. Requests keep only known fields, so options that reach into the cache never arrive, and cache and timing figures are removed from replies |
| A lost computer | Chats and the computer's key are encrypted (XChaCha20-Poly1305, key wrapped with Argon2id). Chats are in memory while in use. The user, from another computer, or the owner can remove it; that also cancels codes it made |
| Records on the model owner's side | No prompts, replies, logins, requests, addresses or token counts are written. While a model answers, people with access to that PC see how many requests it is answering, and not whose. The account file has what the rules above need (see the [user guide](user-guide.md#where-your-data-is)) |

## The sandbox
- **Linux, and WSL2 on Windows:** bubblewrap with its own network, process and IPC namespaces; a read-only system; only the project folder writable;
  SSH keys and spr's own files hidden; and a seccomp filter that refuses Unix sockets (so no asking systemd, Docker or an SSH agent for
  help), io_uring and typing into the terminal.
- **macOS:** a `sandbox-exec` profile with the same aims: no network, DNS, Unix sockets, launchd or AppleScript, and writes only to the project.

**A selection** (`Edits: Selected`): each chosen part of the project is a mount of its own on Linux, writable or not, and a rule of its own on macOS. The folders
above a protected path are held in place, so that it cannot be moved away and replaced. Paths through links are refused, because they could lead out of the
project. A hard link to a protected file, in a part that can be changed, is another name for the same file and not protected.

**Read-only** (`Edits: Nothing`): the project folder is not writable either: on Linux it is mounted read-only, on macOS the profile leaves it out. What the agent
can still write is its own chat history and temporary files, both in memory.

**With internet** the sandbox itself is the same, still without a network. The proxy then also makes connections to ports 443 and 80 of public
addresses, for programs that show its key. It looks a name up once, refuses it if any of its addresses is private, reserved or on a network this
computer is on, and connects to exactly those addresses. In exchange, the home folder and other drives are hidden, except the project and
common tools, because a web page could talk the agent into sending out what it can read. Web search goes through the proxy to the owner's search service.

`spr doctor` tries the known ways out and must report PASS.

## The tools
`spr` downloads Claude Code, opencode, Codex and pi only when you say so, over HTTPS from their makers, and compares them with the checksums published
there. Their own updating is off. opencode's search program (ripgrep) is fetched by opencode itself at that moment. An agent in the sandbox can
change none of these files, so it cannot plant something that runs later outside.

## What it does not protect against
- **The owner of the model PC.** The text is in that PC's memory while the model answers.
- **What the agent reads.** Without internet it can read most of your files, though not SSH keys. What it reads goes to the model PC, and nowhere else.
- **The project, with internet.** What is in the project folder can be sent to any website, by mistake or by a trick.
- **Files the agent writes in your project.** If it plants something harmful there and you run it outside the sandbox, the sandbox can't help.
- **pi without the sandbox.** It has no way to ask before it changes a file or runs a command, so it never does. In the sandbox that makes no difference.
- **Agents without the sandbox.** They can do what you can, and their chats are not encrypted.
- **NOCA.** `spr noca` lends it a model and nothing else: no sandbox of spr's, no encrypted history. What it sees on the linked machine's screen goes to the model PC. While it runs, its model router holds a key that works only for that session.
- **Who connects when.** Your network, such as Tailscale or an internet provider, sees that, but not the content.

## On the open internet
Nothing here depends on the network being private, but a private network keeps strangers from even trying, and that is what we recommend. If you
do forward ports:
- Anyone can connect. Without a registered computer's key or a valid invite, they are told "not accepted", or that a request makes no sense or comes too often, and nothing else. Nothing about it is logged.
- Nobody can create an account or lock a user out: there is nothing to get in with but a code that the owner or the user made.
- A flood of connections can still make the service slow or unreachable. Connections are limited in number, not by origin.
- A flaw in the TLS or HTTP code would be within everyone's reach. Update promptly, and forward only the two ports.
- `--ts-login` does not work for people who do not come through Tailscale.

This has not had an independent security review.
