//! How each page of the menu looks: plain functions from what it knows to lines.

use super::{
    app::{App, Ask, Busy, Page, Row, Why, shorten, strength},
    paint::{Line, Style, Symbols, fit, width},
};
use crate::{
    agent::Approval,
    pcs::{Pc, State, Way, figures, processor},
    term::{MIN_PASSWORD, all_capitals},
    tools::Tool,
};
use Style::*;
use fleet_common::{VERSION, api::Invite, printable};
use std::time::Duration;

pub const MIN_SIZE: (usize, usize) = (80, 24);
const MAX_WIDTH: usize = 112;
const MARGIN: &str = "  ";

/// Builds a page line by line.
struct Sheet<'a> {
    lines: Vec<Line>,
    /// Columns there are between the margins.
    columns: usize,
    rows: usize,
    s: &'a Symbols,
}

impl Sheet<'_> {
    fn blank(&mut self) {
        self.lines.push(vec![]);
    }

    fn line(&mut self, spans: Vec<(Style, &str)>) {
        let spans = spans.into_iter().map(|(style, text)| (style, text.to_string()));
        self.lines.push([(Plain, MARGIN.into())].into_iter().chain(spans).collect());
    }

    /// A paragraph, broken between words.
    fn text(&mut self, style: Style, text: &str) {
        let mut line = String::new();
        for word in text.split(' ') {
            if !line.is_empty() && width(&line) + 1 + width(word) > self.columns.min(86) {
                self.line(vec![(style, &line)]);
                line.clear();
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line += word;
        }
        self.line(vec![(style, &line)]);
    }

    fn title(&mut self, title: &str, explanation: &str) {
        self.line(vec![(Bold, title)]);
        if !explanation.is_empty() {
            self.text(Dim, explanation);
        }
        self.blank();
    }

    /// The quiet last row: only the keys that do something right now.
    fn keys(&mut self, keys: &[(&str, &str)]) {
        let parts: Vec<String> = keys.iter().map(|(key, what)| format!("{key} {what}")).collect();
        self.blank();
        self.line(vec![(Dim, &parts.join(&format!(" {} ", self.s.bullet)))]);
    }

    /// A field with what was typed, or that many dots.
    fn field(&mut self, label: &str, typed: &str, active: bool) {
        let pointer = if active { self.s.pointer } else { " " };
        let cursor = if active { self.s.cursor } else { "" };
        let label = if label.is_empty() { String::new() } else { format!("{label:<10}") };
        let room = self.columns.saturating_sub(width(&label) + 6);
        // The end of a long text is what is being typed.
        let hidden = typed.chars().count().saturating_sub(room);
        let shown: String = typed.chars().skip(hidden).collect();
        self.line(vec![(Accent, pointer), (Plain, " "), (Dim, &label), (Plain, &shown), (Accent, cursor)]);
    }

    fn hint(&mut self, good: Option<bool>, text: &str) {
        let (style, symbol) = match good {
            Some(true) => (Good, self.s.tick),
            Some(false) => (Dim, self.s.bullet),
            None => (Bad, self.s.cross),
        };
        self.line(vec![(Plain, "  "), (style, symbol), (if good.is_none() { Bad } else { Dim }, &format!(" {text}"))]);
    }
}

