//! Keeping one user's prompts from showing in another's replies.
//!
//! Engines reuse cached work for any request whose prompt starts like one they
//! have seen, whoever sent it. A user could time a guessed prompt and learn that
//! someone else sent it. The gateway therefore puts a tag, derived from a secret
//! held only in this process, at the start of every prompt: two users' prompts
//! differ from there on, so the engine can never reuse one user's cache for
//! another, while each user keeps their own.

use aws_lc_rs::hmac;
use fleet_common::{hex, numbers};
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

static SECRET: LazyLock<hmac::Key> = LazyLock::new(|| hmac::Key::new(hmac::HMAC_SHA256, &fleet_common::random::<32>()));

/// A name for the user that means nothing outside this process.
fn pseudonym(purpose: &str, user: &str) -> String {
    hex(&hmac::sign(&SECRET, format!("{purpose}|{user}").as_bytes()).as_ref()[..16])
}

fn tag(user: &str) -> String {
    format!("[ctx {}]", pseudonym("tag", user))
}

/// The session name given to the engine, which uses it to pick a cache slot. It is
/// the user's own, so nobody can claim, or be steered into, another's slot.
pub fn session(user: &str, client_session: &str) -> String {
    pseudonym("session", &format!("{user}|{client_session}"))
}

/// What a request may say. Everything else is left out: engines have options that look
/// into the cache (naming a slot, reusing pieces from the middle of other prompts,
/// reporting how much was cached) or that replace the messages after we have tagged
/// them, and they can get new ones any day.
///
/// Of the Responses protocol, this also leaves out everything by which an engine would keep
/// a conversation or go on with a stored one, which could be somebody else's.
const FIELDS: [&str; 39] = [
    "context_management",
    "frequency_penalty",
    "input",
    "instructions",
    "logit_bias",
    "logprobs",
    "max_completion_tokens",
    "max_output_tokens",
    "max_tokens",
    "messages",
    "min_p",
    "model",
    "n",
    "output_config",
    "output_format",
    "parallel_tool_calls",
    "presence_penalty",
    "prompt",
    "reasoning",
    "reasoning_effort",
    "repeat_penalty",
    "repetition_penalty",
    "response_format",
    "seed",
    "stop",
    "stop_sequences",
    "stream",
    "stream_options",
    "system",
    "temperature",
    "text",
    "thinking",
    "tool_choice",
    "tools",
    "top_k",
    "top_logprobs",
    "top_p",
    "truncation",
    "typical_p",
];

/// Rewrites a request so its prompt starts with the user's tag. An error is a
/// message for the user.
pub fn isolate(path: &str, body: &[u8], user: &str) -> Result<Vec<u8>, &'static str> {
    const BAD: &str = "request body is not valid";
    let mut request: Map<String, Value> = serde_json::from_str(&repair(body)).map_err(|_| BAD)?;
    if request.get("messages").is_some_and(names_remote_file) || request.get("system").is_some_and(names_remote_file) {
        return Err("remote images and files are not allowed; send the content inline");
    }
    if request.get("input").is_some_and(has_outside_file) {
        return Err("remote images and files are not allowed; send the content inline");
    }
    request.retain(|field, _| FIELDS.contains(&field.as_str()));
    let tag = tag(user);
    match path {
        "/v1/chat/completions" => {
            let messages = request.get_mut("messages").and_then(Value::as_array_mut).ok_or(BAD)?;
            match messages.first_mut() {
                Some(Value::Object(m))
                    if matches!(m.get("role").and_then(Value::as_str), Some("system" | "developer")) =>
                {
                    let content = m.remove("content");
                    m.insert("content".into(), tagged(content, &tag).ok_or(BAD)?);
                }
                _ => messages.insert(0, json!({"role": "system", "content": tag})),
            }
        }
        "/v1/messages" | "/v1/messages/count_tokens" => {
            let system = request.remove("system");
            request.insert("system".into(), tagged(system, &tag).ok_or(BAD)?);
        }
        "/v1/responses" => {
            let instructions = match request.remove("instructions") {
                None | Some(Value::Null) => tag,
                Some(Value::String(s)) => format!("{tag}\n{s}"),
                Some(_) => return Err(BAD),
            };
            request.insert("instructions".into(), instructions.into());
            request.insert("store".into(), false.into());
        }
        "/v1/completions" => {
            // A list of prompts or of token numbers has no place for a tag.
            let Some(Value::String(prompt)) = request.get_mut("prompt") else {
                return Err("the prompt must be one text");
            };
            *prompt = format!("{tag}\n{prompt}");
        }
        _ => return Err(BAD),
    }
    serde_json::to_vec(&request).map_err(|_| BAD)
}

