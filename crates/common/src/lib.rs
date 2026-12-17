//! What the three programs share: the HTTP API's types, the post-quantum TLS
//! settings, hybrid signatures, and small helpers.

pub mod api;
pub mod files;
pub mod http;
pub mod numbers;
pub mod room;
pub mod sign;
pub mod tls;
pub mod wol;

/// Set by the build scripts; plain `cargo build` gives "dev".
pub const VERSION: &str = match option_env!("SPR_VERSION") {
    Some(v) => v,
    None => "dev",
};

/// The time in Unix seconds.
pub fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Random bytes from the cryptographic library.
pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    aws_lc_rs::rand::fill(&mut b).expect("no random numbers");
    b
}

/// A text from another computer, safe to print: without the characters that control a
/// terminal, and not endless.
pub fn printable(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(300).collect()
}

/// Compares secrets without telling, by the time it takes, where they differ.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    aws_lc_rs::constant_time::verify_slices_are_equal(a, b).is_ok()
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn sha256(b: &[u8]) -> String {
    hex(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, b).as_ref())
}