pub fn draw(app: &App, columns: usize, rows: usize) -> Vec<Line> {
    let s = app.look.symbols();
    if columns < MIN_SIZE.0 || rows < MIN_SIZE.1 {
        let say = |style, text: String| vec![(Plain, " ".into()), (style, text)];
        let mut lines = vec![
            vec![],
            say(Bold, "This window is too small".into()),
            say(Dim, format!("It is {columns} by {rows}. Make it at least {} by {}.", MIN_SIZE.0, MIN_SIZE.1)),
        ];
        lines.truncate(rows);
        return lines;
    }
    let mut p = Sheet { lines: vec![], columns: columns.min(MAX_WIDTH) - 2 * MARGIN.len(), rows, s };
    p.blank();
    let user = if app.user().is_empty() { String::new() } else { format!("  {}  {}", s.bullet, app.user()) };
    p.line(vec![(AccentBold, "Secure Prompt"), (Dim, &format!(" {VERSION}{user}"))]);
    p.blank();
    match &app.page {
        Page::Invite { typed, wrong, later } => invite(&mut p, &typed.0, wrong.as_deref(), *later),
        Page::Choose { first, second, repeat, wrong, why } => {
            choose(&mut p, app, &first.0, &second.0, *repeat, wrong.as_deref(), *why)
        }
        Page::Password { typed, wrong, later } => password(&mut p, app, &typed.0, wrong.as_deref(), *later),
        Page::Servers { at } => servers(&mut p, app, *at),
        Page::Code { invite, until, copied } => code(&mut p, app, invite, *until, *copied),
        Page::Main => main(&mut p, app),
        Page::Models { at } => models(&mut p, app, *at),
        Page::Folder { typed, found, at } => folder(&mut p, &typed.0, found, *at),
        Page::More { at } => more(&mut p, app, *at),
        Page::Keys => keys(&mut p),
        Page::Busy(busy) => doing(&mut p, app, busy),
        Page::Ask(ask) => question(&mut p, app, ask),
        Page::Tell { good, title, text } => tell(&mut p, *good, title, text),
    }
    p.lines.truncate(rows);
    p.lines
}

// --- first-time setup and the password ---

fn invite(p: &mut Sheet, typed: &str, wrong: Option<&str>, later: bool) {
    p.title("Paste your invite", "It starts with spr- and works once. You got it from the person whose PC you will use, or from spr on another computer of yours.");
    // Never shown: whoever has it could use it.
    let mask = p.s.mask.repeat(width(typed).min(24));
    p.field("", &mask, true);
    p.blank();
    match (wrong, typed.parse::<Invite>()) {
        (Some(wrong), _) => p.hint(None, wrong),
        (None, Ok(invite)) => p.hint(Some(true), &format!("You are {} on {}", invite.user, invite.name)),
        (None, Err(_)) if typed.is_empty() => {
            p.hint(Some(false), "It does not appear here, so nobody can read it over your shoulder")
        }
        (None, Err(e)) => p.hint(Some(false), &format!("{} characters so far: {e}", typed.chars().count())),
    }
    p.keys(&[("Enter", "to continue"), ("Esc", if later { "to go back" } else { "to quit" })]);
}

fn choose(p: &mut Sheet, app: &App, first: &str, second: &str, repeat: bool, wrong: Option<&str>, why: Why) {
    let title = match why {
        Why::Joining => format!("{}Choose a password for this computer", app.welcome),
        Why::Starting => "Choose a password for this computer".into(),
        Why::Changing => "Choose a new password".into(),
    };
    p.title(&title, "It encrypts your chats here and never leaves this computer. Nobody can recover them without it.");
    let mask = |t: &str| if app.reveal { t.to_string() } else { p.s.mask.repeat(t.chars().count()) };
    let (a, b) = (mask(first), mask(second));
    p.field("Password", &a, !repeat);
    p.field("Again", &b, repeat);
    p.blank();
    let count = first.chars().count();
    p.hint(Some(count >= MIN_PASSWORD), &format!("At least {MIN_PASSWORD} characters ({count})"));
    let (good, words) = strength(first);
    p.hint(
        Some(good),
        &if first.is_empty() {
            "Several words are easy to remember and hard to guess".into()
        } else {
            format!("Strength: {words}")
        },
    );
    let same = !second.is_empty() && first == second;
    p.hint(Some(same), if second.is_empty() || same { "Both are the same" } else { "The two are not the same yet" });
    capitals(p, if repeat { second } else { first });
    if let Some(wrong) = wrong {
        p.blank();
        p.hint(None, wrong);
    }
    p.keys(&[("Enter", "to continue"), ("Tab", "to switch fields"), show_key(app), ("Esc", "to go back")]);
}

fn password(p: &mut Sheet, app: &App, typed: &str, wrong: Option<&str>, later: bool) {
    p.title("Password", "It opens your encrypted chats and your servers, on this computer.");
    let shown = if app.reveal { typed.to_string() } else { p.s.mask.repeat(typed.chars().count()) };
    p.field("", &shown, true);
    capitals(p, typed);
    if let Some(wrong) = wrong {
        p.blank();
        p.hint(None, wrong);
        p.blank();
        p.text(Dim, "Forgotten? `spr vault wipe` deletes your chats here; then use a new invite.");
    }
    p.keys(&[("Enter", "to continue"), show_key(app), ("Esc", if later { "to go back" } else { "to quit" })]);
}

