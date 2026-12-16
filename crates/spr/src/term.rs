//! Asking the user things. With no terminal, answers are read line by line.

use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    terminal::{disable_raw_mode, enable_raw_mode},
};
use std::{
    io::{BufRead, IsTerminal, Write, stderr, stdin, stdout},
    sync::OnceLock,
};

/// Characters a password needs.
pub const MIN_PASSWORD: usize = 12;

pub fn interactive() -> bool {
    stdin().is_terminal() && stdout().is_terminal()
}

/// Puts the terminal in the mode where every key arrives at once, until dropped.
pub struct RawMode;

impl RawMode {
    pub fn on() -> std::io::Result<Self> {
        enable_raw_mode().map(|()| RawMode)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
    }
}

/// The next key press in raw mode; Ctrl-C ends the program as usual.
pub fn key(event: Event) -> Option<KeyCode> {
    match event {
        Event::Key(KeyEvent { code: KeyCode::Char('c'), modifiers, .. })
            if modifiers.contains(KeyModifiers::CONTROL) =>
        {
            let _ = disable_raw_mode();
            eprintln!();
            std::process::exit(130);
        }
        Event::Key(KeyEvent { code, kind, .. }) if kind != KeyEventKind::Release => Some(code),
        _ => None,
    }
}

fn line() -> String {
    let mut s = String::new();
    if stdin().lock().read_line(&mut s).unwrap_or(0) == 0 {
        eprintln!("\nspr: no input");
        std::process::exit(1);
    }
    s.trim_end_matches(['\r', '\n']).into()
}

pub fn prompt(label: &str) -> String {
    eprint!("{label}");
    let _ = stderr().flush();
    line().trim().into()
}

/// Asks for a password, which does not appear on the screen.
pub fn secret(label: &str) -> String {
    eprint!("{label}");
    let _ = stderr().flush();
    let Some(_raw) = stdin().is_terminal().then(RawMode::on).and_then(Result::ok) else { return line() };
    let mut s = String::new();
    while let Ok(event) = event::read() {
        match key(event) {
            Some(KeyCode::Enter) => break,
            Some(KeyCode::Backspace) => drop(s.pop()),
            Some(KeyCode::Char(c)) => s.push(c),
            _ => {}
        }
    }
    eprint!("\r\n");
    if all_capitals(&s) {
        eprintln!("(All of that was in capitals. Is Caps Lock on?)");
    }
    s
}

/// Whether what was typed looks as if Caps Lock is on. No terminal tells.
pub fn all_capitals(s: &str) -> bool {
    s.chars().filter(|c| c.is_uppercase()).count() >= 2 && !s.chars().any(char::is_lowercase)
}

pub fn confirm(question: &str) -> bool {
    prompt(&format!("{question} [y/N] ")).to_lowercase().starts_with('y')
}

/// The password, if the Windows version already asked for it before it started us
/// inside WSL. Taken out of the environment at once, so no agent inherits it.
static GIVEN: OnceLock<Option<String>> = OnceLock::new();

pub const GIVEN_PASSWORD: &str = "SPR_GIVEN_PASSWORD";

#[allow(unsafe_code)]
pub fn take_given_password() {
    GIVEN.get_or_init(|| std::env::var(GIVEN_PASSWORD).ok());
    // SAFETY: called at the very start, while there is only one thread.
    unsafe { std::env::remove_var(GIVEN_PASSWORD) };
}

pub fn given_password() -> Option<String> {
    GIVEN.get()?.clone()
}

/// Asks for a new password twice, until both are the same and long enough.
pub fn new_password() -> anyhow::Result<String> {
    eprintln!("Choose a password of at least {MIN_PASSWORD} characters. It encrypts your chats on this computer and");
    eprintln!("never leaves it. Nobody can recover them if you forget it.");
    for _ in 0..5 {
        let password = secret("New password: ");
        if password.chars().count() < MIN_PASSWORD {
            eprintln!("Use at least {MIN_PASSWORD} characters.");
        } else if password != secret("Repeat new password: ") {
            eprintln!("They do not match; try again.");
        } else {
            return Ok(password);
        }
    }
    anyhow::bail!("no password chosen")
}
