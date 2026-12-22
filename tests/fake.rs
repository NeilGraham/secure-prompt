//! Stands in for the programs the tests cannot use: the engine on a model PC, and the
//! agent on the user's computer.

use fleet_common::http::{self, Bytes, Client, Listener, Relay, Request, Response, full, header, hyper};
use serde_json::{Value, json};
use std::{io::Write, path::PathBuf, time::Duration};

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("engine") => engine(&args[1], (&args[2]).into()).await,
        _ if std::env::args().next().is_some_and(|p| p.ends_with("/noca")) => noca(&args).await,
        Some("ssh") => ssh(&args[1], (&args[2]).into(), &args[3..]).await,
        _ => agent(&args).await,
    }
}

fn note(dir: &std::path::Path, name: &str, text: &str) {
    let mut f = std::fs::File::options().create(true).append(true).open(dir.join(name)).unwrap();
    writeln!(f, "{text}").unwrap();
}

/// Answers like an engine, and notes in `dir` what it was asked.
async fn engine(port: &str, dir: PathBuf) {
    println!("loading the model");
    let listener = tokio::net::TcpListener::bind(format!("127.0.0.1:{port}")).await.unwrap();
    http::serve(Listener::Tcp(listener), None, move |req, _| answer(req, dir.clone())).await;
}