fn show_key(app: &App) -> (&'static str, &'static str) {
    ("Ctrl+R", if app.reveal { "to hide it" } else { "to show it" })
}

fn capitals(p: &mut Sheet, typed: &str) {
    if all_capitals(typed) {
        p.blank();
        p.line(vec![(Warn, p.s.warning), (Plain, " Everything is in capitals. Is Caps Lock on?")]);
    }
}

// --- servers and computers ---

fn servers(p: &mut Sheet, app: &App, at: usize) {
    p.title("Servers and computers", "A server lists someone's PCs. Each one you join adds its PCs to the menu.");
    let names = app.servers.iter().map(|s| width(&s.name)).max().unwrap_or(0).max(8);
    for (i, s) in app.servers.iter().enumerate() {
        let here = i == at;
        p.line(vec![
            (Accent, if here { p.s.pointer } else { " " }),
            (if here { AccentBold } else { Plain }, &format!(" {:names$}", s.name)),
            (Dim, &format!("  you are {}  {}", s.user, s.url.trim_start_matches("https://"))),
        ]);
    }
    if app.servers.is_empty() {
        p.hint(Some(false), "None yet");
    }
    p.blank();
    p.line(vec![
        (Accent, "  i"),
        (Plain, " use an invite"),
        (Dim, " from someone else, or from another computer of yours"),
    ]);
    if !app.servers.is_empty() {
        p.line(vec![(Accent, "  a"), (Plain, " add a computer"), (Dim, " of yours: shows an invite to paste there")]);
        p.line(vec![(Accent, "  x"), (Plain, " leave this server"), (Dim, " on this computer")]);
        p.blank();
        p.text(Dim, "Lost a computer? `spr computers` lists yours, and `spr computers remove NAME` shuts one out.");
    }
    p.keys(&[(p.s.up_down, "to move"), ("Esc", "to go back")]);
}

fn code(p: &mut Sheet, app: &App, invite: &Invite, until: Duration, copied: bool) {
    let left = until.saturating_sub(app.clock).as_secs();
    let about = format!(
        "Run spr there, press i and paste this. It works once, and makes you {} on {}.",
        invite.user, invite.name
    );
    p.title("Add another computer", &about);
    let text = invite.to_string();
    let room = p.columns - 4;
    for part in text.as_bytes().chunks(room) {
        p.line(vec![(Plain, "  "), (Bold, &String::from_utf8_lossy(part))]);
    }
    p.blank();
    match left {
        0 => p.hint(None, "It has expired. Go back and make a new one."),
        _ => p.hint(Some(false), &format!("Good for {}:{:02} more. Show it to nobody else.", left / 60, left % 60)),
    }
    if copied {
        p.hint(Some(true), "Copied, if this terminal allows it");
    }
    p.keys(&[("c", "to copy it"), ("Esc", "to go back")]);
}

// --- the main page ---

