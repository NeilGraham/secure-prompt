//! The user's own record of their requests: time, PC and token counts, never text.
//! It is kept only on their computer; the model PCs keep nothing.

use crate::config;
use fleet_common::{files, numbers};
use serde::Serialize;
use std::{io::Write, time::Instant};

#[derive(Serialize)]
pub struct Record {
    time: String,
    pc: String,
    path: String,
    status: u16,
    ms: u128,
    input_tokens: u64,
    output_tokens: u64,
    #[serde(skip)]
    started: Instant,
    /// The end of the last piece: a number can be split over two.
    #[serde(skip)]
    last: Vec<u8>,
}

const OVERLAP: usize = 64;

impl Record {
    pub fn new(pc: &str, path: &str, status: u16, started: Instant) -> Self {
        let now = time::OffsetDateTime::now_utc().replace_nanosecond(0).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
        let time = now.format(&time::format_description::well_known::Rfc3339).unwrap_or_default();
        let (pc, path) = (pc.into(), path.into());
        Self { time, pc, path, status, ms: 0, input_tokens: 0, output_tokens: 0, started, last: vec![] }
    }

    /// Reads the token counts out of a reply as it passes. They only grow.
    pub fn add(&mut self, piece: &[u8]) {
        const NAMES: [&str; 4] = ["prompt_tokens", "input_tokens", "completion_tokens", "output_tokens"];
        let text = [&self.last[..], piece].concat();
        for (name, at) in numbers::find(&text, &NAMES) {
            let count = numbers::whole(&text, &at).unwrap_or(0);
            let total = if NAMES[..2].contains(&name) { &mut self.input_tokens } else { &mut self.output_tokens };
            *total = count.max(*total);
        }
        self.last = text[text.len().saturating_sub(OVERLAP)..].to_vec();
    }
}

impl Drop for Record {
    /// The reply is over, or the agent gave up on it.
    fn drop(&mut self) {
        self.ms = self.started.elapsed().as_millis();
        self.last.clear();
        let path = config::dir().join("usage.jsonl");
        let _ = files::create_dir(&config::dir());
        if let (Ok(mut f), Ok(line)) = (files::append(&path), serde_json::to_string(self)) {
            let _ = writeln!(f, "{line}");
        }
    }
}

pub fn print() {
    match std::fs::read_to_string(config::dir().join("usage.jsonl")) {
        Ok(text) => print!("{text}"),
        Err(_) => println!("No requests yet."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_tokens_wherever_the_reply_is_cut() {
        let reply = br#"data: {"usage":{"input_tokens":1234,"output_tokens":1}} ... {"usage":{"output_tokens": 567}}"#;
        for size in 1..reply.len() {
            let mut r = Record::new("", "", 200, Instant::now());
            reply.chunks(size).for_each(|p| r.add(p));
            assert_eq!((r.input_tokens, r.output_tokens), (1234, 567), "pieces of {size}");
            std::mem::forget(r); // no line in the real file
        }
    }
}
