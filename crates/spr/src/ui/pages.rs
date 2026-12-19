//! How each page of the menu looks: plain functions from what it knows to lines.

use super::{
    app::{App, Ask, Busy, Edits, Page, Picked, Row, Why, shorten, strength},
    paint::{Line, Span, Style, Symbols, fit, width},
};
use crate::{
    agent::Approval,
    chats::{Found, Place},
    editable::{Entry, State as PathState},
    models,
    pcs::{Pc, State, Way, gb, processor},
    term::{MIN_PASSWORD, all_capitals},
    tools,
};
use Style::*;
use fleet_common::{
    VERSION,
    api::{Invite, Loaded, Model},
    printable,
    room::Memory,
};
use std::time::Duration;

pub const MIN_SIZE: (usize, usize) = (80, 24);
const MAX_WIDTH: usize = 112;
/// From this width on, the main page has its explanations beside the choices.
const WIDE: usize = 118;
const MAX_WIDE: usize = 150;
const MARGIN: &str = "  ";

/// Builds a page line by line.
struct Sheet<'a> {
    lines: Vec<Line>,
    /// Columns there are between the margins.
    columns: usize,
    rows: usize,
    s: &'a Symbols,
    /// High and narrow, beside the choices: each fact gets lines of its own.
    side: bool,
    /// There is room for more facts, each on a line of its own.
    roomy: bool,
    /// The box with what the PC has in use is on the page, so its bars are not needed here.
    resources_shown: bool,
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
        self.blank();
        let between = format!(" {} ", self.s.bullet);
        let mut line = vec![];
        for (i, (key, what)) in keys.iter().enumerate() {
            let what = format!(" {what}{}", if i + 1 < keys.len() { &between } else { "" });
            line.extend([(Accent, key.to_string()), (Dim, what)]);
        }
        self.lines.push([(Plain, MARGIN.into())].into_iter().chain(line).collect());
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
    let on_main = matches!(app.page, Page::Main);
    let most = if on_main && columns >= WIDE { MAX_WIDE } else { MAX_WIDTH };
    let mut p = Sheet {
        lines: vec![],
        columns: columns.min(most) - 2 * MARGIN.len(),
        rows,
        s,
        side: false,
        roomy: false,
        resources_shown: false,
    };
    if rows > MIN_SIZE.1 {
        p.blank();
    }
    let user = if app.user().is_empty() { String::new() } else { format!("  {}  {}", s.bullet, app.user()) };
    p.line(vec![(Accent, s.logo), (AccentBold, "Secure Prompt"), (Dim, &format!(" {VERSION}{user}"))]);
    if !on_main {
        p.blank(); // that page sees to its own space
    }
    match &app.page {
        Page::Invite { typed, wrong, later } => invite(&mut p, &typed.0, wrong.as_deref(), *later),
        Page::Choose { first, second, repeat, wrong, why } => {
            choose(&mut p, app, &first.0, &second.0, *repeat, wrong.as_deref(), *why)
        }
        Page::Password { typed, wrong, later } => password(&mut p, app, &typed.0, wrong.as_deref(), *later),
        Page::Servers { at } => servers(&mut p, app, *at),
        Page::Code { invite, until, copied } => code(&mut p, app, invite, *until, *copied),
        Page::Main => main(&mut p, app),
        Page::Models { at } => models_page(&mut p, app, *at),
        Page::Folder { typed, found, at } => folder(&mut p, &typed.0, found, *at),
        Page::Paths { dir, found, at } => paths(&mut p, app, dir, found, *at),
        Page::Chats { typed, at, here, preview } => history(&mut p, app, &typed.0, *at, *here, *preview),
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

/// The choices, a box with what the row that is pointed at means, and where there is room one with
/// what the PC has free: below them or, in a wide window, beside them. The keys are at the bottom.
fn main(p: &mut Sheet, app: &App) {
    const FOOTER: usize = 3; // the summary, a blank line, the keys
    let wide = p.columns + 2 * MARGIN.len() >= WIDE;
    let count = app.rows().len() + app.after.is_some() as usize;
    let top = p.lines.len();
    let free = p.rows.saturating_sub(top + FOOTER);
    let across = if wide { p.columns - (p.columns * 5 / 8).clamp(74, 82) - 1 } else { p.columns };
    let [detailed, short] = [true, false].map(|detail| resources(p, app, across, detail));
    let mut body: Vec<Line> = vec![];
    if wide {
        let left = (p.columns * 5 / 8).clamp(74, 82);
        let room = free.saturating_sub(count + 3);
        let mut choices = choices(p, app, left - 4, room.saturating_sub(1));
        choices.iter_mut().for_each(|line| line.insert(0, (Plain, " ".into())));
        let right = p.columns - left - 1;
        let height = (free.saturating_sub(1).min(36)).max(choices.len() + 2);
        // The PC's resources below the explanation, as far as both fit.
        let fits = |r: &&Vec<Line>| height >= r.len() + 2 + 10;
        let show = detailed.as_ref().filter(fits).or(short.as_ref().filter(fits));
        let below = show.map_or(0, |r| r.len() + 2);
        p.resources_shown = show.is_some();
        let inner = height - below - 2;
        let mut about = boxed(p.s, about_title(p, app), explanation(p, app, right, true, inner), right, inner);
        if let Some(r) = show {
            about.extend(boxed(p.s, resources_title(p, app), r.clone(), right, r.len()));
        }
        let choices = boxed(p.s, vec![(Bold, " Session ".into())], choices, left, height - 2);
        body.extend(
            choices.into_iter().zip(about).map(|(a, b)| a.into_iter().chain([(Plain, " ".into())]).chain(b).collect()),
        );
    } else {
        // What more room than the least is spent on, in this order.
        let mut extra = free.saturating_sub(count + 6);
        if extra >= 11 {
            extra -= 1;
            body.push(vec![]); // under the title
        }
        let mut take = |n: usize| {
            let yes = extra >= n;
            if yes {
                extra -= n;
            }
            yes
        };
        let heads = if take(5) {
            5
        } else if take(4) {
            4
        } else if take(1) {
            1
        } else {
            0
        };
        let gap = take(1);
        let mut fits = |r: &&Vec<Line>| take(r.len() + 3);
        let pc_box = detailed.as_ref().filter(&mut fits).or(short.as_ref().filter(&mut fits));
        p.resources_shown = pc_box.is_some();
        let spaced = heads == 5 && take(3);
        // The explanation gets a line of its own for each fact, where all of them fit.
        let wanted = explanation(p, app, p.columns, true, 20).len().saturating_sub(4);
        let grown = (0..wanted.min(8)).take_while(|_| take(1)).count();
        let roomy = grown == wanted && wanted > 0;
        let choices = choices(p, app, p.columns, if spaced { 8 } else { heads });
        body.extend(choices);
        if gap {
            body.push(vec![]);
        }
        let least = free.saturating_sub(count + 2).clamp(1, 4);
        let height = if roomy { 4 + grown } else { least };
        let about = explanation(p, app, p.columns, roomy, height);
        body.extend(boxed(p.s, about_title(p, app), about, p.columns, height));
        if let Some(r) = pc_box {
            body.push(vec![]);
            body.extend(boxed(p.s, resources_title(p, app), r.clone(), p.columns, r.len()));
        }
    }
    for line in body {
        p.lines.push([(Plain, MARGIN.into())].into_iter().chain(line).collect());
    }
    // The summary and the keys stay at the bottom of the window.
    while p.lines.len() + FOOTER < p.rows.min(top + 60) {
        p.blank();
    }
    if let Some((good, text)) = &app.note {
        let (style, symbol) = if *good { (Good, p.s.tick) } else { (Warn, p.s.warning) };
        p.line(vec![(style, symbol), (Plain, &format!(" {}", fit(text, p.columns - 2, p.s.more)))]);
    } else if let Some(u) = &app.unloading {
        let text = fit(&format!(" Unloading {} on {}", u.models, u.pc), p.columns - 2, p.s.more);
        p.line(vec![(Accent, spinner(p.s, app.clock)), (Plain, &text)]);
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
        Row::Chat if !matches!(app.chat(), Picked::New) => keys[0] = ("Enter", "to choose a chat"),
        Row::Chat => keys[2] = (p.s.left_right, "new or resume"),
        Row::After => keys = vec![("Enter", "to confirm"), (p.s.left_right, "keep or unload"), ("Esc", "keep it")],
        Row::Folder => keys = vec![("Enter", "to change it"), (p.s.up_down, "move")],
        Row::Model => keys[0] = ("Enter", "to compare"),
        Row::Edits if app.edits == Edits::Selected => keys[0] = ("Enter", "to choose what"),
        _ => {}
    }
    if app.can_unload() && app.row != Row::After {
        keys.push(("u", "unload"));
    }
    if app.servers.is_empty() {
        keys.push(("i", "use an invite"));
    }
    keys.extend([("?", "more"), ("q", "quit")]);
    p.keys(&keys);
}

/// The rows with their choices, in groups: with headings, and with space between as far as there
/// is room for that.
fn choices(p: &Sheet, app: &App, columns: usize, room: usize) -> Vec<Line> {
    const GROUPS: [(Row, &str); 3] =
        [(Row::Pc, "Computer and model"), (Row::Tool, "Work"), (Row::Sandbox, "What it may do")];
    let mut lines: Vec<Line> = vec![];
    for row in app.rows() {
        if let (Row::After, Some(after)) = (row, &app.after) {
            let what = format!(" {} has ended. ", after.tool.title());
            let ask = format!("{} is still loaded on {}:", after.model, after.pc);
            let ask = fit(&ask, columns.saturating_sub(width(&what) + 2), p.s.more);
            lines.push(vec![(Good, p.s.tick.into()), (Bold, what), (Plain, ask)]);
        }
        let group = GROUPS.iter().find(|(first, _)| *first == row);
        if let Some((_, title)) = group
            && room >= 4
        {
            if room >= 8 && lines.last().is_some_and(|l| !l.is_empty()) {
                lines.push(vec![]);
            }
            let rest = p.s.bar_rest.repeat(columns.saturating_sub(width(title) + 1));
            lines.push(vec![(Accent, title.to_string()), (Dim, format!(" {rest}"))]);
        } else if (group.is_some() && lines.last().is_some_and(|l| !l.is_empty()) && (2..4).contains(&room))
            || (row == Row::Chat && room >= 5)
            || (row == Row::Start && room >= 1)
        {
            lines.push(vec![]);
        }
        let here = row == app.row;
        let mut line: Line = vec![
            (Accent, if here { p.s.pointer.into() } else { " ".into() }),
            (if here { AccentBold } else { Accent }, format!(" {}", icon(p.s, row))),
            (if here { Bold } else { Dim }, format!("{:<9}", label(row))),
        ];
        let used: usize = line.iter().map(|(_, t)| width(t)).sum();
        let values = values(p, app, row, columns - used);
        let length = |l: &Line| l.iter().map(|(_, t)| width(t)).sum::<usize>();
        let hint = hint(app, row).filter(|h| used + length(&values) + length(h) <= columns);
        line.extend(values);
        line.extend(hint.into_iter().flatten());
        lines.push(line);
    }
    lines
}

/// Where Enter opens something, the row that is pointed at says so, with the key spelled out.
fn hint(app: &App, row: Row) -> Option<Line> {
    if row != app.row {
        return None;
    }
    let what = match row {
        Row::After => "to confirm",
        Row::Model if app.families().len() > 1 => "to compare",
        Row::Folder => "to change it",
        Row::Edits if app.edits == Edits::Selected => "to choose",
        Row::Chat if !matches!(app.chat(), Picked::New) => "to choose a chat",
        _ => return None,
    };
    Some(vec![(Plain, "   ".into()), (PillQuiet, " Enter ".into()), (Dim, format!(" {what}"))])
}

fn icon(s: &Symbols, row: Row) -> &'static str {
    let at = match row {
        Row::Pc => 0,
        Row::Model => 1,
        Row::Quant => 2,
        Row::Context => 3,
        Row::Tool => 4,
        Row::Folder => 5,
        Row::Sandbox => 6,
        Row::Edits => 7,
        Row::Internet => 8,
        Row::Settings => 9,
        Row::Approval => 10,
        Row::Chat => 11,
        Row::Setup => 12,
        Row::Online => 13,
        Row::After => 14,
        Row::Start => 15,
    };
    s.icons[at]
}

