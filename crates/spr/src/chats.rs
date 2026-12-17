//! The chats that are on this computer, from all tools, to look through and go on with.
//!
//! An agent wrote these files, so nothing in them is trusted: texts are cleaned before they
//! are shown, and an ID is only used if it is a plain word.

use crate::{
    agent::{self, Chat},
    archive::Tree,
    config,
    tools::{self, Tool},
    vault::Vault,
};
use anyhow::{Context, Result};
use fleet_common::printable;
use serde_json::Value;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

/// Where a chat is kept, which decides how it can be gone on with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// Encrypted, from the sandbox.
    Sandbox,
    /// What spr keeps without the sandbox.
    Separate,
    /// The user's own, without spr's sandbox and settings.
    Own,
}

#[derive(Clone, Debug)]
pub struct Found {
    pub tool: Tool,
    pub place: Place,
    pub chat: Chat,
    pub title: String,
    pub folder: PathBuf,
    pub branch: String,
    /// In Unix seconds.
    pub when: i64,
    pub bytes: u64,
    /// The last things said, and whether the user said them.
    pub talk: Vec<(bool, String)>,
}

const TALK: usize = 6;
/// Of a very long chat, only the start and the end are read.
const START: u64 = 256 << 10;
const END: u64 = 1 << 20;

/// All chats, the newest first. `own`: also those of the user's own installations.
pub fn find(vault: &Vault, own: bool) -> Result<Vec<Found>> {
    let mut all = vec![];
    for tool in tools::ALL {
        if let Some(sealed) = vault.get(tool.name())? {
            let tree = Tree::unpack(&sealed).with_context(|| format!("your {} chats", tool.title()))?;
            for (_, when, data) in tree.files().filter(|(path, ..)| is_chat(tool, path)) {
                read(tool, Place::Sandbox, when as i64, data.len() as u64, data, &mut all);
            }
            let names = tree.files().find(|(path, ..)| *path == Path::new("codex").join(CODEX_NAMES));
            names.into_iter().for_each(|(.., data)| take_names(data, &mut all));
        }
        // Outside, Claude Code's and Codex' folders are not inside one for the session.
        let inner = if tool == Tool::Opencode { "" } else { tool.name() };
        look_in(tool, Place::Separate, &agent::open_dir(tool), Path::new(inner), &mut all);
        if own {
            let theirs = if tool == Tool::Pi { ".pi/agent".into() } else { format!(".{}", tool.name()) };
            look_in(tool, Place::Own, &config::home().join(theirs), Path::new(inner), &mut all);
        }
    }
    for dir in [agent::open_dir(Tool::Codex), config::home().join(".codex")] {
        take_names(&std::fs::read(dir.join(CODEX_NAMES)).unwrap_or_default(), &mut all);
    }
    all.sort_by_key(|c| -c.when);
    Ok(all)
}

/// Where Codex notes the titles that it gives its chats, a line for each.
const CODEX_NAMES: &str = "session_index.jsonl";

fn take_names(index: &[u8], all: &mut [Found]) {
    for line in index.split(|b| *b == b'\n').filter_map(|l| serde_json::from_slice::<Value>(l).ok()) {
        let (Some(id), Some(name)) = (line["id"].as_str(), line["thread_name"].as_str()) else { continue };
        let this = |c: &&mut Found| c.tool == Tool::Codex && matches!(&c.chat, Chat::One(one) if one == id);
        if let Some(chat) = all.iter_mut().find(this).filter(|_| !name.trim().is_empty()) {
            chat.title = one_line(name);
        }
    }
}

/// Whether a file, named as in a session's folder, holds a chat.
fn is_chat(tool: Tool, path: &Path) -> bool {
    let parts: Vec<_> = path.iter().map(|p| p.to_string_lossy()).collect();
    let parts: Vec<&str> = parts.iter().map(|p| &**p).collect();
    match (tool, &parts[..]) {
        // Deeper ones are of the agents that it started.
        (Tool::Claude, ["claude", "projects", _, name]) => name.ends_with(".jsonl") && !name.starts_with("agent-"),
        (Tool::Codex, ["codex", "sessions", .., name]) => name.starts_with("rollout-") && name.ends_with(".jsonl"),
        (Tool::Pi, ["pi", "sessions", .., name]) => name.ends_with(".jsonl"),
        (Tool::Opencode, [name]) => *name == OPENCODE_LIST,
        _ => false,
    }
}

