//! Web search without the sandbox: a small tool server for the agents (the "model context
//! protocol": JSON-RPC, one message per line) with one tool, which asks a private
//! SearXNG service.

use crate::config;
use anyhow::{Context, Result, anyhow, ensure};
use fleet_common::{
    VERSION,
    http::{self, Client, hyper},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io::BufRead, time::Duration};
use tokio::time::timeout;

/// The search service, if one is known and answers: the one named in direct.json,
/// else the one beside the control server.
pub async fn address() -> Option<String> {
    let known = config::direct().ok().and_then(|d| d.search);
    let address = match known {
        Some(a) => a.trim_end_matches('/').to_string(),
        None => {
            let server: hyper::Uri = config::logins().ok()?.first()?.url.parse().ok()?;
            format!("http://{}:8899", server.host()?)
        }
    };
    let url = address.parse().ok()?;
    timeout(Duration::from_secs(2), Client::plain().connect(&url)).await.ok()?.ok()?;
    Some(address)
}

/// Answers the agent's messages until it ends.
pub async fn serve(address: &str) -> Result<()> {
    for line in std::io::stdin().lock().lines() {
        let Ok(message) = serde_json::from_str::<Value>(&line?) else { continue };
        if message.get("id").is_none() {
            continue; // a notification
        }
        println!("{}", reply(address, &message).await);
    }
    Ok(())
}

async fn reply(address: &str, message: &Value) -> Value {
    let params = &message["params"];
    let result = match message["method"].as_str().unwrap_or("") {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "spr-web-search", "version": VERSION},
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": [{
            "name": "search",
            "description": "Search the web. Returns titles, addresses and short excerpts; open a result with WebFetch (or curl) to read it.",
            "inputSchema": {
                "type": "object",
                "required": ["query"],
                "properties": {"query": {"type": "string", "description": "What to search for"}},
            },
        }]}),
        "tools/call" => {
            let found = search(address, params["arguments"]["query"].as_str().unwrap_or("")).await;
            let failed = found.is_err();
            let text = found.unwrap_or_else(|e| format!("search failed: {e}"));
            json!({"content": [{"type": "text", "text": text}], "isError": failed})
        }
        _ => {
            let error = json!({"code": -32601, "message": "unknown method"});
            return json!({"jsonrpc": "2.0", "id": message["id"], "error": error});
        }
    };
    json!({"jsonrpc": "2.0", "id": message["id"], "result": result})
}

#[derive(Deserialize)]
struct Found {
    results: Vec<Hit>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Hit {
    title: Option<String>,
    url: Option<String>,
    content: Option<String>,
    #[serde(rename = "publishedDate")]
    date: Option<String>,
}

async fn search(address: &str, query: &str) -> Result<String> {
    ensure!(!query.trim().is_empty(), "empty query");
    let req = hyper::Request::get(format!("{address}/search?format=json&q={}", escape(query))).body(http::full(""))?;
    let reply = timeout(Duration::from_secs(25), async {
        let reply = Client::plain().send(req).await?;
        ensure!(reply.status() == 200, "the search service answered {}", reply.status());
        http::read(reply.into_body(), 8 << 20).await
    })
    .await
    .map_err(|_| anyhow!("the search service took too long"))?
    .context("the search service cannot be used")?;
    let found: Found = serde_json::from_slice(&reply).context("the search service's answer makes no sense")?;
    if found.results.is_empty() {
        return Ok("No results.".into());
    }
    let mut text = String::new();
    for (i, hit) in found.results.iter().take(10).enumerate() {
        text += &format!("{}. {}\n", i + 1, hit.title.as_deref().unwrap_or("(no title)"));
        for line in [&hit.url, &hit.date, &hit.content].into_iter().flatten().filter(|l| !l.is_empty()) {
            text += &format!("   {line}\n");
        }
    }
    Ok(text)
}

/// Writes a text so it can be part of an address.
fn escape(s: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
    s.bytes().map(|b| if plain(b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn answers_an_agent() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(http::serve(http::Listener::Tcp(listener), None, |req, _| async move {
            assert_eq!(req.uri().query(), Some("format=json&q=caf%C3%A9%20%26%20x"));
            http::json(200, &json!({"results": [{"title": "T", "url": "https://example.com", "content": null}]}))
        }));
        let ask = |m: Value| {
            let address = address.clone();
            async move { reply(&address, &m).await }
        };
        let tools = ask(json!({"id": 1, "method": "tools/list"})).await;
        assert_eq!(tools["result"]["tools"][0]["name"], "search");
        let call =
            json!({"id": 2, "method": "tools/call", "params": {"name": "search", "arguments": {"query": "café & x"}}});
        let found = ask(call).await;
        assert_eq!(found["result"]["content"][0]["text"], "1. T\n   https://example.com\n");
        assert_eq!(ask(json!({"id": 3, "method": "nope"})).await["error"]["code"], -32601);
        assert_eq!(search(&address, " ").await.unwrap_err().to_string(), "empty query");
    }
}