fn resources_title(p: &Sheet, app: &App) -> Line {
    let pc = app.chosen().map_or("", |pc| &pc.name);
    let mut title = vec![(Accent, format!(" {}", icon(p.s, Row::Pc))), (Bold, fit(pc, 14, p.s.more))];
    match to_load(app) {
        Some(m) => title.extend([(Dim, " with ".into()), (AccentBold, fit(&m.name, 12, p.s.more) + " ")]),
        None => title.push((Dim, " now ".into())),
    }
    title
}

/// The chosen model, if starting would load it.
fn to_load(app: &App) -> Option<&Model> {
    let pc = app.chosen()?;
    app.form().filter(|m| pc.is_loaded(m).is_none() && pc.state.usable() && pc.state != State::Unloading)
}

/// How one of the PC's memories is shared out, as it would be with the chosen model.
struct Shares {
    bar: Line,
    /// Such as "4 + 19 = 23 of 32 GB".
    sum: Span,
    /// What the parts of the bar are, with their sizes.
    parts: Vec<Span>,
}

fn shares(p: &Sheet, app: &App, pc: &Pc, graphics: bool, length: usize) -> Option<Shares> {
    let m = match graphics {
        true => pc.card.as_ref()?.memory,
        false => pc.machine.as_ref().map(|m| Memory { used_mib: m.ram_used_mib, total_mib: m.ram_mib })?,
    };
    let of = |l: &Loaded| if graphics { l.vram_mib } else { l.ram_mib };
    let new = to_load(app);
    let adds = new.map_or(0, |n| if graphics { n.vram_mib } else { n.ram_mib });
    let leaves: Vec<&str> = new.map_or(vec![], |n| pc.replaced(n).iter().map(|l| &l.name[..]).collect());
    let limits = pc.limits.and(app.limits);
    let limit = if graphics { limits.vram_pct } else { limits.ram_pct };

    let total = m.total_mib.max(1);
    let loaded = pc.loaded.iter().map(of).sum::<i64>().clamp(0, m.used_mib.max(0));
    let others = m.used_mib - loaded;
    let stay: Vec<&Loaded> = pc.loaded.iter().filter(|l| !leaves.contains(&&l.name[..])).collect();
    let stays = stay.iter().map(|l| of(l)).sum::<i64>().clamp(0, loaded);
    let then = others + stays + adds;
    let over = adds > 0 && limit.map_or(then > total, |pct| then * 100 > total * pct as i64);
    let new_style = if over { Warn } else { Accent };

    // Each part ends where it does in the whole, so that rounding never adds up. What is there at
    // all can be seen.
    let cells = |mib: i64| ((mib * length as i64 + total / 2) / total).clamp(0, length as i64) as usize;
    let (a, b) = (cells(others), cells(others + stays));
    let mut c = cells(then);
    if adds > 0 && c <= b {
        c = (b + 1).min(length);
    }
    let mut rest = p.s.bar_rest.repeat(length - c);
    if let Some(pct) = limit {
        let at = (length * pct as usize / 100).saturating_sub(1);
        if let Some(i) = at.checked_sub(c).filter(|i| *i < length - c) {
            rest = p.s.bar_rest.repeat(i) + p.s.limit + &p.s.bar_rest.repeat(length - c - i - 1);
        }
    }
    let bar = vec![
        (Plain, p.s.bar.repeat(a)),
        (Good, p.s.bar_model.repeat(b - a)),
        (new_style, p.s.bar_adds.repeat(c - b)),
        (Dim, rest),
    ];
    let sum = match adds {
        0 => format!("{} of {} GB", gb(then), gb(m.total_mib)),
        _ => format!("{} + {} = {} of {} GB", gb(others + stays), gb(adds), gb(then), gb(m.total_mib)),
    };
    let mut parts = vec![(Plain, format!("{} {} other programs", p.s.bar, gb(others)))];
    if stays > 0 {
        let names = stay.iter().map(|l| &l.name[..]).collect::<Vec<_>>().join(", ");
        parts.push((Good, format!("{} {} {}", p.s.bar_model, gb(stays), fit(&names, 16, p.s.more))));
    }
    if let Some(n) = new {
        let name = fit(&n.name, 14, p.s.more);
        parts.push(match adds {
            0 => (Dim, format!("{name}: not measured yet")),
            _ => (if over { WarnBold } else { AccentBold }, format!("{} {} {name}", p.s.bar_adds, gb(adds))),
        });
    }
    if then < total {
        parts.push((Dim, format!("{} {} free", p.s.bar_rest, gb(total - then))));
    }
    parts.extend(limit.map(|pct| {
        let style = if over { WarnBold } else { Dim };
        (style, format!("{} limit {pct}%{}", p.s.limit, if over { ": too much" } else { "" }))
    }));
    if over && limit.is_none() {
        parts.push((WarnBold, "more than there is".into()));
    }
    Some(Shares { bar, sum: (if over { Warn } else { Plain }, sum), parts })
}