/// Above, nothing but choices; below the rule, what the row that is pointed at means.
fn main(p: &mut Sheet, app: &App) {
    for row in app.rows() {
        if matches!(row, Row::Tool | Row::Sandbox) {
            p.blank(); // where, what, and what it may do
        }
        let here = row == app.row;
        let mut line: Line = vec![
            (Plain, MARGIN.into()),
            (Accent, if here { p.s.pointer.into() } else { " ".into() }),
            (if here { Bold } else { Dim }, format!(" {:<10}", label(row))),
        ];
        line.extend(values(p, app, row));
        p.lines.push(line);
    }
    p.blank();
    let name = format!(" {} ", label(app.row));
    let rest = p.columns.saturating_sub(width(&name) + 2);
    let (start, rest) = (p.s.bar_rest.repeat(2), p.s.bar_rest.repeat(rest));
    p.line(vec![(Dim, &start), (Bold, &name), (Dim, &rest)]);
    // Always as many lines, so that nothing jumps.
    const ABOUT: usize = 4;
    let end = p.lines.len() + ABOUT;
    about(p, app);
    p.lines.resize(end, vec![]);
    p.line(vec![(Dim, &p.s.bar_rest.repeat(p.columns))]);
    if let Some((good, text)) = &app.note {
        let (style, symbol) = if *good { (Good, p.s.tick) } else { (Warn, p.s.warning) };
        p.line(vec![(style, symbol), (Plain, &format!(" {text}"))]);
    } else if let Some(trouble) = app.trouble.as_ref().filter(|_| app.chosen().is_some() || app.row != Row::Pc) {
        let trouble = fit(trouble, p.columns - 2, p.s.more);
        p.line(vec![(Warn, p.s.warning), (Plain, &format!(" {trouble}"))]);
    } else if let Some(pc) = app.chosen() {
        summary(p, app, pc);
    } else {
        p.blank();
    }
    let mut keys = vec![("Enter", "to start"), (p.s.up_down, "move"), (p.s.left_right, "change")];
    match app.row {
        Row::Folder => keys = vec![("Enter", "to change it"), (p.s.up_down, "move")],
        Row::Model => keys[0] = ("Enter", "to compare"),
        _ => {}
    }
    if app.servers.is_empty() {
        keys.push(("i", "use an invite"));
    }
    keys.extend([("?", "more"), ("q", "quit")]);
    p.keys(&keys);
}

fn label(row: Row) -> &'static str {
    match row {
        Row::Pc => "PC",
        Row::Model => "Model",
        Row::Tool => "Tool",
        Row::Folder => "Folder",
        Row::Chat => "Chat",
        Row::Sandbox => "Sandbox",
        Row::Edits => "Edits",
        Row::Internet => "Internet",
        Row::Settings => "Settings",
        Row::Approval => "Approval",
    }
}

/// The choices of a row, the chosen one ticked.
fn values(p: &Sheet, app: &App, row: Row) -> Line {
    let choice = |chosen: bool, name: &str, strong: Style| {
        let (style, tick) = if chosen { (strong, p.s.tick) } else { (Dim, " ") };
        (style, format!("{tick} {name}"))
    };
    let two = |first: bool, a: &str, b: &str| {
        vec![choice(first, a, AccentBold), (Plain, "  ".into()), choice(!first, b, AccentBold)]
    };
    match row {
        Row::Pc => pc_names(app, p),
        Row::Model => {
            let names: Vec<_> = app.models().iter().map(|m| vec![(Plain, m.name.clone())]).collect();
            side_by_side(p, &names, app.model_at())
        }
        Row::Tool => two(app.tool == Tool::Claude, Tool::Claude.title(), Tool::Opencode.title()),
        Row::Folder => vec![(Plain, format!("  {}", fit(&shorten(&app.folder), p.columns - 16, p.s.more)))],
        Row::Chat => two(!app.resume, "New", "Continue"),
        Row::Sandbox if app.open => {
            let off = choice(true, &format!("{} Off", p.s.warning), WarnBold);
            vec![choice(false, "On", AccentBold), (Plain, "  ".into()), off]
        }
        Row::Sandbox => two(true, "On", "Off"),
        Row::Edits => two(!app.read_only, "This folder", "Nothing"),
        Row::Internet => two(!app.internet, "Off", "On"),
        Row::Settings => two(!app.my_settings, "Separate", "My own"),
        Row::Approval => approvals(app, p),
    }
}

