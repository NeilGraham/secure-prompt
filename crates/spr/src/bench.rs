//! `spr bench`: how fast each model of a PC writes, measured with one fixed question.

use crate::{config, pcs::Pc, proxy::Proxy, ssh::Ssh};
use anyhow::{Context, Result, ensure};
use fleet_common::{
    http::{self, Client, Listener, hyper},
    numbers,
};
use serde_json::json;
use std::{sync::Arc, time::Instant};

const QUESTION: &str =
    "Write a Python module with an LRU cache that has a time limit per entry, with docstrings and tests.";

pub async fn run(pc: Pc) -> Result<()> {
    ensure!(!pc.models.is_empty(), "{} does not say which models it has", pc.name);
    let (proxy, _) = Proxy::open(&pc, &Ssh::default(), None).await?;
    let proxy = Arc::new(proxy);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let (url, key) = (format!("http://{}/v1/chat/completions", listener.local_addr()?), proxy.key.clone());
    let passing = proxy.clone();
    let serving = tokio::spawn(http::serve(Listener::Tcp(listener), None, move |req, _| passing.clone().answer(req)));
    let mut result = Ok(());
    for model in &pc.models {
        result = async {
            println!("Loading {} and asking it to write...", model.name);
            answer(&url, &key, &model.name, 1).await?; // loads it
            let (tokens, seconds) = answer(&url, &key, &model.name, 1200).await?;
            let speed = ((tokens as f64 / seconds).round() as u32).max(1);
            config::remember_speed(&pc.name, &model.name, speed)?;
            println!("{}: {speed} tok/s ({tokens} tokens in {seconds:.1} s)", model.name);
            Ok(())
        }
        .await;
        if result.is_err() {
            break;
        }
    }
    serving.abort();
    let _ = serving.await;
    proxy.close().await;
    result
}

/// The tokens of one answer, and the time from its first piece to its last.
async fn answer(url: &str, key: &str, model: &str, most: u32) -> Result<(u64, f64)> {
    let body = json!({
        "model": model, "max_tokens": most, "temperature": 0, "stream": true, "stream_options": {"include_usage": true},
        "reasoning_effort": "none", "messages": [{"role": "user", "content": QUESTION}],
    });
    let req = hyper::Request::post(url)
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(http::full(body.to_string()))?;
    let reply = Client::plain().send(req).await?;
    let status = reply.status();
    let (mut first, mut body) = (None, reply.into_body());
    let mut text = vec![];
    while let Some(piece) = http::next(&mut body).await? {
        first.get_or_insert_with(Instant::now);
        text.extend_from_slice(&piece);
    }
    ensure!(status == 200, "{}", fleet_common::printable(&String::from_utf8_lossy(&text)));
    let names = ["completion_tokens", "output_tokens"];
    let tokens = numbers::find(&text, &names).filter_map(|(_, at)| numbers::whole(&text, &at)).max();
    Ok((
        tokens.context("the PC did not say how much it wrote")?,
        first.map_or(0.0, |t| t.elapsed().as_secs_f64()).max(0.001),
    ))
}

/// Puts what was measured here in place of what the PC says.
pub fn fill_in(pcs: &mut [Pc]) {
    let speeds = config::speeds();
    for pc in pcs {
        for model in &mut pc.models {
            if let Some(speed) = speeds.get(&config::speed_name(&pc.name, &model.name)) {
                model.tok_s = *speed;
            }
        }
    }
}