/// What the PC has in use and what the chosen model would take, for a box beside or below the
/// explanation; with `detail` also what each part is. None where nothing is known of it.
fn resources(p: &Sheet, app: &App, columns: usize, detail: bool) -> Option<Vec<Line>> {
    let pc = app.chosen()?;
    let side = columns < 60;
    let columns = columns - 2 - MARGIN.len() - 1;
    let mut lines = Sheet { lines: vec![], columns, rows: p.rows, s: p.s, side, roomy: false, resources_shown: false };
    const LABEL: usize = 13;
    const SUM: usize = 24; // "100 + 27 = 127 of 128 GB"
    let length = if side { columns - 3 } else { columns.saturating_sub(LABEL + 2 + SUM).clamp(10, 60) };
    let mut known = false;
    for (name, graphics) in [("Graphics", true), ("Memory", false)] {
        let Some(shares) = shares(p, app, pc, graphics, length) else {
            fact(&mut lines, name, unknown());
            continue;
        };
        known = true;
        if side {
            let sum = (shares.sum.0, shares.sum.1);
            let gap = (columns - 2).saturating_sub(width(name) + width(&sum.1));
            lines.lines.push(vec![(Plain, MARGIN.into()), (Dim, name.into()), (Plain, " ".repeat(gap)), sum]);
            lines.lines.push([(Plain, format!("{MARGIN}  "))].into_iter().chain(shares.bar).collect());
        } else {
            let sum = (shares.sum.0, format!("  {}", shares.sum.1));
            fact(&mut lines, name, shares.bar.into_iter().chain([sum]).collect());
        }
        if detail {
            // As many in each line as fit, and none is broken.
            let (indent, room) = if side { (4, columns - 3) } else { (LABEL, columns - LABEL) };
            let (mut line, mut used): (Line, usize) = (vec![(Plain, " ".repeat(indent))], 0);
            for (style, text) in shares.parts {
                let text = fit(&text, room, p.s.more);
                if used > 0 && used + 3 + width(&text) > room {
                    lines.lines.push(std::mem::replace(&mut line, vec![(Plain, " ".repeat(indent))]));
                    used = 0;
                }
                if used > 0 {
                    line.push((Plain, "   ".into()));
                    used += 3;
                }
                used += width(&text);
                line.push((style, text));
            }
            lines.lines.push(line);
        }
    }
    if !known {
        return None;
    }
    let loaded: Vec<String> = pc
        .loaded
        .iter()
        .map(|l| match l.running {
            0 => format!("{} (idle)", l.name),
            n => format!("{} ({n} running)", l.name),
        })
        .collect();
    let stays = match pc.keep_seconds {
        0 => String::new(),
        u64::MAX => ", kept by its owner".into(),
        s => format!(", for {} more min if idle", s.div_ceil(60)),
    };
    let leaving = app.unloading.as_ref().filter(|u| u.pc == pc.name).map_or("the model", |u| &u.models);
    let loaded = match loaded.is_empty() {
        _ if pc.state == State::Unloading => {
            vec![(Accent, format!("{} ", spinner(p.s, app.clock))), (Plain, format!("Unloading {leaving}"))]
        }
        true => vec![(Dim, "nothing".to_string())],
        false => vec![
            (Good, format!("{} ", p.s.dot)),
            (Plain, format!("{}{stays}", loaded.join(", "))),
            (Dim, "  u unloads".into()),
        ],
    };
    let leaves: Vec<&str> = to_load(app).map_or(vec![], |m| pc.replaced(m).iter().map(|l| &l.name[..]).collect());
    let loaded = match &leaves[..] {
        [] => loaded,
        names => vec![
            (Good, format!("{} ", p.s.dot)),
            (Plain, names.join(", ")),
            (Dim, " now, and makes room for it".into()),
        ],
    };
    fact(&mut lines, "Loaded", loaded);
    Some(lines.lines)
}

fn about_title(p: &Sheet, app: &App) -> Line {
    if app.row == Row::Start {
        return vec![(Accent, format!(" {} ", p.s.go)), (Bold, "Start ".into())];
    }
    vec![(Accent, format!(" {}", icon(p.s, app.row))), (Bold, format!("{} ", label(app.row)))]
}

/// What the row that is pointed at means, for a box of this width.
fn explanation(p: &Sheet, app: &App, columns: usize, roomy: bool, height: usize) -> Vec<Line> {
    let side = columns < 60;
    let columns = columns - 2 - MARGIN.len() - 1;
    let resources_shown = p.resources_shown;
    let mut inner = Sheet { lines: vec![], columns, rows: p.rows, s: p.s, side, roomy, resources_shown };
    about(&mut inner, app);
    // What does not fit, a fact at a time; the first ones matter most.
    inner.lines.truncate(height);
    inner.lines
}

/// A frame with a title around so many lines, each cut or filled to its width.
fn boxed(s: &Symbols, title: Line, lines: Vec<Line>, columns: usize, height: usize) -> Vec<Line> {
    let [left_top, right_top, left_bottom, right_bottom, side] = s.frame;
    let inner = columns - 2;
    let length = |l: &Line| l.iter().map(|(_, t)| width(t)).sum::<usize>();
    let rest = s.bar_rest.repeat(inner.saturating_sub(length(&title) + 1));
    let start = [(Dim, format!("{left_top}{}", s.bar_rest))];
    let mut all = vec![start.into_iter().chain(title).chain([(Dim, format!("{rest}{right_top}"))]).collect::<Line>()];
    for line in lines.into_iter().chain(std::iter::repeat(vec![])).take(height) {
        let (mut framed, mut room) = (vec![(Dim, side.to_string())], inner);
        for (style, text) in line {
            let text = fit(&text, room, "");
            room -= width(&text);
            framed.push((style, text));
        }
        framed.extend([(Plain, " ".repeat(room)), (Dim, side.to_string())]);
        all.push(framed);
    }
    all.push(vec![(Dim, format!("{left_bottom}{}{right_bottom}", s.bar_rest.repeat(inner)))]);
    all
}

/// Breaks a line between words.
fn wrap(line: Line, columns: usize) -> Vec<Line> {
    let (mut all, mut now, mut used): (Vec<Line>, Line, usize) = (vec![], vec![], 0);
    for (style, text) in line {
        for word in text.split_inclusive(' ') {
            if used > 0 && used + width(word.trim_end()) > columns {
                all.push(std::mem::take(&mut now));
                used = 0;
            }
            if used == 0 && word.trim().is_empty() {
                continue;
            }
            used += width(word);
            now.push((style, word.into()));
        }
    }
    all.push(now);
    all
}

fn label(row: Row) -> &'static str {
    match row {
        Row::Pc => "PC",
        Row::Model => "Model",
        Row::Quant => "Quant",
        Row::Context => "Context",
        Row::Tool => "Tool",
        Row::Folder => "Folder",
        Row::Chat => "Chat",
        Row::Setup => "Setup",
        Row::Online => "Online",
        Row::After => "Model",
        Row::Start => "",
        Row::Sandbox => "Sandbox",
        Row::Edits => "Edits",
        Row::Internet => "Internet",
        Row::Settings => "Settings",
        Row::Approval => "Approval",
    }
}