/// What the row that is pointed at means, as it is set now: at most four lines.
fn about(p: &mut Sheet, app: &App) {
    let (style, text) = match app.row {
        Row::Pc => return about_pc(p, app),
        Row::Model => return about_model(p, app),
        Row::Tool => (Plain, "The program you type in. Both use the same model on your PC."),
        Row::Folder => (Plain, "Where it works. In the sandbox, this is the only folder it can change."),
        Row::Chat => match (app.resume, app.open) {
            (true, _) => (Plain, "Goes on with the last chat in this folder."),
            (false, false) => (Plain, "Starts a new chat. Chats are kept on this computer only, encrypted."),
            (false, true) => (Plain, "Starts a new chat. Without the sandbox, chats are kept unencrypted."),
        },
        Row::Sandbox if app.open => {
            (Warn, "It can reach the internet, and read, change and delete everything that you can.")
        }
        Row::Sandbox => (Plain, "Protects this computer from mistakes: it gets only what the next rows allow."),
        Row::Edits if app.read_only => (Plain, "It can read your files, and change none."),
        Row::Edits => (Plain, "It can change files in this folder. Everything else stays as it is."),
        Row::Internet if app.internet => (
            Plain,
            "It can reach public websites. So that nothing leaks, it cannot see your files outside this folder.",
        ),
        Row::Internet => (Plain, "It reaches nothing but the model."),
        Row::Settings if app.my_settings => (Plain, "Uses your own settings, plugins and history of this tool."),
        Row::Settings => (Plain, "Uses a clean profile that spr keeps, apart from your own."),
        Row::Approval => about_approval(app),
    };
    p.text(style, text);
}

/// Choices in one row, the chosen one ticked; or, where they do not fit, only that one
/// and how many there are.
fn side_by_side(p: &Sheet, all: &[Line], at: usize) -> Line {
    let length = |l: &Line| l.iter().map(|(_, t)| width(t)).sum::<usize>() + 4;
    let show = |l: &Line, chosen: bool| {
        let (strong, tick) = if chosen { (AccentBold, p.s.tick) } else { (Dim, " ") };
        let name = l.iter().map(|(s, t)| (if *s == Plain { strong } else { *s }, t.clone()));
        [(strong, format!("{tick} "))].into_iter().chain(name).chain([(Plain, "  ".into())]).collect::<Line>()
    };
    if all.iter().map(length).sum::<usize>() <= p.columns - 10 {
        return all.iter().enumerate().flat_map(|(i, l)| show(l, i == at)).collect();
    }
    let mut line = show(&all[at], true);
    line.push((Dim, format!("{} of {}", at + 1, all.len())));
    line
}

/// The PCs by name, each with a symbol for its state.
fn pc_names(app: &App, p: &Sheet) -> Line {
    let Some(all) = &app.pcs else {
        return vec![(Accent, spinner(p.s, app.clock).into()), (Dim, " Looking for your PCs".into())];
    };
    if all.is_empty() {
        return vec![(Dim, "  None yet".into())];
    }
    let name = |pc: &Pc| {
        let (style, symbol) = state_symbol(app, p, pc);
        vec![(style, format!("{symbol} ")), (Plain, fit(&pc.name, 30, p.s.more))]
    };
    let names: Vec<_> = all.iter().map(name).collect();
    side_by_side(p, &names, all.iter().position(|pc| pc.name == app.pc).unwrap_or(0))
}

fn state_symbol(app: &App, p: &Sheet, pc: &Pc) -> (Style, &'static str) {
    match pc.state {
        State::Ready => (Good, p.s.dot),
        State::On => (Good, p.s.ring),
        State::Loading | State::Waking => (Accent, spinner(p.s, app.clock)),
        State::InUse => (Warn, p.s.taken),
        State::Off => (Dim, p.s.bullet),
        State::Unreachable => (Dim, p.s.cross),
    }
}