fn look_in(tool: Tool, place: Place, root: &Path, at: &Path, all: &mut Vec<Found>) {
    // `at` starts with the tool's name, which `root` stands for already.
    let inner: PathBuf = at.iter().skip((tool != Tool::Opencode) as usize).collect();
    for entry in std::fs::read_dir(root.join(inner)).into_iter().flatten().flatten() {
        let (path, Ok(kind)) = (at.join(entry.file_name()), entry.file_type()) else { continue };
        let first = path.iter().nth(1).map(|p| p.to_string_lossy().into_owned());
        if kind.is_dir() && matches!(first.as_deref(), Some("projects" | "sessions")) {
            look_in(tool, place, root, &path, all);
        } else if kind.is_file() && is_chat(tool, &path) {
            let Ok((data, bytes, when)) = ends(&entry.path()) else { continue };
            read(tool, place, when, bytes, &data, all);
        }
    }
}

/// A file, or of a long one the start and the end; its size and when it changed.
fn ends(path: &Path) -> Result<(Vec<u8>, u64, i64)> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    let when = meta.modified()?.duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let mut data = vec![];
    if meta.len() <= START + END {
        file.read_to_end(&mut data)?;
    } else {
        file.by_ref().take(START).read_to_end(&mut data)?;
        data.push(b'\n'); // ends the line that was cut
        file.seek(SeekFrom::End(-(END as i64)))?;
        file.read_to_end(&mut data)?;
    }
    Ok((data, meta.len(), when))
}

fn read(tool: Tool, place: Place, when: i64, bytes: u64, data: &[u8], all: &mut Vec<Found>) {
    if tool == Tool::Opencode {
        let list: Vec<Value> = serde_json::from_slice(data).unwrap_or_default();
        return all.extend(list.iter().filter_map(|c| opencode(place, c)));
    }
    let lines = data.split(|b| *b == b'\n').filter_map(|l| serde_json::from_slice::<Value>(l).ok());
    let mut c = Reader::default();
    match tool {
        Tool::Codex => lines.for_each(|l| c.codex(&l)),
        Tool::Pi => lines.for_each(|l| c.pi(&l)),
        _ => lines.for_each(|l| c.claude(&l)),
    }
    if c.helper || c.first.is_empty() {
        return; // another agent's, or nothing was said
    }
    let Ok(chat) = Chat::one(&c.id) else { return };
    let title = if c.title.is_empty() { c.first } else { c.title };
    all.push(Found {
        tool,
        place,
        chat,
        title: one_line(&title),
        folder: here(&c.folder),
        branch: printable(&c.branch),
        when,
        bytes,
        talk: c.talk,
    });
}

/// What has been read of one chat.
#[derive(Default)]
struct Reader {
    id: String,
    title: String,
    first: String,
    folder: String,
    branch: String,
    helper: bool,
    talk: Vec<(bool, String)>,
}

impl Reader {
    fn said(&mut self, user: bool, text: &str) {
        let text = one_line(text);
        // What the tools add themselves looks like this.
        if text.is_empty() || (user && (text.starts_with('<') || text.starts_with("# AGENTS.md"))) {
            return;
        }
        if user && self.first.is_empty() {
            self.first = text.clone();
        }
        if self.talk.len() == TALK {
            self.talk.remove(0);
        }
        self.talk.push((user, text));
    }

    fn claude(&mut self, line: &Value) {
        let take = |name: &str, to: &mut String| {
            if let Some(v) = line[name].as_str().filter(|v| !v.is_empty()) {
                *to = v.into();
            }
        };
        take("sessionId", &mut self.id);
        match line["type"].as_str() {
            Some("custom-title") => take("customTitle", &mut self.title),
            Some("ai-title") => take("aiTitle", &mut self.title),
            Some(who @ ("user" | "assistant")) if line["isSidechain"] != true && line["isMeta"] != true => {
                if self.folder.is_empty() {
                    take("cwd", &mut self.folder); // going on works only from where it began
                }
                take("gitBranch", &mut self.branch);
                texts(&line["message"]["content"], |t| self.said(who == "user", t));
            }
            _ => {}
        }
    }

    fn codex(&mut self, line: &Value) {
        let about = &line["payload"];
        match line["type"].as_str() {
            Some("session_meta") if self.id.is_empty() => {
                let text = |v: &Value| v.as_str().unwrap_or("").to_string();
                (self.id, self.folder) = (text(&about["id"]), text(&about["cwd"]));
                self.branch = text(&about["git"]["branch"]);
                self.helper = about["source"]["subagent"] != Value::Null;
            }
            Some("response_item") if about["type"] == "message" => {
                if let Some(who @ ("user" | "assistant")) = about["role"].as_str() {
                    texts(&about["content"], |t| self.said(who == "user", t));
                }
            }
            _ => {}
        }
    }
}