/// One of the choices in a row.
struct Choice {
    /// A symbol that says what it is or how it is, and its colour while it is not chosen.
    sign: (Style, &'static str),
    name: String,
    /// How it looks when chosen.
    chosen: Style,
}

fn choice(sign: &'static str, name: impl Into<String>) -> Choice {
    Choice { sign: (Dim, sign), name: name.into(), chosen: Pill }
}

/// The choices of a row side by side, the chosen one as a pill; or, where they do not fit, only
/// that one and how many there are.
fn pills(p: &Sheet, all: &[Choice], at: usize, here: bool, room: usize) -> Line {
    let text = |c: &Choice| match c.sign.1 {
        "" => c.name.clone(),
        sign => format!("{sign} {}", c.name),
    };
    let [left, right] = p.s.pill;
    let show = |c: &Choice, chosen: bool| -> Line {
        if !chosen {
            let sign = if c.sign.1.is_empty() { String::new() } else { format!("{} ", c.sign.1) };
            return vec![(Plain, " ".into()), (c.sign.0, sign), (Dim, c.name.clone()), (Plain, " ".into())];
        }
        // Bright only in the row that the keys change now.
        let style = if here || c.chosen != Pill { c.chosen } else { PillQuiet };
        let edge = match style {
            PillWarn => Warn,
            Pill => Accent,
            PillQuiet => PillEdge,
            _ => Dim,
        };
        vec![(edge, left.into()), (style, text(c)), (edge, right.into())]
    };
    if all.iter().map(|c| width(&text(c)) + 3).sum::<usize>() <= room + 1 {
        let each = all.iter().enumerate().map(|(i, c)| show(c, i == at));
        return each.collect::<Vec<_>>().join(&(Plain, " ".to_string()));
    }
    // The chosen one, as many of those beside it as fit, and how many there are.
    let count = format!("  {} of {}", at + 1, all.len());
    let length = |from: usize, to: usize| all[from..to].iter().map(|c| width(&text(c)) + 3).sum::<usize>();
    let (mut from, mut to) = (at, at + 1);
    loop {
        let fits = |from, to| length(from, to) + width(&count) <= room + 1;
        if to < all.len() && fits(from, to + 1) {
            to += 1;
        } else if from > 0 && fits(from - 1, to) {
            from -= 1;
        } else {
            break;
        }
    }
    let each = all.iter().enumerate().take(to).skip(from).map(|(i, c)| show(c, i == at));
    let mut line = each.collect::<Vec<_>>().join(&(Plain, " ".to_string()));
    line.push((Dim, count));
    line
}

/// The choices of a row, in so many columns.
fn values(p: &Sheet, app: &App, row: Row, room: usize) -> Line {
    let s = p.s;
    let here = row == app.row;
    let show = |all: &[Choice], at: usize| pills(p, all, at, here, room);
    let one = |name: &str, mark: Mark| {
        let name = fit(name, 40, s.more);
        match mark {
            Mark::None => choice("", name),
            Mark::Loaded => Choice { sign: (Good, s.dot), ..choice("", name) },
            // What cannot be started stays grey also when it is looked at.
            Mark::Over => Choice { chosen: PillQuiet, ..choice(s.cross, name) },
        }
    };
    match row {
        Row::Pc => match &app.pcs {
            None => vec![(Accent, format!(" {}", spinner(s, app.clock))), (Dim, " Looking for your PCs".into())],
            Some(all) if all.is_empty() => vec![(Dim, " None yet".into())],
            Some(all) => {
                let pc = |pc: &Pc| Choice { sign: state_symbol(app, p, pc), ..choice("", fit(&pc.name, 30, s.more)) };
                let at = all.iter().position(|pc| pc.name == app.pc).unwrap_or(0);
                show(&all.iter().map(pc).collect::<Vec<_>>(), at)
            }
        },
        Row::Model => {
            let family = app.kind().map(models::family);
            let kinds = app.kinds().0;
            let mark = |family: &str| {
                let quants: Vec<_> = kinds.iter().filter(|k| models::family(k) == family).collect();
                Mark::of(quants.iter().any(|k| app.is_loaded(k)), quants.iter().all(|k| app.is_over(k)))
            };
            let all: Vec<&str> = app.families().into_iter().map(models::family).collect();
            let at = all.iter().position(|f| Some(*f) == family).unwrap_or(0);
            show(&all.iter().map(|f| one(f, mark(f))).collect::<Vec<_>>(), at)
        }
        Row::Quant => {
            let all = app.quants();
            let at = all.iter().position(|m| Some(*m) == app.kind()).unwrap_or(0);
            let quant = |m: &&Model| one(&m.quant, Mark::of(app.is_loaded(m), app.is_over(m)));
            show(&all.iter().map(quant).collect::<Vec<_>>(), at)
        }
        Row::Context => {
            let (all, now) = (models::contexts(&app.forms()), app.context_length());
            let over = |c| models::form_for(&app.forms(), c).is_some_and(|m| app.over(m).is_some());
            let length = |c: &u64| one(&models::show_context(*c), Mark::of(false, over(*c)));
            show(&all.iter().map(length).collect::<Vec<_>>(), all.iter().rposition(|c| *c <= now).unwrap_or(0))
        }
        Row::Tool => {
            let at = tools::ALL.iter().position(|t| *t == app.tool).unwrap_or(0);
            show(&tools::ALL.map(|t| choice("", t.title())), at)
        }
        Row::Setup => {
            let all = app.setups();
            let at = app.setup().and_then(|s| all.iter().position(|a| a.name == s.name)).unwrap_or(0);
            show(&all.iter().map(|s| choice("", capital(&s.name))).collect::<Vec<_>>(), at)
        }
        Row::Online => {
            let on = match app.tool.calls_its_maker() {
                true => Choice { chosen: PillWarn, sign: (Warn, s.warning), ..choice("", "On") },
                false => choice(s.web, "On"),
            };
            show(&[choice(s.none, "Off"), on], app.is_online() as usize)
        }
        Row::After => {
            let (times, now) = (app.after_times(), app.after.as_ref().map_or(0, |a| a.minutes));
            // Only the one pointed at, or the first one, has all the words.
            let full = if now == 0 { times.get(1).copied().unwrap_or(0) } else { now };
            let time = |t: &u32| match t {
                0 => choice(s.unload, "Unload now"),
                t if *t == full => choice(s.keep, format!("Keep {}", minutes(*t))),
                t => choice("", minutes(*t)),
            };
            show(&times.iter().map(time).collect::<Vec<_>>(), times.iter().position(|t| *t == now).unwrap_or(0))
        }
        Row::Start => {
            let on = app.chosen().map_or(String::new(), |pc| format!(" on {}", fit(&pc.name, 30, s.more)));
            let go = match app.chat() {
                Picked::New => "Start",
                _ => "Resume with",
            };
            show(&[choice(s.go, format!("{go} {}{on}", app.tool.title()))], 0)
        }
        Row::Folder => {
            vec![(if here { Bold } else { Plain }, format!(" {}", fit(&shorten(&app.folder), room - 2, s.more)))]
        }
        Row::Chat => {
            let new = || choice(s.new, "New");
            match app.chat() {
                Picked::New => show(&[new(), choice(s.onward, "Resume")], 0),
                Picked::Last => show(&[new(), choice(s.onward, "Resume")], 1),
                Picked::One(found) => {
                    let title = format!("Resume: {}", fit(&found.title, room.saturating_sub(18), s.more));
                    show(&[new(), choice(s.onward, title)], 1)
                }
            }
        }
        Row::Sandbox => {
            let off = Choice { chosen: PillWarn, ..choice(s.warning, "Off") };
            show(&[choice(s.tick, "On"), off], app.open as usize)
        }
        Row::Edits => {
            let all = [choice(s.full, "This folder"), choice(s.none, "Nothing"), choice(s.partial, "Selected")];
            show(&all, app.edits as usize)
        }
        Row::Internet => show(&[choice(s.none, "Off"), choice(s.web, "On")], app.internet as usize),
        Row::Settings => show(&[choice("", "Separate"), choice("", "My own")], app.my_settings as usize),
        Row::Approval => {
            let all = app.approval_choices();
            let at = all.iter().position(|a| *a == app.approval()).unwrap_or(0);
            show(&all.iter().map(|a| approval(app, s, *a)).collect::<Vec<_>>(), at)
        }
    }
}

/// What is special about a choice.
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    None,
    /// It is in the PC's memory, so it answers at once, and takes nothing more.
    Loaded,
    /// It can be looked at and not started.
    Over,
}