async fn answer(req: Request, dir: PathBuf) -> Response {
    let (head, body) = req.into_parts();
    if head.uri.path() == "/health" {
        return http::json(200, &json!({"status": "ok"}));
    }
    println!("request to {}", head.uri.path()); // must not reach the log on disk
    let key = head.headers.get("authorization").and_then(|v| v.to_str().ok());
    if key != Some("Bearer engine-key") {
        return http::json(401, &json!({"error": "wrong key"}));
    }
    if head.method == "GET" {
        // With several models, it says which is loaded.
        let Ok(loaded) = std::fs::read_to_string(dir.join("loaded")) else {
            return http::json(200, &json!({"data": [{"id": "qwen4"}]}));
        };
        let row = |m: &str| json!({"id": m, "status": if loaded.trim() == m { "loaded" } else { "unloaded" }});
        return http::json(200, &json!({"data": [row("qwen4"), row("deepseek")]}));
    }
    let body: Value = serde_json::from_slice(&http::read(body, 64 << 20).await.unwrap()).unwrap();
    note(&dir, "requests", &body.to_string());
    if body.to_string().contains("take your time") {
        let _note = OnDrop(dir);
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
    // A stream whose figures are cut in two.
    let pieces = [
        "data: {\"type\":\"message_start\",\"usage\":{\"input_tokens\":12,\"cache_read_input_tok",
        "ens\": 300}}\n\ndata: {\"text\":\"hello from the model\"}\n\n",
        "data: {\"usage\":{\"output_tokens\":4}}\n\n",
    ];
    stream(pieces).await
}

struct OnDrop(PathBuf);
impl Drop for OnDrop {
    fn drop(&mut self) {
        note(&self.0, "cancelled", "yes");
    }
}

/// hyper's bodies that arrive in pieces come from connections, so make one.
async fn stream(pieces: [&'static str; 3]) -> Response {
    let (here, mut there) = tokio::io::duplex(1000);
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _ = there.read(&mut [0; 1000]).await; // the request comes first
        there.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n").await.unwrap();
        for piece in pieces {
            there.write_all(piece.as_bytes()).await.unwrap();
            there.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    });
    let req = hyper::Request::get("http://x/").body(full("")).unwrap();
    let reply = http::Connection::new(here, ()).send(req).await.unwrap();
    let mut out = Response::new(Relay::body(reply.into_body(), |piece: Option<Bytes>| piece.unwrap_or_default()));
    out.headers_mut().insert(header::CONTENT_TYPE, "text/event-stream".parse().unwrap());
    out
}

/// NOCA, as far as spr uses it. What it knows is in a file in the home folder.
async fn noca(args: &[String]) {
    let file = PathBuf::from(std::env::var("HOME").unwrap()).join("noca.json");
    let text = std::fs::read_to_string(&file).unwrap_or(r#"{"routes": [], "providers": []}"#.into());
    let mut state: Value = serde_json::from_str(&text).unwrap();
    let after = |flag: &str| args.iter().position(|a| a == flag).map(|i| args[i + 1].clone());
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let place = |list: &Value, key: &str, name: &str| list.as_array().unwrap().iter().position(|e| e[key] == name);
    let route = |alias: &str| {
        json!({"alias": alias, "provider": after("--provider"), "model": after("--model"),
            "capability": after("--capability"), "timeout": after("--timeout").unwrap().parse::<u64>().unwrap()})
    };
    match words[..] {
        ["--output", "json", "router", "status"] => {
            let pid = &state["pid"];
            println!("{}", json!({"healthy": !pid.is_null(), "pid": pid, "listen": "127.0.0.1:8090"}));
        }
        ["--output", "json", "router", what, "list"] => {
            let all = format!("{what}s");
            println!("{}", json!({&all: state[&all]}));
        }
        ["router", "start"] => state["pid"] = 7.into(),
        ["router", "stop"] => state["pid"] = Value::Null,
        ["router", "provider", "create", ..] => {
            let new = json!({"name": after("--name"), "url": after("--base-url"), "key": after("--api-key-env")});
            state["providers"].as_array_mut().unwrap().push(new);
        }
        ["router", "provider", "update", name, ..] => {
            let at = place(&state["providers"], "name", name).unwrap();
            state["providers"][at]["url"] = after("--base-url").into();
        }
        ["router", "provider", "delete", name] => {
            let at = place(&state["providers"], "name", name).unwrap();
            state["providers"].as_array_mut().unwrap().remove(at);
        }
        ["router", "route", "add", ..] => {
            let new = route(&after("--alias").unwrap());
            assert!(place(&state["routes"], "alias", new["alias"].as_str().unwrap()).is_none());
            state["routes"].as_array_mut().unwrap().push(new);
        }
        ["router", "route", "update", alias, ..] => {
            let at = place(&state["routes"], "alias", alias).unwrap();
            state["routes"][at] = route(alias);
        }
        ["router", "route", "remove", alias] => {
            let at = place(&state["routes"], "alias", alias).unwrap();
            state["routes"].as_array_mut().unwrap().remove(at);
        }
        // A task: it asks the model behind a route.
        ["ask", alias, ..] => {
            let r = &state["routes"][place(&state["routes"], "alias", alias).unwrap()];
            let p = &state["providers"][place(&state["providers"], "name", r["provider"].as_str().unwrap()).unwrap()];
            let key = std::env::var(p["key"].as_str().unwrap()).unwrap();
            let body = json!({"model": r["model"], "messages": [{"role": "user", "content": "look at the screen"}]});
            let req = hyper::Request::post(format!("{}/v1/chat/completions", p["url"].as_str().unwrap()))
                .header("authorization", format!("Bearer {key}"))
                .header("content-type", "application/json")
                .body(full(body.to_string()))
                .unwrap();
            let reply = Client::plain().send(req).await.unwrap();
            println!("status {} from {}", reply.status().as_u16(), r["model"]);
            println!("{}", String::from_utf8_lossy(&http::read(reply.into_body(), 1 << 20).await.unwrap()));
            if words.last() == Some(&"wait") {
                tokio::time::sleep(Duration::from_secs(600)).await;
            }
        }
        _ => panic!("noca {args:?}"),
    }
    std::fs::write(file, state.to_string()).unwrap();
}

/// An SSH connection to a PC whose engine listens on `port` here.
async fn ssh(port: &str, dir: PathBuf, args: &[String]) {
    let engine = format!("127.0.0.1:{port}");
    let after = |flag: &str| args.iter().position(|a| a == flag).map(|i| args[i + 1].clone());
    let (mut input, mut output) = (tokio::io::stdin(), tokio::io::stdout());
    if after("-W").is_some() {
        let to = tokio::net::TcpStream::connect(engine).await.unwrap();
        let (mut from_engine, mut to_engine) = to.into_split();
        tokio::spawn(async move { tokio::io::copy(&mut input, &mut to_engine).await });
        let _ = tokio::io::copy(&mut from_engine, &mut output).await;
    } else if args.last().unwrap() == "bash -s" {
        println!("ready\nNVIDIA GeForce RTX 4090, 24564, 1000\nperson");
        println!(r#"{{"name": "qwen4", "size_gb": 27}}"#);
    } else {
        if let Some(forward) = after("-L") {
            let here = forward.strip_suffix(":127.0.0.1:8080").unwrap();
            let listener = tokio::net::TcpListener::bind(here).await.unwrap();
            tokio::spawn(async move {
                while let Ok((mut from, _)) = listener.accept().await {
                    let mut to = tokio::net::TcpStream::connect(&engine).await.unwrap();
                    tokio::spawn(async move { tokio::io::copy_bidirectional(&mut from, &mut to).await });
                }
            });
        }
        println!("READY engine-key 65536");
        let _ = tokio::io::copy(&mut input, &mut tokio::io::sink()).await;
        note(&dir, "unloaded", "yes"); // the client is gone
    }
}

/// Does what its arguments say, one after the other.
async fn agent(args: &[String]) {
    let env = |name: &str| std::env::var(name).unwrap_or_default();
    if args == ["debug", "rg", "files", "--limit", "1"] {
        // What opencode does on first use.
        let bin = PathBuf::from(env("XDG_CACHE_HOME")).join("opencode/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("rg"), "").unwrap();
        return;
    }
    // Each session keeps a file of its own, as Claude Code does.
    let chats = PathBuf::from(env("CLAUDE_CONFIG_DIR")).join("chats");
    let this_one = format!("{:?}", std::time::SystemTime::now());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--continue" => {
                for chat in std::fs::read_dir(&chats).into_iter().flatten().flatten() {
                    print!("{}", std::fs::read_to_string(chat.path()).unwrap());
                }
            }
            "until" => {
                let file = args.next().unwrap();
                while !std::path::Path::new(file).exists() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            "say" | "ask" => {
                let text = args.next().unwrap();
                std::fs::create_dir_all(&chats).unwrap();
                note(&chats, &this_one, text);
                let mut body = json!({"stream": true, "system": "be nice", "id_slot": 0,
                    "messages": [{"role": "user", "content": text}]});
                if arg == "ask" {
                    body["model"] = text.as_str().into(); // a model by its name
                }
                let req = hyper::Request::post(format!("{}/v1/messages?beta=true", env("ANTHROPIC_BASE_URL")))
                    .header("authorization", format!("Bearer {}", env("ANTHROPIC_AUTH_TOKEN")))
                    .header("content-type", "application/json")
                    .body(full(body.to_string()))
                    .unwrap();
                match Client::plain().send(req).await {
                    Ok(reply) => {
                        println!("status {}", reply.status().as_u16());
                        let body = http::read(reply.into_body(), 1 << 20).await.unwrap();
                        println!("{}", String::from_utf8_lossy(&body));
                    }
                    Err(e) => println!("error {e:#}"),
                }
            }
            "write" => {
                let path = args.next().unwrap();
                println!("write {path}: {}", if std::fs::write(path, "x").is_ok() { "done" } else { "refused" });
            }
            "sh" => {
                let line = args.next().unwrap();
                println!("sh: {:?}", std::process::Command::new("sh").args(["-c", line]).status().unwrap().success());
            }
            "connect" => {
                let to = args.next().unwrap();
                println!("connect: {}", if std::net::TcpStream::connect(to).is_ok() { "done" } else { "refused" });
            }
            "read" => {
                let path = args.next().unwrap();
                println!("read {path}: {}", std::fs::read_to_string(path).unwrap_or("refused".into()));
            }
            "proxy" => {
                // As curl does it, through the proxy it finds in the environment or, without one,
                // through the only address there is.
                use std::io::Read;
                let to = args.next().unwrap();
                let model = env("ANTHROPIC_BASE_URL");
                let address = model.strip_prefix("http://").unwrap();
                let key =
                    fleet_common::sign::encode_standard(format!("spr:{}", env("ANTHROPIC_AUTH_TOKEN")).as_bytes());
                let mut proxy = std::net::TcpStream::connect(address).unwrap();
                write!(proxy, "CONNECT {to} HTTP/1.1\r\nHost: {to}\r\nProxy-Authorization: Basic {key}\r\n\r\n")
                    .unwrap();
                let mut answer = String::new();
                let _ = proxy.read_to_string(&mut answer);
                println!("proxy {to}: {answer}");
            }
            "env" => println!("{}", env(args.next().unwrap())),
            "wait" => tokio::time::sleep(Duration::from_secs(600)).await,
            "exit" => std::process::exit(args.next().unwrap().parse().unwrap()),
            _ => {}
        }
    }
}