fn about_pc(p: &mut Sheet, app: &App) {
    const BAR: usize = 10;
    let Some(pc) = app.chosen() else {
        if let Some(trouble) = &app.trouble {
            p.text(Plain, trouble);
        } else if app.pcs.is_some() && app.servers.is_empty() {
            p.text(Plain, "This computer has not joined a server yet. Press i to use an invite.");
        }
        return;
    };
    let status = match pc.state {
        State::Ready | State::Loading => pc.state.words(),
        State::On => "on (model not loaded)",
        State::Off => "off; it will be woken when you start",
        other => other.words(),
    };
    let person = match (pc.state.usable(), pc.person) {
        (false, _) => "",
        (_, true) => ", and someone is using it",
        (_, false) => ", and nobody is using it",
    };
    let through = match &pc.way {
        Way::Gateway { server, .. } => format!("  through {}", server.login.name),
        Way::Ssh(_) => "  through your SSH login".into(),
    };
    let (style, symbol) = state_symbol(app, p, pc);
    let status = format!("{status}{person}");
    let through = fit(&through, p.columns.saturating_sub(13 + width(&status)), p.s.more);
    fact(p, "Status", vec![(style, format!("{symbol} ")), (Plain, status), (Dim, through)]);
    let (bar, rest) = (p.s.bar, p.s.bar_rest);
    let in_use = |used: i64, total: i64, what: String| -> Line {
        let filled = ((used * BAR as i64 + total / 2) / total.max(1)).clamp(0, BAR as i64) as usize;
        vec![
            (Accent, bar.repeat(filled)),
            (Dim, rest.repeat(BAR - filled)),
            (Plain, format!("  {:<21}", format!("{used} of {total} GB in use"))),
            (Plain, what),
        ]
    };
    let more = p.s.more;
    let card = pc.card.as_ref().map(|c| in_use(c.used_gb, c.total_gb, fit(&c.name, 28, more)));
    fact(p, "Graphics", card.unwrap_or_else(unknown));
    let gb = |mib: i64| (mib + 512) / 1024;
    let memory = pc.machine.as_ref().map(|m| in_use(gb(m.ram_used_mib), gb(m.ram_mib), "RAM".into()));
    fact(p, "Memory", memory.unwrap_or_else(unknown));
    let machine = pc.machine.as_ref().map(|m| {
        let system = fit(&printable(&m.system), 20, more);
        vec![(Plain, format!("{}, {} threads, {system}", fit(&processor(&m.cpu), 30, more), m.threads))]
    });
    fact(p, "Processor", machine.unwrap_or_else(unknown));
}

fn about_model(p: &mut Sheet, app: &App) {
    let (Some(m), Some(pc)) = (app.models().get(app.model_at()), app.chosen()) else { return };
    let context = (pc.context > 0).then(|| format!("{}K context", pc.context / 1024));
    let figures: Vec<String> = figures(m).into_iter().chain(context).collect();
    let figures = if figures.is_empty() { unknown() } else { vec![(Plain, figures.join(", "))] };
    fact(p, "Name", vec![(Plain, fit(&m.name, 60, p.s.more))]);
    fact(p, "Figures", figures);
}

fn unknown() -> Line {
    vec![(Dim, "known when it is on".to_string())]
}

fn fact(p: &mut Sheet, name: &str, what: Line) {
    let name = (Dim, format!("{MARGIN}{name:<11}"));
    p.lines.push([name].into_iter().chain(what).collect());
}

fn approvals(app: &App, p: &Sheet) -> Line {
    let one = |a: &Approval| {
        let name = match a {
            Approval::Own => "My own",
            Approval::Manual => "Manual",
            Approval::Edits => "Accept edits",
            Approval::Plan => "Plan",
            Approval::Auto => "Auto",
            Approval::Bypass => "Bypass",
        };
        let risky = app.open && *a == Approval::Bypass;
        let (style, tick) = match *a == app.approval() {
            true => (if risky { WarnBold } else { AccentBold }, p.s.tick),
            false => (Dim, " "),
        };
        (style, format!("{tick} {name}  "))
    };
    app.approval_choices().iter().map(one).collect()
}

/// What the chosen approval means, shown while its row is selected.
fn about_approval(app: &App) -> (Style, &'static str) {
    let text = match (app.approval(), app.open) {
        (Approval::Own, _) => "As in your own settings.",
        (Approval::Manual, _) => "It asks before it changes a file or runs a command.",
        (Approval::Edits, _) => "It changes files by itself, and asks before most commands.",
        (Approval::Plan, _) => "It only looks around and makes a plan, until you agree to it.",
        (Approval::Auto, _) => "It works by itself. The model checks each risky step first.",
        (Approval::Bypass, false) if app.read_only => "It never asks. The sandbox keeps every file as it is.",
        (Approval::Bypass, false) => "It never asks. The sandbox protects everything outside this folder.",
        (Approval::Bypass, true) => return (Warn, "It never asks, and can change or delete any of your files."),
    };
    (Plain, text)
}

