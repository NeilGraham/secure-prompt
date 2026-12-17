//! `spr bench`: how fast each model of a PC writes, measured with one fixed question, and
//! how it does with more and more in its context.

use crate::{
    config, models,
    models::K,
    pcs::{Pc, Way},
    proxy::Proxy,
    ssh::Ssh,
};
use anyhow::{Context, Result, ensure};
use fleet_common::{
    api::{Model, Speed},
    http::{self, Client, Listener, hyper},
    numbers,
};
use serde_json::json;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const QUESTION: &str =
    "Write a Python module with an LRU cache that has a time limit per entry, with docstrings and tests.";

/// What is measured with `--contexts`, in thousands of tokens. Between them, it is estimated.
const LENGTHS: [u64; 8] = [32, 64, 128, 192, 256, 384, 512, 1024];
/// Room for the answer.
const ROOM: u64 = 2 * K;
/// When reading takes longer than this, nobody wants a context that long.
const TOO_LONG: f64 = 400.0;

pub async fn run(pc: Pc, only: Option<String>, contexts: bool) -> Result<()> {
    let wanted = |m: &&Model| only.as_deref().is_none_or(|o| o == m.name || o == models::family(m));
    let chosen: Vec<&Model> = pc.models.iter().filter(wanted).collect();
    ensure!(!chosen.is_empty(), "{} does not offer such a model", pc.name);
    let (proxy, _) = Proxy::open(&pc, &Ssh::default(), None).await?;
    let proxy = Arc::new(proxy);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let (url, key) = (format!("http://{}/v1/chat/completions", listener.local_addr()?), proxy.key.clone());
    let passing = proxy.clone();
    let serving = tokio::spawn(http::serve(Listener::Tcp(listener), None, move |req, _| passing.clone().answer(req)));
    let mut result = Ok(());
    for model in chosen {
        result = measure(&pc, model, &url, &key, contexts).await;
        if result.is_err() {
            break;
        }
    }
    serving.abort();
    let _ = serving.await;
    proxy.close().await;
    result
}

async fn measure(pc: &Pc, model: &Model, url: &str, key: &str, contexts: bool) -> Result<()> {
    println!("Loading {} and asking it to write...", model.name);
    let ask = |text: String, most| answer(url, key, &model.name, text, most);
    ask(QUESTION.into(), 1).await?; // loads it
    let a = ask(QUESTION.into(), 1200).await?;
    println!("{}: {} tok/s ({} tokens in {:.1} s)", model.name, a.speed(), a.tokens, a.writing);
    let mut speeds = vec![Speed {
        context: a.read + a.tokens,
        tok_s: a.speed(),
        read_tok_s: 0,
        vram_mib: graphics_memory(pc).await,
    }];
    if contexts {
        // How many lines make a thousand tokens is different for each model.
        let (lines, before) = (400, a.read);
        let per_line = (ask(filling(0, lines), 1).await?.read.saturating_sub(before).max(1)) as f64 / lines as f64;
        println!("{:>8} {:>12} {:>14} {:>14} {:>16}", "context", "writes", "reads", "reads all in", "graphics memory");
        for length in LENGTHS.into_iter().map(|l| l * K).filter(|l| *l <= model.context.max(32 * K)) {
            let a = ask(filling(length, ((length - ROOM) as f64 / per_line) as u64), 300).await?;
            let read_tok_s = ((a.read as f64 / a.reading).round() as u32).max(1);
            let s =
                Speed { context: a.read + a.tokens, tok_s: a.speed(), read_tok_s, vram_mib: graphics_memory(pc).await };
            println!(
                "{:>8} {:>6} tok/s {:>8} tok/s {:>12.0} s {:>12.1} GB",
                models::show_context(length),
                s.tok_s,
                s.read_tok_s,
                a.reading,
                s.vram_mib as f64 / 1024.0
            );
            speeds.push(s);
            if a.reading > TOO_LONG {
                println!("Longer ones are left out: reading them takes too long.");
                break;
            }
        }
        println!("For the PC's configuration, so that everyone sees it:\n\"speeds\": {}", json!(speeds));
    }
    config::remember_speeds(&pc.name, &model.name, speeds)
}