impl Reader {
    fn pi(&mut self, line: &Value) {
        let text = |v: &Value| v.as_str().unwrap_or("").to_string();
        match line["type"].as_str() {
            Some("session") if self.id.is_empty() => {
                (self.id, self.folder) = (text(&line["id"]), text(&line["cwd"]));
            }
            Some("session_info") => self.title = text(&line["name"]),
            Some("message") => {
                if let Some(who @ ("user" | "assistant")) = line["message"]["role"].as_str() {
                    texts(&line["message"]["content"], |t| self.said(who == "user", t));
                }
            }
            _ => {}
        }
    }
}

/// The texts of a message, which is one text or a list of pieces.
fn texts(content: &Value, mut each: impl FnMut(&str)) {
    match content {
        Value::String(s) => each(s),
        Value::Array(pieces) => pieces
            .iter()
            .filter(|p| matches!(p["type"].as_str(), Some("text" | "input_text" | "output_text")))
            .filter_map(|p| p["text"].as_str())
            .for_each(each),
        _ => {}
    }
}

fn one_line(text: &str) -> String {
    let start: String = text.trim_start().chars().take(2000).collect();
    printable(&start.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// The folder as this system names it: the sandbox on Windows sees C:\x as /mnt/c/x.
fn here(folder: &str) -> PathBuf {
    let folder = printable(folder);
    #[cfg(windows)]
    if let Some((drive, rest)) = folder.strip_prefix("/mnt/").and_then(|f| f.split_once('/')) {
        return format!("{}:\\{}", drive.to_uppercase(), rest.replace('/', "\\")).into();
    }
    folder.into()
}

// --- opencode keeps its chats in a database, so it is asked for a list after each session ---

/// In the session's folder, next to opencode's own.
pub const OPENCODE_LIST: &str = "opencode-chats.json";

/// For `opencode db`.
pub const OPENCODE_ASK: &str = "select s.id, s.title, s.directory, s.time_updated / 1000 as updated, \
    (select sum(length(data)) from part where session_id = s.id) as bytes, \
    (select json_group_array(json(said)) from (select json_object('user', json_extract(m.data, '$.role') = 'user', \
    'text', substr(json_extract(p.data, '$.text'), 1, 1000)) as said from part p join message m on m.id = p.message_id \
    where p.session_id = s.id and json_extract(p.data, '$.type') = 'text' order by p.time_created desc limit 6)) as talk \
    from session s where s.parent_id is null and s.time_archived is null order by s.time_updated desc limit 500";

fn opencode(place: Place, c: &Value) -> Option<Found> {
    let said: Vec<Value> = serde_json::from_str(c["talk"].as_str()?).ok()?;
    let user = |v: &Value| v["user"] == 1 || v["user"] == true;
    let talk: Vec<_> = said.iter().rev().map(|s| (user(s), one_line(s["text"].as_str().unwrap_or("")))).collect();
    let first = talk.iter().find(|(user, _)| *user)?.1.clone();
    let title = c["title"].as_str().filter(|t| !t.starts_with("New session - ")).map_or(first, one_line);
    Some(Found {
        tool: Tool::Opencode,
        place,
        chat: Chat::one(c["id"].as_str()?).ok()?,
        title,
        folder: here(c["directory"].as_str()?),
        branch: String::new(),
        when: c["updated"].as_i64()?,
        bytes: c["bytes"].as_u64().unwrap_or(0),
        talk,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lines(all: &[Value]) -> Vec<u8> {
        all.iter().map(|l| format!("{l}\n")).collect::<String>().into_bytes()
    }

    fn one(tool: Tool, data: &[u8]) -> Option<Found> {
        let mut all = vec![];
        read(tool, Place::Sandbox, 7, data.len() as u64, data, &mut all);
        all.pop()
    }

    #[test]
    fn claude_code() {
        let say = |who: &str, content: Value| json!({"type": who, "sessionId": "0a-1", "cwd": "/code/site", "gitBranch": "main", "message": {"content": content}});
        let mut chat = vec![
            say("user", json!("<system-reminder>x</system-reminder>")),
            say("user", json!("Fix the\n  \u{1b}[31mlogin page")),
            say("assistant", json!([{"type": "thinking", "thinking": "hm"}, {"type": "text", "text": "Done."}])),
        ];
        let found = one(Tool::Claude, &lines(&chat)).unwrap();
        assert_eq!(found.title, "Fix the [31mlogin page");
        assert_eq!((found.folder.to_str(), &found.branch[..]), (Some("/code/site"), "main"));
        assert_eq!(found.talk[1], (false, "Done.".into()));
        chat.push(json!({"type": "ai-title", "sessionId": "0a-1", "aiTitle": "Repair login"}));
        assert_eq!(one(Tool::Claude, &lines(&chat)).unwrap().title, "Repair login");
        assert!(one(Tool::Claude, &lines(&chat[..1])).is_none(), "nothing was said");
        let sly = json!({"type": "user", "sessionId": "--x", "message": {"content": "hi"}});
        assert!(one(Tool::Claude, &lines(&[sly])).is_none());
    }

    #[test]
    fn codex() {
        let say = |who: &str, kind: &str, text: &str| json!({"type": "response_item", "payload": {"type": "message", "role": who, "content": [{"type": kind, "text": text}]}});
        let mut chat = vec![
            json!({"type": "session_meta", "payload": {"id": "01a", "cwd": "/code/x", "git": {"branch": "dev"}}}),
            say("developer", "input_text", "rules"),
            say("user", "input_text", "<environment_context>x"),
            say("user", "input_text", "Add a test"),
            say("assistant", "output_text", "Added."),
        ];
        let found = one(Tool::Codex, &lines(&chat)).unwrap();
        assert_eq!((&found.title[..], &found.branch[..], found.talk.len()), ("Add a test", "dev", 2));
        let mut all = vec![found];
        take_names(b"{\"id\": \"01a\", \"thread_name\": \"Test the login\"}\nbroken\n", &mut all);
        assert_eq!(all[0].title, "Test the login");
        chat[0]["payload"]["source"] = json!({"subagent": "review"});
        assert!(one(Tool::Codex, &lines(&chat)).is_none());
    }

    #[test]
    fn pi() {
        let say = |who: &str, text: &str| json!({"type": "message", "id": "a1", "message": {"role": who, "content": [{"type": "text", "text": text}]}});
        let mut chat = vec![
            json!({"type": "session", "version": 3, "id": "01a2-b", "cwd": "/code/y"}),
            json!({"type": "message", "id": "a0", "message": {"role": "system", "content": "", "sections": {}}}),
            say("user", "Why is it slow?"),
            say("assistant", "The index is missing."),
        ];
        let found = one(Tool::Pi, &lines(&chat)).unwrap();
        assert_eq!(
            (&found.title[..], found.folder.to_str(), found.talk.len()),
            ("Why is it slow?", Some("/code/y"), 2)
        );
        assert_eq!(found.chat, Chat::one("01a2-b").unwrap());
        chat.push(json!({"type": "session_info", "name": "Slow search"}));
        assert_eq!(one(Tool::Pi, &lines(&chat)).unwrap().title, "Slow search");
        assert!(one(Tool::Pi, &lines(&chat[..2])).is_none(), "nothing was said");
    }

    #[test]
    fn opencode_list() {
        let talk = json!([{"user": 0, "text": "Pears."}, {"user": 1, "text": "Fruit?"}]).to_string();
        let mut list = json!([{"id": "ses_1", "title": "New session - 2026", "directory": "/code", "updated": 9, "bytes": 5, "talk": talk}]);
        let found = one(Tool::Opencode, list.to_string().as_bytes()).unwrap();
        assert_eq!((&found.title[..], found.when, found.talk[0].0), ("Fruit?", 9, true));
        list[0]["title"] = "About fruit".into();
        assert_eq!(one(Tool::Opencode, list.to_string().as_bytes()).unwrap().title, "About fruit");
        assert!(one(Tool::Opencode, b"broken").is_none());
    }

    #[test]
    fn only_chats() {
        assert!(is_chat(Tool::Claude, "claude/projects/-code/0a.jsonl".as_ref()));
        assert!(!is_chat(Tool::Claude, "claude/projects/-code/0a/subagents/agent-1.jsonl".as_ref()));
        assert!(!is_chat(Tool::Claude, "claude/history.jsonl".as_ref()));
        assert!(is_chat(Tool::Codex, "codex/sessions/2026/12/16/rollout-1.jsonl".as_ref()));
        assert!(is_chat(Tool::Pi, "pi/sessions/--code-y--/2026_01a.jsonl".as_ref()));
        assert!(is_chat(Tool::Pi, "pi/sessions/2026_01a.jsonl".as_ref()) && !is_chat(Tool::Pi, "pi/x.jsonl".as_ref()));
    }
}