/// Every model of the PC, to compare.
fn models(p: &mut Sheet, app: &App, at: usize) {
    let on = format!("On {}. The speed was measured there, writing one answer.", app.pc);
    p.title("Which model?", &on);
    let names = app.models().iter().map(|m| width(&m.name)).max().unwrap_or(0).clamp(10, 36);
    for (i, m) in app.models().iter().enumerate() {
        let (here, chosen) = (i == at, i == app.model_at());
        let name = fit(&m.name, names, p.s.more);
        let pad = " ".repeat(names - width(&name));
        let figure = |n: u32, unit: &str| if n > 0 { format!("{n} {unit}") } else { "?".into() };
        p.line(vec![
            (Accent, if here { p.s.pointer } else { " " }),
            (if here { AccentBold } else { Plain }, &format!(" {} {name}{pad}", if chosen { p.s.tick } else { " " })),
            (Dim, &format!("  {:>7}  {:>10}", figure(m.size_gb, "GB"), figure(m.tok_s, "tok/s"))),
        ]);
    }
    p.keys(&[("Enter", "to choose"), (p.s.up_down, "to move"), ("Esc", "to go back")]);
}

/// One sentence with everything that will happen.
fn summary(p: &mut Sheet, app: &App, pc: &Pc) {
    let (pc, state, tool) = (pc.name.as_str(), pc.state, app.tool.title());
    let start = match state {
        State::InUse | State::Unreachable => {
            return p.line(vec![(Dim, &format!("{pc} is {}. Choose another PC, or wait.", state.words()))]);
        }
        State::Off | State::Waking => format!("{pc} wakes up, then {tool} starts"),
        _ => format!("{tool} will run on {pc}"),
    };
    let sandbox = match (app.read_only, app.internet) {
        (false, false) => " in a sandbox without internet.",
        (true, false) => " in a read-only sandbox without internet.",
        (false, true) => " in a sandbox with internet.",
        (true, true) => " in a read-only sandbox with internet.",
    };
    match app.open {
        false => p.line(vec![(Plain, &start), (Dim, sandbox)]),
        true => p.line(vec![(Plain, &start), (Plain, " "), (WarnBold, "without a sandbox"), (Plain, ".")]),
    }
}

// --- the other pages ---

fn folder(p: &mut Sheet, typed: &str, found: &[String], at: usize) {
    p.title("Which folder should it work in?", "In the sandbox, this is the only folder it can change.");
    p.field("", typed, true);
    p.blank();
    let room = p.rows.saturating_sub(12).min(14);
    let from = (at + 1).saturating_sub(room);
    for (i, dir) in found.iter().enumerate().skip(from).take(room) {
        let dir = fit(&shorten(dir.as_ref()), p.columns - 4, p.s.more);
        let (style, pointer) = if i == at { (Accent, p.s.pointer) } else { (Dim, " ") };
        p.line(vec![(Accent, &format!("  {pointer} ")), (style, &dir)]);
    }
    if found.len() > from + room {
        p.line(vec![(Dim, &format!("    {} more", found.len() - from - room))]);
    }
    if found.is_empty() && super::app::expand(typed).is_dir() {
        p.hint(Some(false), "There are no folders in this one");
    }
    if !super::app::expand(typed).is_dir() {
        p.hint(Some(false), "There is no folder with this name yet");
    }
    let (left, right) = p.s.left_right.split_at(p.s.left_right.find(['→', 'r']).unwrap_or(0));
    let left = left.trim_end_matches('/');
    p.keys(&[("Enter", "to use it"), (p.s.up_down, "choose"), (right, "open"), (left, "go up"), ("Esc", "back")]);
}

fn more(p: &mut Sheet, app: &App, at: usize) {
    p.title("What else?", "");
    let items = app.more_items();
    let spacious = p.rows > 3 * items.len() + 7;
    for (i, (title, explanation)) in items.iter().map(|m| m.words(app)).enumerate() {
        if i > 0 && spacious {
            p.blank();
        }
        let here = i == at;
        let pointer = if here { p.s.pointer } else { " " };
        p.line(vec![
            (Accent, pointer),
            (Dim, &format!(" {}. ", i + 1)),
            (if here { AccentBold } else { Plain }, &title),
        ]);
        p.line(vec![(Dim, &format!("     {explanation}"))]);
    }
    p.keys(&[("Enter", "to choose"), (p.s.up_down, "to move"), ("Esc", "to go back")]);
}

