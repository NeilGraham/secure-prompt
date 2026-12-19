//! Putting styled lines on the screen, with the colours and symbols this terminal has.

use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{DisableBracketedPaste, EnableBracketedPaste},
    execute, queue,
    style::{Attribute, Color, Print, ResetColor, SetAttribute, SetBackgroundColor, SetForegroundColor},
    terminal::{
        self, BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate, EnterAlternateScreen,
        LeaveAlternateScreen,
    },
};
use std::io::{self, Write, stdout};
use unicode_width::UnicodeWidthChar;

/// What a piece of text means. How it looks depends on the terminal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Style {
    Plain,
    Bold,
    Dim,
    Accent,
    AccentBold,
    Good,
    Warn,
    WarnBold,
    Bad,
    /// What is chosen, in the row that the keys change, and in the others.
    Pill,
    PillQuiet,
    PillWarn,
    /// The ends of a quiet pill, in the colour of its background.
    PillEdge,
}

pub type Span = (Style, String);
pub type Line = Vec<Span>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Colours {
    True,
    /// 256 colours, as in macOS Terminal.
    Many,
    /// The 16 the user's theme defines.
    Basic,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub colours: Colours,
    pub light: bool,
    pub unicode: bool,
}

/// The symbols used, each with a plain one for terminals without Unicode.
pub struct Symbols {
    pub pointer: &'static str,
    pub dot: &'static str,
    pub ring: &'static str,
    pub taken: &'static str,
    pub cross: &'static str,
    pub tick: &'static str,
    pub warning: &'static str,
    pub bullet: &'static str,
    pub bar: &'static str,
    /// The part of a bar that a loaded model takes: told apart without colours, too.
    pub bar_model: &'static str,
    /// What the chosen model would add, and the limit.
    pub bar_adds: &'static str,
    pub limit: &'static str,
    pub bar_rest: &'static str,
    pub mask: &'static str,
    /// From nothing to all, for small charts.
    pub levels: &'static [&'static str],
    pub onward: &'static str,
    pub cursor: &'static str,
    pub up_down: &'static str,
    pub left_right: &'static str,
    pub more: &'static str,
    pub spinner: &'static [&'static str],
    pub logo: &'static str,
    /// Before the sentence that says what Enter does.
    pub go: &'static str,
    /// Of a pill.
    pub pill: [&'static str; 2],
    /// The corners of a box, and its sides.
    pub frame: [&'static str; 5],
    /// Can be changed: all of it, part of it, nothing.
    pub full: &'static str,
    pub partial: &'static str,
    pub none: &'static str,
    pub new: &'static str,
    pub web: &'static str,
    /// Between a folder and what is in it.
    pub into: &'static str,
    /// Asks, edits, plans, checks itself, never asks.
    pub approvals: [&'static str; 5],
    /// For the rows of the main page, with the space after it.
    pub icons: [&'static str; 16],
    /// The model stays in memory for a while, or leaves it.
    pub keep: &'static str,
    pub unload: &'static str,
}

const UNICODE: Symbols = Symbols {
    pointer: "❯",
    dot: "●",
    ring: "○",
    taken: "■",
    cross: "×",
    tick: "✓",
    warning: "▲",
    bullet: "·",
    bar: "━",
    bar_model: "█",
    bar_adds: "▓",
    limit: "┊",
    bar_rest: "─",
    mask: "•",
    levels: &["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"],
    onward: "→",
    cursor: "█",
    up_down: "↑↓",
    left_right: "←→",
    more: "…",
    spinner: &["◐", "◓", "◑", "◒"],
    logo: "◆ ",
    go: "▶",
    pill: ["▐", "▌"],
    frame: ["╭", "╮", "╰", "╯", "│"],
    full: "●",
    partial: "◐",
    none: "○",
    new: "+",
    web: "⊕",
    into: "›",
    approvals: ["?", "✎", "≡", "↻", "»"],
    icons: ["▣ ", "✦ ", "◧ ", "≋ ", "❖ ", "▤ ", "◈ ", "✎ ", "⊕ ", "◇ ", "⚑ ", "❝ ", "⊞ ", "⇅ ", "◷ ", "  "],
    keep: "●",
    unload: "▼",
};

const ASCII: Symbols = Symbols {
    pointer: ">",
    dot: "*",
    ring: "o",
    taken: "#",
    cross: "x",
    tick: "+",
    warning: "!",
    bullet: "-",
    bar: "=",
    bar_model: "#",
    bar_adds: "+",
    limit: "|",
    bar_rest: "-",
    mask: "*",
    levels: &["_", ".", "-", "=", "#"],
    onward: "->",
    cursor: "_",
    up_down: "up/down",
    left_right: "left/right",
    more: "...",
    spinner: &["|", "/", "-", "\\"],
    logo: "",
    go: ">",
    pill: ["[", "]"],
    frame: ["+", "+", "+", "+", "|"],
    full: "[x]",
    partial: "[-]",
    none: "[ ]",
    new: "+",
    web: "",
    into: "/",
    approvals: ["", "", "", "", ""],
    icons: [""; 16],
    keep: "",
    unload: "",
};

impl Look {
    /// What this terminal can show, from what it says about itself.
    pub fn detect() -> Self {
        let env = |name: &str| std::env::var(name).unwrap_or_default();
        let term = env("TERM");
        let colours = if !env("NO_COLOR").is_empty() || term == "dumb" {
            Colours::None
        } else if ["truecolor", "24bit"].contains(&env("COLORTERM").as_str()) || !env("WT_SESSION").is_empty() {
            Colours::True
        } else if term.contains("256") || cfg!(windows) {
            Colours::Many
        } else {
            Colours::Basic
        };
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"].map(env).into_iter().find(|v| !v.is_empty()).unwrap_or_default();
        let utf8 = locale.to_uppercase().replace('-', "").contains("UTF8");
        let unicode = utf8 || cfg!(windows) || (cfg!(target_os = "macos") && locale.is_empty());
        let light = match env("SPR_THEME").as_str() {
            "light" => true,
            "dark" => false,
            _ => background_is_light().unwrap_or(false),
        };
        Self { colours, light, unicode: unicode && term != "linux" && term != "dumb" }
    }

    pub fn symbols(&self) -> &'static Symbols {
        if self.unicode { &UNICODE } else { &ASCII }
    }

    /// The background of what is chosen in the rows that the keys do not change now: there, and
    /// no louder than needed. None where the terminal has no such shade.
    fn quiet(&self) -> Option<Color> {
        match (self.colours, self.light) {
            (Colours::True, false) => Some(Color::Rgb { r: 62, g: 68, b: 68 }),
            (Colours::True, true) => Some(Color::Rgb { r: 216, g: 224, b: 223 }),
            (Colours::Many, false) => Some(Color::AnsiValue(238)),
            (Colours::Many, true) => Some(Color::AnsiValue(253)),
            _ => None,
        }
    }

    fn colour(&self, style: Style) -> Option<Color> {
        // One calm accent, and green, amber and red only where they mean something.
        // Each is chosen for at least 4.5:1 contrast on its kind of background.
        let (dark, light, many_dark, many_light, basic) = match style {
            Style::Plain | Style::Bold => return None,
            Style::Accent | Style::AccentBold | Style::Pill => {
                ((102, 194, 180), (16, 106, 98), 79, 23, Color::DarkCyan)
            }
            Style::Good => ((126, 190, 126), (36, 112, 56), 114, 22, Color::DarkGreen),
            Style::Warn | Style::WarnBold | Style::PillWarn => {
                ((230, 176, 82), (140, 84, 0), 179, 94, Color::DarkYellow)
            }
            Style::Bad => ((232, 122, 110), (176, 42, 36), 174, 124, Color::DarkRed),
            Style::PillQuiet => return None,
            Style::PillEdge => return self.quiet().or(Some(Color::Reset)),
            Style::Dim => ((154, 154, 154), (98, 98, 98), 247, 241, Color::Reset),
        };
        let (r, g, b) = if self.light { light } else { dark };
        match self.colours {
            Colours::True => Some(Color::Rgb { r, g, b }),
            Colours::Many => Some(Color::AnsiValue(if self.light { many_light } else { many_dark })),
            Colours::Basic => Some(basic),
            Colours::None => None,
        }
    }
}

/// Asks the terminal for its background colour, together with a question every
/// terminal answers, so there is no doubt when to stop waiting.
#[cfg(unix)]
#[allow(unsafe_code)]
fn background_is_light() -> Option<bool> {
    use std::time::{Duration, Instant};
    stdout().write_all(b"\x1b]11;?\x1b\\\x1b[c").and_then(|()| stdout().flush()).ok()?;
    let (mut answer, start) = (Vec::new(), Instant::now());
    while start.elapsed() < Duration::from_secs(1) {
        let mut ready = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        let mut buf = [0u8; 256];
        // SAFETY: both calls get live memory and its true size.
        let n = unsafe {
            if libc::poll(&mut ready, 1, 100) <= 0 {
                continue;
            }
            libc::read(0, buf.as_mut_ptr().cast(), buf.len())
        };
        answer.extend_from_slice(buf.get(..usize::try_from(n).ok()?)?);
        let text = String::from_utf8_lossy(&answer);
        if text.rsplit("\x1b[").next().is_some_and(|end| end.starts_with('?') && end.ends_with('c')) {
            return is_light(&text);
        }
    }
    None
}

#[cfg(windows)]
fn background_is_light() -> Option<bool> {
    None
}

/// Reads "rgb:ffff/ffff/ffff" out of the answer.
#[cfg_attr(windows, allow(dead_code))]
fn is_light(answer: &str) -> Option<bool> {
    let parts = answer.split_once("rgb:")?.1.split('/').take(3);
    let levels: Vec<f32> = parts
        .filter_map(|p| {
            let digits: String = p.chars().take_while(char::is_ascii_hexdigit).collect();
            let full = 16f32.powi(digits.len() as i32) - 1.0;
            Some(u32::from_str_radix(&digits, 16).ok()? as f32 / full)
        })
        .collect();
    let [r, g, b] = levels[..] else { return None };
    Some(0.299 * r + 0.587 * g + 0.114 * b > 0.5)
}

pub fn width(s: &str) -> usize {
    s.chars().map(|c| c.width().unwrap_or(0)).sum()
}

/// The start of a text that fits; a cut one ends in "…". Never with characters that
/// control the terminal: some texts come from other computers.
pub fn fit(s: &str, max: usize, more: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    if width(&s) <= max {
        return s;
    }
    let room = max.saturating_sub(width(more));
    let mut used = 0;
    let kept: String = s
        .chars()
        .take_while(|c| {
            used += c.width().unwrap_or(0);
            used <= room
        })
        .collect();
    if max < width(more) { String::new() } else { kept + more }
}

/// The terminal while the menu has it. It gives everything back when dropped, and
/// also if the program panics.
pub struct Screen {
    look: Look,
    shown: Vec<Line>,
    size: (u16, u16),
}

fn give_back() {
    let _ = execute!(stdout(), EndSynchronizedUpdate, DisableBracketedPaste, ResetColor, Show, LeaveAlternateScreen);
    let _ = terminal::disable_raw_mode();
}

impl Screen {
    pub fn open(look: Option<Look>) -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        static HOOK: std::sync::Once = std::sync::Once::new();
        HOOK.call_once(|| {
            let before = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                give_back();
                before(info);
            }));
        });
        execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste, Hide)?;
        Ok(Self { look: look.unwrap_or_else(Look::detect), shown: vec![], size: (0, 0) })
    }

    pub fn look(&self) -> Look {
        self.look
    }

    /// Shows these lines. Only those that changed are written, in one step, so
    /// nothing flickers.
    pub fn show(&mut self, lines: Vec<Line>) -> io::Result<()> {
        let size = terminal::size()?;
        if size == self.size && lines == self.shown {
            return Ok(());
        }
        let mut out = stdout().lock();
        queue!(out, BeginSynchronizedUpdate)?;
        if size != self.size {
            queue!(out, Clear(ClearType::All))?;
            (self.size, self.shown) = (size, vec![]);
        }
        let rows = lines.len().max(self.shown.len()).min(size.1 as usize);
        for row in 0..rows {
            let line = lines.get(row).cloned().unwrap_or_default();
            if self.shown.get(row) != Some(&line) {
                queue!(out, MoveTo(0, row as u16))?;
                self.print(&mut out, &line, size.0 as usize)?;
                queue!(out, Clear(ClearType::UntilNewLine))?;
            }
        }
        queue!(out, EndSynchronizedUpdate)?;
        self.shown = lines;
        out.flush()
    }

    fn print(&self, out: &mut impl Write, line: &Line, columns: usize) -> io::Result<()> {
        let mut room = columns.saturating_sub(1); // a full last column wraps in some terminals
        for (style, text) in line {
            let text = fit(text, room, "");
            room -= width(&text);
            match (style, self.look.quiet()) {
                (Style::Pill | Style::PillWarn, _) => queue!(out, SetAttribute(Attribute::Reverse))?,
                (Style::PillQuiet, Some(shade)) => queue!(out, SetBackgroundColor(shade))?,
                (Style::PillQuiet, None) => queue!(out, SetAttribute(Attribute::Bold))?,
                _ => {}
            }
            if matches!(style, Style::Bold | Style::AccentBold | Style::WarnBold | Style::Pill | Style::PillWarn) {
                queue!(out, SetAttribute(Attribute::Bold))?;
            }
            if *style == Style::Dim && matches!(self.look.colours, Colours::Basic | Colours::None) {
                queue!(out, SetAttribute(Attribute::Dim))?;
            }
            if let Some(colour) = self.look.colour(*style) {
                queue!(out, SetForegroundColor(colour))?;
            }
            queue!(out, Print(text), SetAttribute(Attribute::Reset), ResetColor)?;
        }
        Ok(())
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        give_back();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_background() {
        assert_eq!(is_light("\x1b]11;rgb:ffff/ffff/ffff\x1b\\\x1b[?62;22c"), Some(true));
        assert_eq!(is_light("\x1b]11;rgb:1c/1c/1c\x07\x1b[?1c"), Some(false));
        assert_eq!(is_light("\x1b[?1c"), None);
    }

    #[test]
    fn cuts_by_width() {
        assert_eq!(fit("short", 9, "…"), "short");
        assert_eq!(fit("a long name", 6, "…"), "a lon…");
        assert_eq!(fit("日本語", 5, "…"), "日本…");
        assert_eq!(fit("abc", 0, "…"), "");
        assert_eq!(fit("a\u{1b}[2Jb\n", 9, "…"), "a[2Jb");
    }

    /// Text must stay readable: at least 4.5:1 against its background (WCAG AA).
    #[test]
    fn colours_have_enough_contrast() {
        let luminance = |(r, g, b): (u8, u8, u8)| {
            let part = |c: u8| {
                let c = c as f64 / 255.0;
                if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * part(r) + 0.7152 * part(g) + 0.0722 * part(b)
        };
        let cube = |n: u8| match n {
            232.. => (8 + (n - 232) * 10, 8 + (n - 232) * 10, 8 + (n - 232) * 10),
            _ => {
                let level = |i: u8| if i == 0 { 0 } else { 55 + i * 40 };
                let n = n - 16;
                (level(n / 36), level(n / 6 % 6), level(n % 6))
            }
        };
        for light in [false, true] {
            let background = luminance(if light { (255, 255, 255) } else { (30, 30, 30) });
            for colours in [Colours::True, Colours::Many] {
                for style in [Style::Accent, Style::Good, Style::Warn, Style::Bad, Style::Dim] {
                    let colour = match (Look { colours, light, unicode: true }).colour(style) {
                        Some(Color::Rgb { r, g, b }) => (r, g, b),
                        Some(Color::AnsiValue(n)) => cube(n),
                        other => panic!("{other:?}"),
                    };
                    let (a, b) = (luminance(colour).max(background), luminance(colour).min(background));
                    let contrast = (a + 0.05) / (b + 0.05);
                    assert!(contrast >= 4.5, "{style:?} light={light} {colours:?}: {contrast:.1}");
                }
            }
        }
    }
}