impl Mark {
    fn of(loaded: bool, over: bool) -> Self {
        match (loaded, over) {
            (true, _) => Mark::Loaded,
            (_, true) => Mark::Over,
            _ => Mark::None,
        }
    }
}

/// What the row that is pointed at means, as it is set now: at most four lines.
fn about(p: &mut Sheet, app: &App) {
    let (style, text) = match app.row {
        Row::Pc => return about_pc(p, app),
        Row::Model => return about_model(p, app),
        Row::Quant => return about_model(p, app),
        Row::Context => return about_context(p, app),
        Row::Tool => (Plain, "The program you type in. All of them use the same model on your PC."),
        Row::Setup => match app.setup() {
            None => (Plain, "Started as it comes. Right shows its other setups; your own go in setups.json."),
            Some(setup) => {
                p.text(Plain, if setup.about.is_empty() { "One of your own setups." } else { &setup.about });
                return fact(p, "Adds", vec![(Dim, fit(&setup.args.join(" "), p.columns - 12, p.s.more))]);
            }
        },
        Row::Online => return about_online(p, app),
        Row::After => return about_after(p, app),
        Row::Start => return about_start(p, app),
        Row::Folder => (Plain, "Where it works. In the sandbox, this is the only folder it can change."),
        Row::Chat => match (app.chat(), app.open) {
            (Picked::One(found), _) => {
                for (user, text) in found.talk.iter().skip(found.talk.len().saturating_sub(4)) {
                    said(p, *user, text, 1);
                }
                return;
            }
            (Picked::Last, _) => (
                Plain,
                "Goes on with a chat. Enter shows all of them to choose from; without that, it is the last one in this folder.",
            ),
            (_, false) => (Plain, "Starts a new chat. Chats are kept on this computer only, encrypted."),
            (_, true) => (Plain, "Starts a new chat. Without the sandbox, chats are kept unencrypted."),
        },
        Row::Sandbox if app.open => {
            (Warn, "It can reach the internet, and read, change and delete everything that you can.")
        }
        Row::Sandbox => (Plain, "Protects this computer from mistakes: it gets only what the next rows allow."),
        Row::Edits if app.edits == Edits::Selected => {
            p.text(Plain, "It can change what you select, and only read the rest. Press Enter to select.");
            let words = app.selected().words(if p.side { 12 } else { 3 });
            let words = if p.side { words } else { fit(&words, p.columns - 12, p.s.more) };
            return fact(p, "Editable", vec![(Plain, words)]);
        }
        Row::Edits if app.read_only() => (Plain, "It can read your files, and change none."),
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

/// Whether the tool itself may use the internet, which is another matter than what it runs.
fn about_online(p: &mut Sheet, app: &App) {
    let (tool, maker) = (app.tool.title(), app.tool.maker());
    match (app.is_online(), app.tool.calls_its_maker()) {
        (false, true) => p.text(
            Plain,
            &format!(
                "{tool} itself contacts nobody but your model. Leave it so: online it would contact {maker}, and \
                 your model needs nothing from there."
            ),
        ),
        (false, false) => {
            p.text(Plain, &format!("{tool} itself contacts nobody but your model."));
            p.text(Dim, "On lets it download what it can be extended with.");
        }
        (true, true) => {
            p.text(Warn, &format!("Not recommended: {tool} can now contact {maker} by itself."));
        }
        (true, false) => {
            let what = match app.tool {
                tools::Tool::Pi => "extensions, skills and themes. Those from npm need npm on this computer.",
                _ => "plugins and language servers.",
            };
            p.text(Plain, &format!("{tool} can download {what}"));
        }
    }
    if app.is_online() && !app.open {
        p.text(Dim, "Its commands have the same network, so Internet is on too, and your other files are hidden.");
    }
}

fn about_after(p: &mut Sheet, app: &App) {
    let Some(after) = &app.after else { return };
    match after.minutes {
        0 => {
            p.text(Plain, &format!("{} gives its memory back now, unless someone else uses the model.", after.pc));
            p.text(Dim, "The next session loads it again first.");
        }
        m => {
            let time = minutes(m);
            p.text(Plain, &format!("It stays loaded for {time}, so that the next session starts at once."));
            p.text(Dim, "Or unload it now, to the left. Later, u does that as well.");
        }
    }
}

fn about_start(p: &mut Sheet, app: &App) {
    let chat = match app.chat() {
        Picked::New => "a new one".into(),
        Picked::Last => "the last one in this folder".into(),
        Picked::One(found) => found.title.clone(),
    };
    fact(p, "Folder", vec![(Plain, fit(&shorten(&app.folder), p.columns - 12, p.s.more))]);
    fact(p, "Chat", vec![(Plain, fit(&chat, p.columns - 12, p.s.more))]);
    if let Some(setup) = app.setup() {
        fact(p, "Setup", vec![(Plain, capital(&setup.name))]);
    }
}

fn minutes(m: u32) -> String {
    match m {
        m if m >= 60 && m.is_multiple_of(60) => format!("{} h", m / 60),
        m => format!("{m} min"),
    }
}

fn capital(name: &str) -> String {
    let mut letters = name.chars();
    letters.next().map_or(String::new(), |first| first.to_uppercase().chain(letters).collect())
}

fn state_symbol(app: &App, p: &Sheet, pc: &Pc) -> (Style, &'static str) {
    match pc.state {
        State::Ready => (Good, p.s.dot),
        State::On => (Good, p.s.ring),
        State::Loading | State::Unloading | State::Waking => (Accent, spinner(p.s, app.clock)),
        State::InUse => (Warn, p.s.taken),
        State::Off => (Dim, p.s.bullet),
        State::Unreachable => (Dim, p.s.cross),
    }
}

fn about_pc(p: &mut Sheet, app: &App) {
    let bar_length = if p.side { p.columns - 3 } else { 10 };
    let Some(pc) = app.chosen() else {
        if let Some(trouble) = &app.trouble {
            p.text(Plain, trouble);
        } else if app.pcs.is_some() && app.servers.is_empty() {
            p.text(Plain, "This computer has not joined a server yet. Press i to use an invite.");
        }
        return;
    };
    let loaded = match &pc.loaded[..] {
        [] => String::new(),
        [one] => fit(&one.name, 24, p.s.more),
        several => format!("{} models", several.len()),
    };
    let status = match pc.state {
        State::Ready if !loaded.is_empty() => format!("ready with {loaded}"),
        State::Ready | State::Loading => pc.state.words().into(),
        State::On => "on (model not loaded)".into(),
        State::Off => "off; it will be woken when you start".into(),
        other => other.words().to_string(),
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
    let through = fit(&through, if p.side { 60 } else { p.columns.saturating_sub(13 + width(&status)) }, p.s.more);
    fact(p, "Status", vec![(style, format!("{symbol} ")), (Plain, status), (Dim, through)]);
    let (bar, rest) = (p.s.bar, p.s.bar_rest);
    let (more, room) = (p.s.more, if p.side { 200 } else { p.columns }); // there, it is wrapped
    // The part that the loaded models take is drawn differently, and named.
    let in_use = |m: Memory, part: fn(&Loaded) -> i64, what: &str| -> Line {
        let cells = |mib: i64| {
            ((mib * bar_length as i64 + m.total_mib / 2) / m.total_mib.max(1)).clamp(0, bar_length as i64) as usize
        };
        let models = pc.loaded.iter().map(part).sum::<i64>().clamp(0, m.used_mib.max(0));
        let filled = cells(m.used_mib).max((models > 0) as usize);
        let of_models = if models > 0 { cells(models).clamp(1, filled) } else { 0 };
        let mut text = format!("{} of {} GB in use", gb(m.used_mib), gb(m.total_mib));
        if models > 0 {
            text += &format!(", {} by {}", gb(models), fit(&loaded, 14, more));
        }
        let text = format!("{text:<21}");
        let what = fit(what, room.saturating_sub(13 + bar_length + 2 + width(&text) + 2).min(28), more);
        vec![
            (Accent, bar.repeat(filled - of_models)),
            (Good, p.s.bar_model.repeat(of_models)),
            (Dim, rest.repeat(bar_length - filled)),
            (Plain, format!("  {text}")),
            (Plain, if models > 0 { format!("  {what}") } else { what }),
        ]
    };
    if p.resources_shown {
        let card = pc.card.as_ref().map(|c| vec![(Plain, format!("{}, {} GB", c.name, gb(c.memory.total_mib)))]);
        fact(p, "Graphics", card.unwrap_or_else(unknown));
        let machine = pc.machine.as_ref().map(|m| {
            let cpu = fit(&processor(&m.cpu), 30, more);
            vec![(Plain, format!("{cpu}, {} threads, {} GB RAM", m.threads, gb(m.ram_mib)))]
        });
        fact(p, "Processor", machine.unwrap_or_else(unknown));
        let system = pc.machine.as_ref().map(|m| vec![(Plain, printable(&m.system))]);
        return fact(p, "System", system.unwrap_or_else(unknown));
    }
    let card = pc.card.as_ref().map(|c| in_use(c.memory, |l| l.vram_mib, &c.name));
    let ram = pc.machine.as_ref().map(|m| Memory { used_mib: m.ram_used_mib, total_mib: m.ram_mib });
    let ram = ram.map(|m| in_use(m, |l| l.ram_mib, "RAM"));
    fact(p, "Graphics", card.unwrap_or_else(unknown));
    fact(p, "Memory", ram.unwrap_or_else(unknown));
    let machine = pc.machine.as_ref().map(|m| {
        let system = fit(&printable(&m.system), 20, more);
        vec![(Plain, format!("{}, {} threads, {system}", fit(&processor(&m.cpu), 30, more), m.threads))]
    });
    fact(p, "Processor", machine.unwrap_or_else(unknown));
}

fn about_model(p: &mut Sheet, app: &App) {
    let Some(m) = app.form() else { return };
    if p.roomy {
        let title = if m.title.is_empty() { models::family(m) } else { &m.title };
        fact(p, "Name", vec![(Bold, title.to_string())]);
        for (name, value) in [("Made by", &m.maker), ("Parameters", &m.parameters), ("Quantized", &m.quant)] {
            if !value.is_empty() {
                fact(p, name, vec![(Plain, value.clone())]);
            }
        }
        if m.size_gb > 0 {
            fact(p, "On disk", vec![(Plain, format!("{} GB", m.size_gb))]);
        }
        if m.tok_s > 0 {
            fact(p, "Writes", vec![(Plain, format!("{} tok/s", m.tok_s))]);
        }
        if !preview(p, app) {
            let takes = takes(p, app, m);
            fact(p, "Memory", takes);
        }
        if !m.about.is_empty() {
            fact(p, "Good at", vec![(Plain, m.about.clone())]);
        }
        return;
    }
    let title = if m.title.is_empty() { models::family(m) } else { &m.title };
    let maker = if m.maker.is_empty() { String::new() } else { format!("  by {}", m.maker) };
    fact(p, "Name", vec![(Plain, fit(title, 48, p.s.more)), (Dim, fit(&maker, 24, p.s.more))]);
    let room = if p.side { 200 } else { p.columns - 12 };
    let names = [&m.parameters, &m.quant].into_iter().filter(|t| !t.is_empty()).cloned();
    let size = (m.size_gb > 0).then(|| format!("{} GB", m.size_gb));
    let speed = (m.tok_s > 0).then(|| format!("writes {} tok/s", m.tok_s));
    let context = (app.context_length() > 0).then(|| format!("{} context", models::show_context(app.context_length())));
    let size: Vec<String> = names.chain(size).chain(speed).chain(context).collect();
    let size = if size.is_empty() { unknown() } else { vec![(Plain, fit(&size.join(", "), room, p.s.more))] };
    fact(p, "Size", size);
    if preview(p, app) {
        return;
    }
    let takes = takes(p, app, m);
    fact(p, "Memory", takes);
    if !m.about.is_empty() {
        fact(p, "Good at", vec![(Plain, fit(&m.about, room, p.s.more))]);
    }
}

/// What the PC's memory would look like with the chosen model, where there is no box with that.
fn preview(p: &mut Sheet, app: &App) -> bool {
    let known = to_load(app).is_some_and(|m| m.vram_mib + m.ram_mib > 0);
    let Some(pc) = app.chosen().filter(|_| known && !p.resources_shown) else { return false };
    let length = if p.side { p.columns - 3 } else { p.columns.saturating_sub(13 + 2 + 24).clamp(10, 60) };
    for (name, graphics) in [("Graphics", true), ("Memory", false)] {
        let Some(shares) = shares(p, app, pc, graphics, length) else { continue };
        let sum = (shares.sum.0, format!("  {}", shares.sum.1));
        fact(p, name, shares.bar.into_iter().chain([sum]).collect());
    }
    true
}

/// What a model needs of the PC's memory, and whether it can have that now.
fn takes(p: &Sheet, app: &App, m: &Model) -> Line {
    let Some(pc) = app.chosen() else { return unknown() };
    let room = if p.side { 200 } else { p.columns - 14 };
    if let Some(loaded) = pc.is_loaded(m) {
        let others = match loaded.running {
            0 => "loaded now; several people can use it at the same time".into(),
            1 => "loaded now and answering a request; you can use it, too".into(),
            n => format!("loaded now and answering {n} requests; you can use it, too"),
        };
        return vec![(Good, format!("{} ", p.s.dot)), (Plain, fit(&others, room, p.s.more))];
    }
    if let Some(over) = app.over(m) {
        return vec![(Warn, format!("{} ", p.s.cross)), (Plain, fit(&over.to_string(), room, p.s.more))];
    }
    let part = |mib: i64, what: &str| (mib > 0).then(|| format!("{} GB {what}", gb(mib)));
    let needs: Vec<_> = part(m.vram_mib, "graphics memory").into_iter().chain(part(m.ram_mib, "RAM")).collect();
    let needs = if needs.is_empty() { "not known yet".into() } else { format!("needs {}", needs.join(" and ")) };
    let leaves: Vec<&str> = pc.replaced(m).iter().map(|l| &l.name[..]).collect();
    let instead = if leaves.is_empty() { String::new() } else { format!("; replaces {}", leaves.join(", ")) };
    vec![(Plain, fit(&(needs + &instead), room + 2, p.s.more))]
}

/// What the chosen length of context costs on this PC.
fn about_context(p: &mut Sheet, app: &App) {
    let (forms, length) = (app.forms(), app.context_length());
    p.text(Plain, "How much it can keep in mind: your chat, and the files it has read.");
    let Some(e) = app.form().and_then(|m| models::estimate(m, length)) else {
        return p.text(Dim, "What a longer one costs was not measured on this PC yet (spr bench NAME --contexts).");
    };
    let about = if e.measured { "" } else { "about " };
    let read = if e.read < 90.0 { format!("{:.0} s", e.read) } else { format!("{:.0} min", e.read / 60.0) };
    let full = format!("{about}{:.0} tok/s; reading it all again takes {about}{read}", e.tok_s);
    fact(p, "When full", vec![(Plain, full)]);
    if let Some(card) = app.chosen().and_then(|pc| pc.card.as_ref()).filter(|_| e.vram_mib > 0.0) {
        let used = e.vram_mib / 1024.0;
        let total = gb(card.memory.total_mib);
        let tight = used > total as f64 * 0.96;
        let text = format!("{about}{used:.1} of {total} GB");
        fact(
            p,
            "Graphics",
            vec![(if tight { Warn } else { Plain }, text), (Dim, if tight { "  full" } else { "" }.into())],
        );
    }
    let advice = models::recommended(&forms);
    let mut line = vec![];
    for c in models::contexts(&forms) {
        let part = models::part_of_best(&forms, c).unwrap_or(0.0).clamp(0.0, 1.0);
        let bar = p.s.levels[(part * (p.s.levels.len() - 1) as f64).round() as usize];
        let style = if c == length {
            AccentBold
        } else if c > advice {
            Warn
        } else {
            Plain
        };
        line.push((style, format!("{bar}{bar} ")));
    }
    let most = models::contexts(&forms).last().copied();
    let text = match Some(advice) == most {
        true => format!(" keeps its speed up to {}", models::show_context(advice)),
        false => format!(" best up to {}; slower than half after that", models::show_context(advice)),
    };
    line.push((Dim, text));
    fact(p, "Speed", line);
}

fn unknown() -> Line {
    vec![(Dim, "known when it is on".to_string())]
}

fn fact(p: &mut Sheet, name: &str, what: Line) {
    if p.side {
        p.line(vec![(Dim, name)]);
        for line in wrap(what, p.columns - 2) {
            p.lines.push([(Plain, format!("{MARGIN}  "))].into_iter().chain(line).collect());
        }
        return;
    }
    let name = (Dim, format!("{MARGIN}{name:<11}"));
    p.lines.push([name].into_iter().chain(what).collect());
}

fn approval(app: &App, s: &Symbols, a: Approval) -> Choice {
    let [ask, edit, plan, auto, all] = s.approvals;
    let c = match a {
        Approval::Own => choice("", "My own"),
        Approval::Manual => choice(ask, "Manual"),
        Approval::Edits => choice(edit, "Accept edits"),
        Approval::Plan => choice(plan, "Plan"),
        Approval::Auto => choice(auto, "Auto"),
        Approval::Bypass => choice(all, "Bypass"),
    };
    let risky = app.open && a == Approval::Bypass;
    Choice { chosen: if risky { PillWarn } else { Pill }, ..c }
}

/// What the chosen approval means, shown while its row is selected.
fn about_approval(app: &App) -> (Style, &'static str) {
    let text = match (app.approval(), app.open) {
        (Approval::Own, _) => "As in your own settings.",
        (Approval::Manual, _) => "It asks before it changes a file or runs a command.",
        (Approval::Edits, _) => "It changes files by itself, and asks before most commands.",
        (Approval::Plan, _) => "It only looks around and makes a plan, until you agree to it.",
        (Approval::Auto, _) => "It works by itself. The model checks each risky step first.",
        (Approval::Bypass, false) if app.read_only() => "It never asks. The sandbox keeps every file as it is.",
        (Approval::Bypass, false) => "It never asks. The sandbox protects everything outside this folder.",
        (Approval::Bypass, true) => return (Warn, "It never asks, and can change or delete any of your files."),
    };
    (Plain, text)
}

/// Every model of the PC, to compare.
fn models_page(p: &mut Sheet, app: &App, at: usize) {
    let on = format!("On {}. The speed was measured there, writing one answer.", app.pc);
    p.title("Which model?", &on);
    let (kinds, chosen) = app.kinds();
    let longest = |text: fn(&Model) -> &str, most| kinds.iter().map(|m| width(text(m))).max().unwrap_or(0).min(most);
    let (names, quants) = (longest(models::family, 30).max(10), longest(|m| &m.quant, 14));
    for (i, m) in kinds.iter().enumerate() {
        let here = i == at;
        let over = app.is_over(m);
        let (mark_style, mark) = match (app.is_loaded(m), i == chosen) {
            (true, _) => (Good, p.s.dot),
            _ if over => (Dim, p.s.cross),
            (_, true) => (AccentBold, p.s.tick),
            _ => (Plain, " "),
        };
        let cell = |text: &str, most: usize| {
            let text = fit(text, most, p.s.more);
            format!("{text}{}", " ".repeat(most - width(&text)))
        };
        let figure = |n: u32, unit: &str| if n > 0 { format!("{n} {unit}") } else { "?".into() };
        let most = models::forms(app.models(), m).last().map_or(0, |m| m.context);
        let context = if most > 0 { format!("{} context", models::show_context(most)) } else { String::new() };
        p.line(vec![
            (Accent, if here { p.s.pointer } else { " " }),
            (mark_style, &format!(" {mark} ")),
            (
                match (over, here) {
                    (true, _) => Dim,
                    (_, true) => AccentBold,
                    _ => Plain,
                },
                &cell(models::family(m), names),
            ),
            (Dim, &format!("  {}", cell(&m.quant, quants))),
            (Dim, &format!("  {:>7}  {:>10}  {context:>13}", figure(m.size_gb, "GB"), figure(m.tok_s, "tok/s"))),
        ]);
    }
    if let Some(m) = kinds.get(at).filter(|m| !m.title.is_empty()) {
        p.blank();
        let maker = if m.maker.is_empty() { String::new() } else { format!(" by {}", m.maker) };
        let parameters = if m.parameters.is_empty() { String::new() } else { format!(", {} parameters", m.parameters) };
        p.line(vec![(Bold, &fit(&m.title, 50, p.s.more)), (Dim, &fit(&format!("{maker}{parameters}"), 50, p.s.more))]);
        p.text(Plain, &m.about);
    }
    let pointed = kinds.get(at);
    if let Some(form) = pointed.and_then(|kind| app.form_of(kind)) {
        p.blank();
        let takes = takes(p, app, form);
        p.lines.push([(Dim, format!("{MARGIN}Memory  "))].into_iter().chain(takes).collect());
    }
    let mut keys = vec![("Enter", "to choose"), (p.s.up_down, "to move"), ("Esc", "to go back")];
    if pointed.is_some_and(|kind| app.is_over(kind)) {
        keys.remove(0);
    }
    p.keys(&keys);
}

/// One sentence with everything that will happen.
fn summary(p: &mut Sheet, app: &App, pc: &Pc) {
    if pc.state.usable()
        && let Some(m) = app.form().filter(|m| app.over(m).is_some())
    {
        let text = format!("{} is over the limit on {}. Choose another model.", m.name, pc.name);
        return p.line(vec![(Warn, p.s.warning), (Plain, &format!(" {}", fit(&text, p.columns - 2, p.s.more)))]);
    }
    let (pc, state, tool) = (pc.name.as_str(), pc.state, app.tool.title());
    let start = match state {
        State::InUse | State::Unreachable => {
            return p.line(vec![(Dim, &format!("{pc} is {}. Choose another PC, or wait.", state.words()))]);
        }
        State::Off | State::Waking => format!("{pc} wakes up, then {tool} starts"),
        _ => format!("{tool} will run on {pc}"),
    };
    let some = app.edits == Edits::Selected && !app.read_only();
    let sandbox = match (app.read_only(), app.internet) {
        (false, false) if some => " in a sandbox without internet, with your selection.",
        (false, true) if some => " in a sandbox with internet, with your selection.",
        (false, false) => " in a sandbox without internet.",
        (true, false) => " in a read-only sandbox without internet.",
        (false, true) => " in a sandbox with internet.",
        (true, true) => " in a read-only sandbox with internet.",
    };
    match app.open {
        false => {
            let start = fit(&start, p.columns - 2, p.s.more);
            let sandbox = fit(sandbox, p.columns - 2 - width(&start), p.s.more);
            p.line(vec![(Good, p.s.go), (Plain, " "), (Plain, &start), (Dim, &sandbox)])
        }
        true => p.line(vec![
            (Warn, p.s.go),
            (Plain, " "),
            (Plain, &start),
            (Plain, " "),
            (WarnBold, "without a sandbox"),
            (Plain, "."),
        ]),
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
    let (left, right) = sides(p.s);
    p.keys(&[("Enter", "to use it"), (p.s.up_down, "choose"), (right, "open"), (left, "go up"), ("Esc", "back")]);
}

/// The files and folders, each with a symbol for whether it can be changed.
fn paths(p: &mut Sheet, app: &App, dir: &str, found: &[Entry], at: usize) {
    p.title("What can it change?", "The rest it can only read; the sandbox makes sure of that.");
    let project = app.folder.file_name().map_or("/".into(), |n| n.to_string_lossy().into_owned());
    let way: Vec<&str> = std::iter::once(&project[..]).chain(dir.split('/').filter(|d| !d.is_empty())).collect();
    let way = way.join(&format!(" {} ", p.s.into));
    let long = width(&way).saturating_sub(p.columns - 4); // its end says where one is
    let way: String = way.chars().skip(long).collect();
    p.line(vec![(Accent, icon(p.s, Row::Folder)), (Bold, &way)]);
    let editable = app.selected();
    let room = p.rows.saturating_sub(p.lines.len() + 6).max(3);
    let from = (at + 1).saturating_sub(room);
    let names = p.columns.min(80) - 32;
    for i in (0..found.len() + 1).skip(from).take(room) {
        let entry = i.checked_sub(1).map(|i| &found[i]);
        let name = match entry {
            None => "everything in here".into(),
            Some(e) if e.folder => format!("{}/", e.name),
            Some(e) => e.name.clone(),
        };
        let path = match entry {
            None => dir.to_string(),
            Some(e) if dir.is_empty() => e.name.clone(),
            Some(e) => format!("{dir}/{}", e.name),
        };
        let (style, symbol, words) = match editable.state(&path) {
            _ if entry.is_some_and(|e| e.fixed) => (Dim, p.s.bullet, "a link: as what it leads to"),
            PathState::Full => (Good, p.s.full, "can be changed"),
            PathState::Partial if editable.is(&path) => (Accent, p.s.partial, "in part, also new files"),
            PathState::Partial => (Accent, p.s.partial, "in part"),
            PathState::None => (Dim, p.s.none, "read only"),
        };
        let here = i == at;
        let name = fit(&name, names, p.s.more);
        let gap = " ".repeat(names - width(&name) + 2);
        p.line(vec![
            (Accent, if here { p.s.pointer } else { " " }),
            (style, &format!(" {symbol} ")),
            (if here { AccentBold } else { Plain }, &name),
            (Dim, &format!("{gap}{words}")),
        ]);
    }
    p.blank();
    let left = (found.len() + 1).saturating_sub(from + room);
    let more = if left > 0 { format!("{left} more below   ") } else { String::new() };
    p.line(vec![
        (Dim, &more),
        (Good, p.s.full),
        (Dim, " all of it   "),
        (Accent, p.s.partial),
        (Dim, " part of it   "),
        (Dim, p.s.none),
        (Dim, " read only"),
    ]);
    let (left, right) = sides(p.s);
    let up = if dir.is_empty() { "back" } else { "up" };
    p.keys(&[("Space", "to switch"), (p.s.up_down, "move"), (right, "open"), (left, up), ("Enter", "done")]);
}

/// The chats on this computer, as Claude Code shows them with --resume.
fn history(p: &mut Sheet, app: &App, typed: &str, at: usize, here: bool, preview: bool) {
    let found = app.fitting(typed, here);
    let count = if found.is_empty() { String::new() } else { format!("  {} of {}", at + 1, found.len()) };
    p.line(vec![(Bold, "Go on with a chat"), (Dim, &count)]);
    if preview && let Some(chat) = found.get(at) {
        return what_was_said(p, app, chat);
    }
    let search = if typed.is_empty() { "type to search" } else { "" };
    p.line(vec![(Accent, p.s.pointer), (Plain, " "), (Plain, typed), (Accent, p.s.cursor), (Dim, search)]);
    p.blank();
    if found.is_empty() {
        let none = match (typed.is_empty(), here) {
            (false, _) => "No chat fits that.",
            (true, true) => "There are none in this folder yet.",
            (true, false) => "There are none yet. Start one, and it will be here the next time.",
        };
        p.line(vec![(Dim, none)]);
    }
    let room = (p.rows.saturating_sub(p.lines.len() + 4) / 3).max(1);
    let from = (at + 1).saturating_sub(room);
    for (i, chat) in found.iter().enumerate().skip(from).take(room) {
        let pointed = i == at;
        p.line(vec![
            (Accent, if pointed { p.s.pointer } else { " " }),
            (if pointed { AccentBold } else { Plain }, &format!(" {}", fit(&chat.title, p.columns - 2, p.s.more))),
        ]);
        let about = fit(&about_chat(p, app, chat), p.columns - 2, p.s.more);
        p.line(vec![(Dim, &format!("  {about}"))]);
        p.blank();
    }
    match &app.note {
        Some((_, text)) => {
            p.line(vec![(Warn, p.s.warning), (Plain, &format!(" {}", fit(text, p.columns - 2, p.s.more)))])
        }
        None => p.blank(),
    }
    let folders = if here { "all folders" } else { "only this folder" };
    while p.lines.pop_if(|l| l.is_empty()).is_some() {}
    let (_, right) = sides(p.s);
    p.keys(&[("Enter", "to go on"), (right, "preview"), ("Ctrl+A", folders), ("Esc", "back")]);
}

/// "2 hours ago · Claude Code · main · 1.2 MB · ~/code/website"
fn about_chat(p: &Sheet, app: &App, chat: &Found) -> String {
    let size = match chat.bytes {
        b if b < 1 << 20 => format!("{} KB", (b >> 10).max(1)),
        b => format!("{:.1} MB", b as f64 / (1 << 20) as f64),
    };
    let mut parts = vec![ago(app.now - chat.when), chat.tool.title().into()];
    parts.extend((!chat.branch.is_empty()).then(|| chat.branch.clone()));
    parts.extend([size, shorten(&chat.folder)]);
    parts.extend((chat.place != Place::Sandbox).then(|| "no sandbox".into()));
    parts.join(&format!(" {} ", p.s.bullet))
}

fn ago(seconds: i64) -> String {
    let (n, unit) = match seconds {
        ..60 => return "just now".into(),
        60..3600 => (seconds / 60, "minute"),
        3600..86400 => (seconds / 3600, "hour"),
        86400..2_592_000 => (seconds / 86400, "day"),
        _ => (seconds / 2_592_000, "month"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

fn what_was_said(p: &mut Sheet, app: &App, chat: &Found) {
    p.line(vec![(AccentBold, &fit(&chat.title, p.columns, p.s.more))]);
    p.line(vec![(Dim, &fit(&about_chat(p, app, chat), p.columns, p.s.more))]);
    p.blank();
    // The end matters most, so the first ones give way.
    let room = p.rows.saturating_sub(p.lines.len() + 3);
    let each = (room / chat.talk.len().max(1)).clamp(2, 6) - 1;
    let shown = (room / (each + 1)).max(1);
    for (user, text) in chat.talk.iter().skip(chat.talk.len().saturating_sub(shown)) {
        said(p, *user, text, each);
        p.blank();
    }
    p.lines.pop_if(|l| l.is_empty());
    let (left, _) = sides(p.s);
    p.keys(&[("Enter", "to go on with it"), (left, "back to the list")]);
}

/// Something the user or the tool said, on at most so many lines.
fn said(p: &mut Sheet, user: bool, text: &str, lines: usize) {
    let before = p.lines.len();
    let columns = p.columns.min(86) - 5;
    let mut rest = text;
    for i in 0..lines {
        let last = i + 1 == lines;
        let piece = if last { fit(rest, columns, p.s.more) } else { first_words(rest, columns) };
        let who = if i > 0 {
            ""
        } else if user {
            "You"
        } else {
            "It"
        };
        p.line(vec![(Dim, &format!("{who:<5}")), (if user { Bold } else { Plain }, piece.trim())]);
        if last || piece.len() >= rest.len() {
            break;
        }
        rest = &rest[piece.len()..];
    }
    debug_assert!(p.lines.len() - before <= lines);
}

/// As many whole words from the start as fit.
fn first_words(text: &str, columns: usize) -> String {
    if width(text) <= columns {
        return text.into();
    }
    let start = fit(text, columns, "");
    let end = start.rfind(' ').filter(|at| *at > 0).map_or(start.len(), |at| at + 1);
    text[..end].into()
}

/// The keys left and right, apart.
fn sides(s: &Symbols) -> (&'static str, &'static str) {
    let (left, right) = s.left_right.split_at(s.left_right.find(['→', 'r']).unwrap_or(0));
    (left.trim_end_matches('/'), right)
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
        ("p m t f s e a c", "one key for each: PC, model, tool, folder, ..."),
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