fn keys(p: &mut Sheet) {
    p.title("Keys", "");
    for (key, what) in [
        ("Enter", "start, or do what the row says"),
        ("Up, Down, j, k", "move"),
        ("Left, Right, Space", "change a choice"),
        ("p m t s a c f", "PC, model, tool, sandbox, approval, chat, folder"),
        ("?  q", "more, quit"),
    ] {
        p.line(vec![(Plain, &format!("  {key:<22}")), (Dim, what)]);
    }
    p.blank();
    p.line(vec![(Bold, "Plain commands"), (Dim, ", for scripts or if you prefer them")]);
    for command in
        ["spr run claude --pc NAME", "spr run opencode --read-only", "spr status", "spr update", "spr doctor"]
    {
        p.line(vec![(Dim, &format!("  {command}"))]);
    }
    p.keys(&[("Esc", "to go back")]);
}

fn spinner(s: &Symbols, time: Duration) -> &'static str {
    s.spinner[(time.as_millis() / 160) as usize % s.spinner.len()]
}

fn steps(p: &mut Sheet, app: &App) {
    for done in &app.steps {
        p.line(vec![(Good, p.s.tick), (Dim, &format!(" {done}"))]);
    }
    if !app.steps.is_empty() {
        p.blank();
    }
}

fn doing(p: &mut Sheet, app: &App, busy: &Busy) {
    steps(p, app);
    let seconds = app.clock.saturating_sub(busy.since).as_secs();
    let time = if seconds < 60 { format!("{seconds}s") } else { format!("{}m {}s", seconds / 60, seconds % 60) };
    let spin = spinner(p.s, app.clock);
    p.line(vec![(Accent, spin), (Plain, &format!(" {}{}", busy.doing, p.s.more)), (Dim, &format!("  {time}"))]);
    if let Some((so_far, all)) = busy.progress {
        const BAR: u64 = 40;
        let filled = (so_far * BAR / all.max(1)).min(BAR) as usize;
        p.blank();
        p.line(vec![
            (Plain, "  "),
            (Accent, &p.s.bar.repeat(filled)),
            (Dim, &p.s.bar_rest.repeat(BAR as usize - filled)),
            (Plain, &format!("  {}%", (so_far * 100 / all.max(1)).min(100))),
            (Dim, &format!("  {so_far} of {all} MB")),
        ]);
    }
    if !busy.hint.is_empty() {
        p.blank();
        p.text(Dim, &busy.hint);
    }
    if busy.can_stop {
        p.keys(&[("Esc", "to stop")]);
    }
}

fn question(p: &mut Sheet, app: &App, ask: &Ask) {
    steps(p, app);
    p.line(vec![(Bold, &ask.title)]);
    for text in &ask.text {
        p.text(Dim, text);
    }
    if let Some(command) = &ask.command {
        p.blank();
        for line in command.split(" && ").collect::<Vec<_>>().join(" &&\n  ").lines() {
            p.line(vec![(Accent, "  "), (Plain, line.trim_end())]);
        }
    }
    p.blank();
    for (i, (text, here)) in [(&ask.yes, ask.at_yes), (&ask.no, !ask.at_yes)].into_iter().enumerate() {
        let pointer = if here { p.s.pointer } else { " " };
        p.line(vec![(Accent, pointer), (Dim, &format!(" {}. ", i + 1)), (if here { AccentBold } else { Plain }, text)]);
    }
    p.keys(&[("Enter", "to confirm"), (p.s.up_down, "to move"), ("Esc", "to cancel")]);
}

fn tell(p: &mut Sheet, good: bool, title: &str, text: &[String]) {
    let (style, symbol) = if good { (Good, p.s.tick) } else { (Bad, p.s.cross) };
    p.line(vec![(style, symbol), (Bold, &format!(" {title}"))]);
    p.blank();
    for text in text {
        p.text(Dim, text);
    }
    p.keys(&[("Enter", "to go back")]);
}

#[cfg(test)]
#[path = "pages_tests.rs"]
mod tests;