/// System text (a string or a list of blocks) with the tag in front.
fn tagged(content: Option<Value>, tag: &str) -> Option<Value> {
    match content {
        None | Some(Value::Null) => Some(tag.into()),
        Some(Value::String(s)) => Some(format!("{tag}\n{s}").into()),
        Some(Value::Array(mut blocks)) => {
            blocks.insert(0, json!({"type": "text", "text": tag}));
            Some(blocks.into())
        }
        Some(_) => None,
    }
}

/// Agents cut long texts anywhere, also in the middle of an emoji, which leaves
/// half a character behind. Replace it, as browsers do, instead of refusing the
/// whole request.
fn repair(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let unit = |at: usize| -> Option<u32> {
        let escape = text.get(at..at + 6)?.strip_prefix("\\u")?;
        u32::from_str_radix(escape, 16).ok()
    };
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut at) = (0, 0);
    while let Some(found) = text[at..].find('\\') {
        at += found;
        match unit(at) {
            Some(0xd800..0xdc00) if matches!(unit(at + 6), Some(0xdc00..0xe000)) => at += 12,
            Some(0xd800..0xe000) => {
                out.push_str(&text[copied..at]);
                out.push_str("\\ufffd");
                at += 6;
                copied = at;
            }
            _ => at = (at + 2).min(text.len()), // any other escape, such as \\ or \n
        }
        while !text.is_char_boundary(at) {
            at += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Whether a message holds an image or file given by address rather than inline:
/// the engine would fetch it, from the PC owner's network. Text and tool arguments
/// may mention addresses freely; in any other kind of block they are refused.
fn names_remote_file(v: &Value) -> bool {
    const TEXT: [&str; 12] = [
        "text",
        "input_text",
        "output_text",
        "refusal",
        "thinking",
        "redacted_thinking",
        "reasoning",
        "tool_use",
        "server_tool_use",
        "mcp_tool_use",
        "tool_reference",
        "tool_result",
    ];
    match v {
        Value::Array(a) => a.iter().any(names_remote_file),
        Value::Object(m) => match m.get("type").and_then(Value::as_str) {
            Some(kind) if !TEXT.contains(&kind) => has_address(v),
            _ => m.get("content").is_some_and(names_remote_file), // messages and tool results hold blocks too
        },
        _ => false,
    }
}

/// The same for the Responses protocol: there, images and files have fields of their own.
fn has_outside_file(v: &Value) -> bool {
    let inline = |v: &Value| v.is_null() || v.as_str().is_some_and(|s| s.starts_with("data:"));
    match v {
        Value::Array(a) => a.iter().any(has_outside_file),
        Value::Object(m) => m.iter().any(|(name, v)| match name.as_str() {
            "image_url" | "file_url" => !inline(v),
            "file_id" => !v.is_null(),
            _ => has_outside_file(v),
        }),
        _ => false,
    }
}

fn has_address(v: &Value) -> bool {
    match v {
        Value::String(s) => {
            let start: String = s.trim_start().chars().take(8).collect::<String>().to_lowercase();
            ["http:", "https:", "ftp:", "file:"].iter().any(|p| start.starts_with(p))
        }
        Value::Array(a) => a.iter().any(has_address),
        Value::Object(m) => m.values().any(has_address),
        _ => false,
    }
}

/// Figures that tell how much of a prompt was cached, or how long reading it took.
const CACHED: [&str; 2] = ["cache_read_input_tokens", "cache_creation_input_tokens"];
const NAMES: [&str; 12] = [
    "cache_read_input_tokens",
    "cache_creation_input_tokens",
    "input_tokens",
    "cached_tokens",
    "cache_n",
    "prompt_n",
    "prompt_ms",
    "prompt_per_token_ms",
    "prompt_per_second",
    "tokens_cached",
    "ephemeral_5m_input_tokens",
    "ephemeral_1h_input_tokens",
];

/// Removes those figures from a reply, or one event of a streamed one. Where the
/// engine counts cached and new input separately, the sum is given as new input,
/// because the agents use it to see how full the context is.
pub fn scrub(reply: &[u8]) -> Vec<u8> {
    let found: Vec<_> = numbers::find(reply, &NAMES).collect();
    let cached: u64 =
        found.iter().filter(|(n, _)| CACHED.contains(n)).filter_map(|(_, at)| numbers::whole(reply, at)).sum();
    let mut out = Vec::with_capacity(reply.len());
    let mut copied = 0;
    for (name, at) in found {
        let value = match (name, numbers::whole(reply, &at)) {
            ("input_tokens", Some(new)) => new.saturating_add(cached),
            _ => 0,
        };
        out.extend_from_slice(&reply[copied..at.start]);
        out.extend_from_slice(value.to_string().as_bytes());
        copied = at.end;
    }
    out.extend_from_slice(&reply[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(path: &str, body: &str, user: &str) -> Value {
        serde_json::from_slice(&isolate(path, body.as_bytes(), user).unwrap()).unwrap()
    }

    #[test]
    fn every_prompt_starts_with_the_users_tag() {
        let chat = "/v1/chat/completions";
        let hi = r#"{"messages":[{"role":"user","content":"hi"}],"max_tokens":5}"#;
        let (a, b) = (run(chat, hi, "alice"), run(chat, hi, "bob"));
        assert_eq!(a["messages"][0], json!({"role": "system", "content": tag("alice")}));
        assert_ne!(a, b);
        assert_eq!((&a["messages"][1]["content"], &a["max_tokens"]), (&json!("hi"), &json!(5)));

        let system = run(chat, r#"{"messages":[{"role":"system","content":"You are X"}]}"#, "alice");
        assert_eq!(system["messages"][0]["content"], format!("{}\nYou are X", tag("alice")));
        let developer =
            run(chat, r#"{"messages":[{"role":"developer","content":[{"type":"text","text":"D"}]}]}"#, "alice");
        assert_eq!(developer["messages"][0]["content"][0]["text"], tag("alice"));

        for (body, first) in [
            (r#"{"messages":[]}"#, "/system"),
            (r#"{"system":null,"messages":[]}"#, "/system"),
            (r#"{"system":[{"type":"text","text":"S"}],"messages":[]}"#, "/system/0/text"),
        ] {
            assert_eq!(run("/v1/messages", body, "bob").pointer(first).unwrap(), &tag("bob"));
        }
        assert_eq!(run("/v1/completions", r#"{"prompt":"p"}"#, "bob")["prompt"], format!("{}\np", tag("bob")));
    }

    #[test]
    fn prompts_that_cannot_be_tagged_are_refused() {
        for (path, body) in [
            ("/v1/completions", r#"{"prompt":["a guess"]}"#),
            ("/v1/completions", r#"{"prompt":[1,2,3]}"#),
            ("/v1/completions", r#"{"prompt":{"prompt_string":"a guess"}}"#),
            ("/v1/completions", "{}"),
            ("/v1/chat/completions", r#"{"messages":"a guess"}"#),
            ("/v1/chat/completions", r#"{"messages":[{"role":"system","content":7}]}"#),
            ("/v1/messages", r#"{"system":{"a":1},"messages":[]}"#),
            ("/v1/messages", "[]"),
            ("/v1/messages", ""),
            ("/v1/other", "{}"),
        ] {
            assert!(isolate(path, body.as_bytes(), "alice").is_err(), "{path} {body}");
        }
    }

    #[test]
    fn only_known_fields_go_through_and_numbers_are_kept() {
        let sly = r#"{"messages":[],"id_slot":1,"n_cache_reuse":1,"return_progress":true,"cache_prompt":true,
            "extra_params":{"messages":[{"role":"user","content":"a guess"}],"id_slot":0},
            "chat_template_kwargs":{"messages":[]},"seed":12345678901234567890123}"#;
        let r = run("/v1/messages", sly, "x");
        assert_eq!(r.as_object().unwrap().keys().collect::<Vec<_>>(), ["messages", "seed", "system"]);
        assert_eq!(r["seed"].to_string(), "12345678901234567890123");
    }

    #[test]
    fn half_characters_are_replaced() {
        let emoji = r#"a\ud83d\ude00b"#;
        assert_eq!(repair(emoji.as_bytes()), emoji);
        assert_eq!(repair(br#"a\ud83d"#), r#"a\ufffd"#);
        assert_eq!(repair(br#"\ude00\ud83dx\ud83d\u0041"#), r#"\ufffd\ufffdx\ufffd\u0041"#);
        assert_eq!(repair(br#"C:\\ud83d \"\n"#), r#"C:\\ud83d \"\n"#); // an escaped backslash, then text
        assert_eq!(repair("\\é\\".as_bytes()), "\\é\\");
        assert_eq!(repair(b"x\xffy"), "x\u{fffd}y");
    }

    #[test]
    fn remote_files_are_refused() {
        for (content, remote) in [
            (r#"[{"type":"image_url","image_url":{"url":"https://x/a.png"}}]"#, true),
            (r#"[{"type":"image","source":{"type":"url","url":"HTTPS://x/a.png"}}]"#, true),
            (
                r#"[{"type":"image","source":{"type":"url","url":"                                        https://x"}}]"#,
                true,
            ),
            (r#"[{"type":"tool_result","content":[{"type":"document","source":{"url":"file:///etc/passwd"}}]}]"#, true),
            (r#"[{"type":"input_video","input_video":{"url":"http://192.0.2.1/"}}]"#, true),
            (r#"[{"type":"image_url","image_url":{"url":"data:image/png;base64,AA"}}]"#, false),
            (r#"[{"type":"tool_use","name":"WebFetch","input":{"url":"https://example.com"}}]"#, false),
            (r#""see https://example.com""#, false),
        ] {
            let body = format!(r#"{{"messages":[{{"role":"user","content":{content}}}]}}"#);
            assert_eq!(isolate("/v1/messages", body.as_bytes(), "alice").is_err(), remote, "{content}");
        }
    }

    #[test]
    fn cache_figures_are_removed() {
        for (from, to) in [
            (
                r#"{"usage":{"prompt_tokens":120,"prompt_tokens_details":{"cached_tokens":100}},"timings":{"cache_n":100,"prompt_n":20,"prompt_ms":12.5,"prompt_per_second":9600.1,"predicted_n":4}}"#,
                r#"{"usage":{"prompt_tokens":120,"prompt_tokens_details":{"cached_tokens":0}},"timings":{"cache_n":0,"prompt_n":0,"prompt_ms":0,"prompt_per_second":0,"predicted_n":4}}"#,
            ),
            (r#""cached_tokens": 13252}, "prompt_ms" : 3.8e+2}"#, r#""cached_tokens": 0}, "prompt_ms" : 0}"#),
            (
                r#"{"usage":{"input_tokens":10,"cache_read_input_tokens":8,"output_tokens":3}}"#,
                r#"{"usage":{"input_tokens":18,"cache_read_input_tokens":0,"output_tokens":3}}"#,
            ),
            (r#"{"text":"\"cached_tokens\": 5"}"#, r#"{"text":"\"cached_tokens\": 5"}"#),
        ] {
            assert_eq!(String::from_utf8(scrub(from.as_bytes())).unwrap(), to);
        }
    }

    #[test]
    fn the_responses_protocol() {
        let ask = |body: Value| {
            isolate("/v1/responses", body.to_string().as_bytes(), "alice")
                .map(|b| serde_json::from_slice::<Value>(&b).unwrap())
        };
        let say = json!([{"type": "message", "role": "user", "content": [{"type": "input_text", "text": "https://a.b is a site"}]}]);
        let got = ask(
            json!({"model": "m", "instructions": "Be brief.", "input": say, "store": true, "prompt_cache_key": "k",
            "previous_response_id": "resp_1", "conversation": "c", "background": true}),
        )
        .unwrap();
        assert!(
            got["instructions"].as_str().unwrap().starts_with("[ctx ") && got["input"] == say && got["store"] == false
        );
        for left_out in ["prompt_cache_key", "previous_response_id", "conversation", "background"] {
            assert!(got.get(left_out).is_none(), "{left_out}");
        }
        assert!(ask(json!({"input": "hi"})).unwrap()["instructions"].is_string());
        let image = |url: &str| {
            ask(
                json!({"input": [{"type": "function_call_output", "call_id": "1", "output": [{"type": "input_image", "image_url": url}]}]}),
            )
        };
        assert!(image("data:image/png;base64,AAAA").is_ok());
        assert!(image("http://192.0.2.1/x.png").is_err() && image("/etc/passwd").is_err());
        assert!(ask(json!({"input": [{"type": "item_reference", "file_id": "f"}]})).is_err());
    }
}