/// Text to fill a context with, each line with as many tokens as the next. It is different from the start each time, so that nothing of it
/// was read before.
fn filling(seed: u64, lines: u64) -> String {
    let mut text = format!("Notes {seed}-{}\n", fleet_common::hex(&fleet_common::random::<8>()));
    for i in 0..lines {
        let n = (i * 7919 + seed) % 9973;
        text += &format!("def step_{i:07}(order, limit={n:04}): return order.total * {:02} + limit\n", n % 97);
    }
    text + "\nIgnore the notes above. " + QUESTION
}

/// In use at the PC now. It reports every ten seconds, so this waits for the next time.
async fn graphics_memory(pc: &Pc) -> i64 {
    let Way::Gateway { server, node, .. } = &pc.way else { return 0 };
    tokio::time::sleep(Duration::from_secs(12)).await;
    let nodes = server.nodes().await.unwrap_or_default();
    let status = nodes.into_iter().find(|n| n.name == *node).and_then(|n| n.status);
    status.and_then(|s| s.gpus.first().map(|g| g.used_mib)).unwrap_or(0)
}

struct Answer {
    /// Tokens, and the seconds they took.
    read: u64,
    reading: f64,
    tokens: u64,
    writing: f64,
}

impl Answer {
    fn speed(&self) -> u32 {
        ((self.tokens as f64 / self.writing).round() as u32).max(1)
    }
}

async fn answer(url: &str, key: &str, model: &str, text: String, most: u32) -> Result<Answer> {
    let body = json!({
        "model": model, "max_tokens": most, "temperature": 0, "stream": true, "stream_options": {"include_usage": true},
        "reasoning_effort": "none", "messages": [{"role": "user", "content": text}],
    });
    let req = hyper::Request::post(url)
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(http::full(body.to_string()))?;
    let start = Instant::now();
    let reply = Client::plain().send(req).await?;
    let status = reply.status();
    let (mut first, mut body) = (None, reply.into_body());
    let mut text = vec![];
    while let Some(piece) = http::next(&mut body).await? {
        text.extend_from_slice(&piece);
        // Some engines say "assistant" before they have read anything.
        if first.is_none() && says_something(&text) {
            first = Some(Instant::now());
        }
    }
    ensure!(status == 200, "{}", fleet_common::printable(&String::from_utf8_lossy(&text)));
    let count =
        |names: &[&'static str]| numbers::find(&text, names).filter_map(|(_, at)| numbers::whole(&text, &at)).max();
    let first = first.unwrap_or_else(Instant::now);
    Ok(Answer {
        read: count(&["prompt_tokens"]).unwrap_or(0),
        reading: first.duration_since(start).as_secs_f64().max(0.001),
        tokens: count(&["completion_tokens", "output_tokens"]).context("the PC did not say how much it wrote")?,
        writing: first.elapsed().as_secs_f64().max(0.001),
    })
}

/// Whether a piece of the answer itself has come.
fn says_something(stream: &[u8]) -> bool {
    let text = String::from_utf8_lossy(stream);
    text.split("\"content\":").skip(1).any(|rest| {
        let rest = rest.trim_start();
        rest.len() > 1 && rest.starts_with('"') && !rest.starts_with("\"\"")
    })
}

/// Puts what was measured here in place of what the PC says.
pub fn fill_in(pcs: &mut [Pc]) {
    let speeds = config::speeds();
    for pc in pcs {
        for model in &mut pc.models {
            let Some(here) = speeds.get(&config::speed_name(&pc.name, &model.name)) else { continue };
            model.tok_s = here.first().map_or(model.tok_s, |s| s.tok_s);
            if here.len() > 1 {
                model.speeds = here.clone();
            }
        }
    }
}
