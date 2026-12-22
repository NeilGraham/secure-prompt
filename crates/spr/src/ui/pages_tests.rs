//! Every page at two sizes, compared with the files in `screens` (`-large` only where
//! the larger window looks different). After a wanted
//! change, run the tests with UPDATE_SCREENS=1 and look at the difference.

use super::*;
use crate::agent::Chat;
use crate::run::Mode;
use crate::tools::Tool;
use crate::{
    config::{Last, Login},
    pcs::tests::pc,
    ui::{
        app::{Do, Edits, Field, choose as choose_page, expand},
        paint::{Colours, Look},
    },
};
use crossterm::event::KeyCode;
use fleet_common::api::Model;
use std::path::PathBuf;

const PLAIN: Look = Look { colours: Colours::True, light: false, unicode: true };

fn login(name: &str) -> Login {
    Login { name: name.into(), url: "https://100.64.0.10:9443".into(), ca: "".into(), user: "alice".into() }
}

fn app(page: Page) -> App {
    let mut a = App::new(PLAIN, page, Last::default(), "/home/alice/code/website".into());
    (a.servers, a.unlocked) = (vec![login("home")], true);
    a.clock = Duration::from_secs(100);
    let mut studio = pc("studio", State::InUse, 22);
    studio.card.as_mut().unwrap().name = "RTX 5090".into();
    let mut office = pc("office-pc", State::On, 1);
    office.person = true;
    a.set_pcs(
        vec![
            pc("gaming-pc", State::Ready, 14),
            office,
            studio,
            pc("attic", State::Off, 0),
            pc("old-laptop", State::Unreachable, 0),
        ],
        None,
    );
    a
}

fn text(app: &App, columns: usize, rows: usize) -> String {
    let lines = draw(app, columns, rows);
    assert!(lines.len() <= rows, "{} lines in {rows} rows", lines.len());
    let lines = lines.iter().map(|l| l.iter().map(|(_, t)| t.as_str()).collect::<String>());
    lines
        .inspect(|l| assert!(width(l) <= columns.max(80), "too wide: {l}"))
        .map(|l| l.trim_end().replace(VERSION, "1.0.0") + "\n")
        .collect()
}

fn check(name: &str, app: &App) {
    for (columns, rows) in [(80, 24), (120, 40)] {
        let got = text(app, columns, rows);
        let path = |size: &str| format!("{}/src/ui/screens/{name}{size}.txt", env!("CARGO_MANIFEST_DIR"));
        let read = |size| std::fs::read_to_string(path(size)).map(|t| t.replace("\r\n", "\n"));
        let large = if columns > 80 { "-large" } else { "" };
        if std::env::var_os("UPDATE_SCREENS").is_some() {
            let _ = std::fs::remove_file(path(large));
            if large.is_empty() || read("").unwrap() != got {
                std::fs::write(path(large), &got).unwrap();
            }
        }
        let want = read(large).or(read("")).unwrap_or_default();
        assert_eq!(got, want, "{name} looks different; see the top of this file");
        // The last line, with the keys, must be there at any size.
        assert!(got.trim_end().lines().last().unwrap().contains(['·', 'E']), "{got}");
    }
}

fn busy(doing: &str, hint: &str, seconds: u64, progress: Option<(u64, u64)>) -> Page {
    let since = Duration::from_secs(100 - seconds);
    Page::Busy(Busy { doing: doing.into(), hint: hint.into(), since, progress, can_stop: true })
}

#[test]
fn main_page() {
    let mut a = app(Page::Main);
    check("main", &a);
    a.key(KeyCode::Char('s'));
    check("main-no-sandbox", &a);
    a.key(KeyCode::Char('s'));
    (a.edits, a.internet) = (Edits::Nothing, true);
    check("main-read-only-internet", &a);
    (a.edits, a.internet, a.row) = (Edits::Folder, false, Row::Pc);
    a.pc = "attic".into();
    check("main-off", &a);
    a.pcs = None;
    check("main-loading", &a);
    a.set_pcs(
        vec![],
        Some("The server cannot be reached. Is your network connected, for example Tailscale? Trying again.".into()),
    );
    check("main-offline", &a);
    a.set_pcs(vec![], None);
    check("main-none", &a);
    a.set_pcs((0..30).map(|i| pc(&format!("pc-{i:02}"), State::On, i % 24)).collect(), None);
    a.pc = "pc-17".into();
    check("main-many", &a);
}

#[test]
fn a_pc_with_several_models() {
    let mut a = app(Page::Main);
    let pcs = a.pcs.as_mut().unwrap();
    let m = |name: &str, size_gb, tok_s| Model { name: name.into(), size_gb, tok_s, ..Model::default() };
    pcs[0].models = vec![m("qwen4", 34, 690), m("deepseek", 260, 27), m("new", 12, 0)];
    pcs[0].context = 262144;
    assert_eq!(a.options().model.as_deref(), Some("qwen4"), "the first is the usual one");
    press(&mut a, &[KeyCode::Down, KeyCode::Right]);
    assert_eq!(a.options().model.as_deref(), Some("deepseek"));
    check("main-models", &a);
    press(&mut a, &[KeyCode::Left, KeyCode::Left]);
    assert_eq!((a.options().model.as_deref(), a.last().model.as_str()), (Some("new"), "new"));
    // Compared side by side.
    press(&mut a, &[KeyCode::Enter, KeyCode::Up]);
    check("models", &a);
    press(&mut a, &[KeyCode::Enter]);
    assert!(matches!(a.page, Page::Main) && a.model == "deepseek");
    // A PC without the wanted model gets its own usual one.
    a.pc = "office-pc".into();
    assert_eq!(a.options().model.as_deref(), Some("qwen4"));
}

/// What is loaded has its own part of the bars and can be shared; what is over the limit can be
/// looked at and not started.
#[test]
fn loaded_models_and_limits() {
    use fleet_common::{api::Loaded, room::Limits};
    let mut a = app(Page::Main);
    let m = |name: &str, size_gb, tok_s, vram: i64, ram: i64| Model {
        name: name.into(),
        size_gb,
        tok_s,
        vram_mib: vram * 1024,
        ram_mib: ram * 1024,
        about: "Hard problems.".into(),
        ..Model::default()
    };
    let there = &mut a.pcs.as_mut().unwrap()[0];
    there.models = vec![m("qwen4", 34, 690, 10, 11), m("deepseek", 260, 60, 16, 90), m("small", 8, 300, 6, 2)];
    there.loaded = vec![Loaded { name: "qwen4".into(), vram_mib: 10 * 1024, ram_mib: 11 * 1024, running: 1 }];
    check("main-loaded", &a);
    let shown = text(&a, 80, 24);
    assert!(
        shown.contains("ready with qwen4") && shown.contains("━━████────  14 of 24 GB in use, 10 by qwen4"),
        "{shown}"
    );
    // It is shared, also where the limit is reached.
    a.limits = Limits { vram_pct: Some(50), ram_pct: Some(80) };
    a.row = Row::Model;
    check("main-loaded-model", &a);
    assert_eq!(a.key(KeyCode::Enter), None, "compares");
    press(&mut a, &[KeyCode::Esc, KeyCode::Up]);
    assert_eq!(a.key(KeyCode::Enter), Some(Do::Start));

    // The other one would take its place, and is still too much.
    a.row = Row::Model;
    press(&mut a, &[KeyCode::Right]);
    assert_eq!(a.options().model.as_deref(), Some("deepseek"), "it can be looked at");
    check("main-over", &a);
    a.row = Row::Pc;
    assert_eq!(a.key(KeyCode::Enter), None);
    assert!(text(&a, 80, 24).contains("deepseek would fill 20 of 24 GB graphics memory; the limit is 50%"));
    a.row = Row::Model;
    press(&mut a, &[KeyCode::Enter]);
    check("models-over", &a);
    assert_eq!(press(&mut a, &[KeyCode::Enter]), None);
    assert!(matches!(a.page, Page::Models { at: 1 }), "it stays there");
    press(&mut a, &[KeyCode::Down, KeyCode::Enter]);
    assert!(matches!(a.page, Page::Main) && a.model == "small");
    let shown = text(&a, 80, 24);
    assert!(shown.contains("▓") && shown.contains("4 + 6 = 10 of 24 GB"), "without qwen4, which it replaces: {shown}");
    let shown = text(&a, 120, 46);
    for part in ["gaming-pc with small", "━ 4 other programs", "▓ 6 small", "─ 14 free", "qwen4 now, and makes room"]
    {
        assert!(shown.contains(part), "{part}: {shown}");
    }

    // Beside the loaded one, where the engine keeps two.
    a.limits = Limits { vram_pct: Some(80), ram_pct: None };
    a.pcs.as_mut().unwrap()[0].together = 2;
    assert!(a.over(&a.models()[2].clone()).is_some(), "14 + 6 of 24 GB");
    a.limits = Limits { vram_pct: Some(90), ram_pct: None };
    assert!(a.over(&a.models()[2].clone()).is_none());
    assert!(!text(&a, 80, 24).contains("replaces"));

    // Without a limit everything can be started. Nothing wanted: the first that fits.
    a.limits = Limits::default();
    assert!(a.models().to_vec().iter().all(|m| a.over(m).is_none()));
    (a.model, a.pcs.as_mut().unwrap()[0].loaded) = (String::new(), vec![]);
    a.limits.vram_pct = Some(90);
    assert_eq!(a.options().model.as_deref(), Some("small"));
    let mut plain = a;
    plain.look.unicode = false;
    assert!(text(&plain, 80, 24).is_ascii());
}

#[test]
fn the_users_limits() {
    let mut a = app(Page::Main);
    press(&mut a, &[KeyCode::Char('?'), KeyCode::Char('6')]);
    assert_eq!(a.key(KeyCode::Enter), Some(Do::Remember));
    press(&mut a, &[KeyCode::Down, KeyCode::Enter]);
    assert_eq!((a.last().limits.vram_pct, a.last().limits.ram_pct), (Some(80), Some(90)));
    check("more-limits", &a);
    let next = App::new(PLAIN, Page::Main, a.last(), ".".into());
    assert_eq!(next.limits, a.limits, "remembered");
    press(&mut a, &[KeyCode::Enter; 5]);
    assert_eq!(a.limits.ram_pct, None, "and round again");
}

#[test]
fn setup_pages() {
    let field = |s: &str| Field(s.into());
    check("invite", &app(Page::Invite { typed: field(""), wrong: None, later: false }));
    let wrong = Some("the invite is damaged; copy it again".into());
    check("invite-wrong", &app(Page::Invite { typed: field(""), wrong, later: false }));
    let (first, second) = (field("correct horse battery"), field("correct horse"));
    let mut a = app(Page::Choose { first, second, repeat: true, wrong: None, why: Why::Joining });
    a.welcome = "You are alice on home. ".into();
    check("choose", &a);
    check("password", &app(Page::Password { typed: field("1234567"), wrong: None, later: false }));
    let wrong = Some("That is not the password. Try again.".into());
    check("password-wrong", &app(Page::Password { typed: field(""), wrong, later: false }));
    let mut a = app(Page::Ask(Ask {
        title: "The sandbox needs bubblewrap, which is not installed.".into(),
        text: vec!["It installs the small program \"bubblewrap\" from your system's own packages. Installing programs needs your administrator password.".into()],
        command: Some("sudo apt-get update && sudo apt-get install -y bubblewrap".into()),
        yes: "Run this command now".into(),
        no: "Not now".into(),
        at_yes: true,
        then: Do::Fix,
    }));
    a.steps = vec!["Connected as alice".into()];
    check("repair", &a);
    a.steps.push("The sandbox works".into());
    a.page = busy("Downloading Claude Code", "spr keeps this copy to itself.", 12, Some((143, 315)));
    check("download", &a);
}

#[test]
fn other_pages() {
    check("more", &app(Page::More { at: 0 }));
    check("keys", &app(Page::Keys));
    check("waking", &app(busy("Waking attic", "A PC usually needs one to three minutes to start.", 72, None)));
    let found = ["/srv/projects/api", "/srv/projects/shop", "/srv/projects/website"].map(String::from).into();
    check("folder", &app(Page::Folder { typed: Field("/srv/projects/".into()), found, at: 1 }));
    let text = vec!["cannot reach gaming-pc: no answer".into()];
    check("failed", &app(Page::Tell { good: false, title: "Claude Code could not be started".into(), text }));
}

fn chats() -> Vec<Found> {
    let chat = |id: &str, tool, title: &str, folder: &str, hours: i64, bytes| {
        Found {
        tool,
        place: Place::Sandbox,
        chat: Chat::one(id).unwrap(),
        title: title.into(),
        folder: folder.into(),
        branch: if tool == Tool::Opencode { String::new() } else { "main".into() },
        when: 1_000_000 - hours * 3600,
        bytes,
        talk: vec![
            (true, "The login page shows an error after the password was changed. Can you find out why?".into()),
            (false, "The session cookie keeps the old key. I changed `renew()` so that it makes a new one, and added a test for it. All 48 tests pass.".into()),
            (true, "Great, now write the release notes".into()),
            (false, "They are in CHANGELOG.md, under 2.4.".into()),
        ],
    }
    };
    let mut all = vec![
        chat("1a", Tool::Claude, "Repair the login after a password change", "/home/alice/code/website", 2, 1_340_000),
        chat("2b", Tool::Codex, "Add a dark theme to the settings page", "/home/alice/code/website", 26, 220_000),
        chat("ses_3", Tool::Opencode, "Why is the import so slow?", "/home/alice/code/importer", 75, 64_000),
        chat("4d", Tool::Claude, "Plan the move to the new database", "/home/alice/code/importer", 900, 3_900_000),
    ];
    all[3].place = Place::Separate;
    all
}

#[test]
fn looking_through_the_chats() {
    let mut a = app(Page::Main);
    assert_eq!(press(&mut a, &[KeyCode::Up, KeyCode::Enter]), Some(Do::Start));
    assert_eq!(a.row, Row::Start, "the last row");
    assert_eq!(press(&mut a, &[KeyCode::Up, KeyCode::Enter]), Some(Do::Start), "New starts");
    assert_eq!(press(&mut a, &[KeyCode::Right]), None, "Resume");
    assert_eq!(a.options().chat, Chat::Last, "the last one, until one is chosen");
    assert_eq!(press(&mut a, &[KeyCode::Enter]), Some(Do::ReadChats));
    assert_eq!(a.row, Row::Chat);
    (a.chats, a.now) = (chats(), 1_000_000);
    let list = || Page::Chats { typed: Field::default(), at: 0, here: false, preview: false };
    a.page = list();
    check("chats", &a);
    press(&mut a, &[KeyCode::Right]);
    check("chats-preview", &a);
    press(&mut a, &[KeyCode::Left]);
    "importer slow".chars().for_each(|c| drop(a.key(KeyCode::Char(c))));
    check("chats-search", &a);
    press(&mut a, &[KeyCode::Enter]);
    assert!(text(&a, 80, 24).contains("not there any more"), "its folder does not exist");
    press(&mut a, &[KeyCode::Esc]);
    a.toggle_here();
    assert_eq!(a.fitting("", true).len(), 2);

    // Picking one takes over all it was made with.
    let dir = fleet_common::files::temp_dir(&std::env::temp_dir(), "spr-test-").unwrap();
    a.chats.iter_mut().for_each(|c| c.folder = dir.clone());
    a.page = list();
    press(&mut a, &[KeyCode::Down, KeyCode::Enter]);
    assert_eq!((a.row, a.key(KeyCode::Enter)), (Row::Start, Some(Do::Start)), "one more Enter starts it");
    let o = a.options();
    assert_eq!((o.tool, o.mode, o.chat, &o.dir), (Tool::Codex, SAFE, Chat::one("2b").unwrap(), &dir));
    a.folder = "/home/alice/code/website".into();
    assert_eq!(a.options().chat, Chat::New, "it belongs to its folder");
    let mut picked = chats().remove(0);
    picked.folder = a.folder.clone();
    (a.tool, a.chat, a.row) = (Tool::Claude, Picked::One(Box::new(picked)), Row::Chat);
    check("main-chat", &a);
    press(&mut a, &[KeyCode::Left]);
    assert_eq!(a.options().chat, Chat::New);
    a.page = list();
    press(&mut a, &[KeyCode::Down, KeyCode::Down, KeyCode::Down, KeyCode::Enter]);
    assert_eq!(a.options().mode, Mode::Open { my_settings: false }, "it was made without a sandbox");
    std::fs::remove_dir(dir).unwrap();
    assert!(a.note.as_ref().is_some_and(|(_, n)| n.contains("goes on without it")), "it says so");
    (a.chats, a.note) = (vec![], None);
    a.page = list();
    check("chats-none", &a);
}

#[test]
fn quantization_and_context() {
    use fleet_common::api::Speed;
    let mut a = app(Page::Main);
    let form = |name: &str, quant: &str, size_gb, context: u64, speeds: &[(u64, u32, u32, i64)]| Model {
        name: name.into(),
        family: "qwen4".into(),
        quant: quant.into(),
        size_gb,
        tok_s: speeds.first().map_or(0, |s| s.1),
        context: context * 1024,
        title: "Qwen4 35B A3B".into(),
        maker: "Alibaba".into(),
        parameters: "35B".into(),
        about: "Quick all-round coding; small edits, questions, scripts.".into(),
        speeds: speeds
            .iter()
            .map(|&(c, tok_s, read_tok_s, vram_mib)| Speed { context: c * 1024, tok_s, read_tok_s, vram_mib })
            .collect(),
        ..Model::default()
    };
    let q3 = [(4, 160, 3000, 18_000), (64, 140, 2800, 19_000), (128, 110, 2500, 20_500), (256, 50, 1900, 23_900)];
    a.pcs.as_mut().unwrap()[0].models = vec![
        form("qwen4", "Q3_XXS", 17, 256, &q3),
        form("qwen4-q4", "Q4_XS", 21, 128, &[]),
        form("qwen4-q4-64k", "Q4_XS", 21, 64, &[]),
    ];
    a.row = Row::Context;
    assert_eq!(a.context_length(), 128 * 1024, "what is recommended");
    check("main-context", &a);
    press(&mut a, &[KeyCode::Right]);
    check("main-context-more", &a);
    press(&mut a, &[KeyCode::Right]);
    assert_eq!((a.options().model.as_deref(), a.options().context), (Some("qwen4"), Some(256 * 1024)));
    press(&mut a, &[KeyCode::Right]);
    assert_eq!(a.context_length(), 256 * 1024, "there is no more");
    press(&mut a, &[KeyCode::Up, KeyCode::Right]);
    check("main-quant", &a);
    assert_eq!((a.options().model.as_deref(), a.options().context), (Some("qwen4-q4"), Some(128 * 1024)));
    press(&mut a, &[KeyCode::Down, KeyCode::Left, KeyCode::Left]);
    assert_eq!((a.options().model.as_deref(), a.options().context), (Some("qwen4-q4-64k"), Some(64 * 1024)));
    let next = App::new(PLAIN, Page::Main, a.last(), ".".into());
    assert_eq!((next.quant.as_str(), next.context), ("Q4_XS", Some(64 * 1024)));
    press(&mut a, &[KeyCode::Up, KeyCode::Up, KeyCode::Enter]);
    check("models-quants", &a);
}

#[test]
fn a_small_window_says_so() {
    assert!(text(&app(Page::Main), 60, 20).contains("60 by 20"));
    text(&app(Page::Main), 10, 2);
}

#[test]
fn plain_terminals_get_plain_characters() {
    let mut a = app(Page::Main);
    a.look.unicode = false;
    assert!(text(&a, 80, 24).is_ascii(), "{}", text(&a, 80, 24));
}

#[test]
fn secrets_are_never_shown() {
    for mut page in [
        Page::Invite { typed: Field::default(), wrong: None, later: false },
        choose_page(Why::Starting),
        Page::Password { typed: Field::default(), wrong: None, later: true },
    ] {
        let mut a = app(Page::Main);
        std::mem::swap(&mut a.page, &mut page);
        a.paste("sesame-sesame");
        "open".chars().for_each(|c| drop(a.key(KeyCode::Char(c))));
        let shown = text(&a, 80, 24);
        assert!(!shown.contains("sesame") && !shown.contains("sesameopen"), "{shown}");
    }
}

// --- what the keys do ---

fn press(a: &mut App, keys: &[KeyCode]) -> Option<Do> {
    keys.iter().map(|k| a.key(*k)).last().flatten()
}

#[test]
fn password_then_enter_starts_in_the_sandbox() {
    let mut a = app(Page::Password { typed: Field::default(), wrong: None, later: false });
    a.paste("pass");
    assert_eq!(press(&mut a, &[KeyCode::Enter]), Some(Do::Open("pass".into())));
    a.page = Page::Main;
    assert_eq!(press(&mut a, &[KeyCode::Enter]), Some(Do::Start));
    let o = a.options();
    assert_eq!((o.mode, o.pc.as_deref(), o.tool), (SAFE, Some("gaming-pc"), Tool::Claude));
    assert!(o.extra.is_empty());
}

const SAFE: Mode = Mode::Sandbox { read_only: false, internet: false };

/// Up and down only move; left and right only change.
#[test]
fn choices_end_up_in_the_options() {
    use KeyCode::*;
    let mut a = app(Page::Main);
    press(&mut a, &[Down, Down, Down, Down, Down, Up, Up, Up, Up, Up]);
    assert_eq!((a.pc.as_str(), a.row, a.options().mode), ("gaming-pc", Row::Pc, SAFE), "moving changes nothing");
    press(&mut a, &[Right, Down, Down, Right, Down, Down, Down, Right, Down, Right, Down, Down, Down]);
    let o = a.options();
    assert_eq!(o.pc.as_deref(), Some("office-pc"));
    assert_eq!((o.tool, o.mode), (Tool::Opencode, Mode::Open { my_settings: true }));
    assert_eq!(o.chat, Chat::New);
    press(&mut a, &[Down]);
    assert_eq!(a.row, Row::Pc, "and round again");
    press(&mut a, &[Left, Left]);
    assert_eq!(a.pc, "old-laptop");
    // A missing sandbox is not among what is remembered.
    let next = App::new(PLAIN, Page::Main, a.last(), ".".into());
    assert_eq!((next.pc.as_str(), next.tool, next.options().mode), ("old-laptop", Tool::Opencode, SAFE));
}

#[test]
fn what_the_sandbox_lets_through() {
    let mut a = app(Page::Main);
    a.row = Row::Edits;
    press(&mut a, &[KeyCode::Right, KeyCode::Down, KeyCode::Right]);
    assert_eq!(a.options().mode, Mode::Sandbox { read_only: true, internet: true });
    assert!(!a.approval_choices().contains(&crate::agent::Approval::Edits));
    let next = App::new(PLAIN, Page::Main, a.last(), ".".into());
    assert_eq!(next.options().mode, SAFE, "always the start");
    // Without a sandbox there is nothing to choose there.
    a.key(KeyCode::Char('s'));
    assert!(!a.rows().contains(&Row::Edits) && !a.rows().contains(&Row::Internet));
}

/// The third choice for edits, with its list of files and folders.
#[test]
fn selecting_what_can_be_changed() {
    use KeyCode::{Char, Enter, Esc, Left, Right};
    let dir = fleet_common::files::temp_dir(&std::env::temp_dir(), "spr-test-").unwrap();
    let project = dir.join("website");
    for d in [".git", "docs", "src/pages/admin", "src/styles"] {
        std::fs::create_dir_all(project.join(d)).unwrap();
    }
    for f in ["README.md", "package.json", "src/main.ts", "src/pages/index.ts"] {
        std::fs::write(project.join(f), "").unwrap();
    }
    let mut a = app(Page::Main);
    a.set_folder(project.clone());
    a.row = Row::Edits;
    press(&mut a, &[Right, Right]);
    assert_eq!(
        (a.edits, a.options().mode, a.options().editable),
        (Edits::Selected, Mode::Sandbox { read_only: true, internet: false }, None),
        "nothing is selected yet"
    );
    press(&mut a, &[Enter]);
    let find = |a: &mut App, name: &str| {
        let Page::Paths { found, at, .. } = &mut a.page else { panic!("not the list") };
        *at = found.iter().position(|e| e.name == name).unwrap() + 1;
    };
    find(&mut a, "src");
    press(&mut a, &[Char(' '), Right]);
    assert!(matches!(&a.page, Page::Paths { dir, at: 0, .. } if dir == "src"));
    assert_eq!(text(&a, 80, 24).matches("can be changed").count(), 4, "all in it came along: {}", text(&a, 80, 24));
    find(&mut a, "pages");
    press(&mut a, &[Char(' '), Right]);
    find(&mut a, "index.ts");
    press(&mut a, &[Char(' '), Left]);
    let mut shown = a;
    shown.folder = project.clone();
    check("paths", &shown);
    let mut a = shown;
    press(&mut a, &[Left]);
    assert!(
        matches!(&a.page, Page::Paths { dir, at, found } if dir.is_empty() && found[at - 1].name == "src"),
        "back where it came from"
    );
    check("paths-top", &a);
    assert_eq!(a.key(Enter), Some(Do::Remember));
    let o = a.options();
    assert_eq!(o.mode, SAFE);
    assert_eq!(o.editable.unwrap().words(9), "src, src/pages/index.ts; but not src/pages");
    assert!(text(&a, 80, 24).contains("src, src/pages/index.ts; but not src/pages"));

    // It belongs to its folder, and is proposed there again.
    a.set_folder(dir.clone());
    assert_eq!((a.edits, a.options().editable), (Edits::Folder, None));
    let mut next = App::new(PLAIN, Page::Main, a.last(), dir.clone());
    next.selections = a.selections.clone();
    next.set_folder(project.clone());
    assert!(next.edits == Edits::Selected && next.options().editable.is_some());
    // Until something else was chosen; what was selected is still there then.
    next.row = Row::Edits;
    press(&mut next, &[Right]);
    assert_eq!((next.edits, next.options().editable), (Edits::Folder, None));
    next.set_folder(dir.clone());
    next.set_folder(project.clone());
    assert_eq!(next.edits, Edits::Folder);
    press(&mut next, &[Left]);
    assert!(next.options().editable.is_some());
    // All of it is the same as the first choice.
    press(&mut next, &[Enter, Char(' '), Esc]);
    assert_eq!((next.options().mode, next.options().editable), (SAFE, None));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The pictures in the guide, as web pages: `SPR_PICTURES=FOLDER cargo test -p spr pictures`.
#[test]
fn pictures() {
    let Some(dir) = std::env::var_os("SPR_PICTURES").map(PathBuf::from) else { return };
    let draw_to = |name: &str, a: &App, columns: usize, rows: usize| {
        let mut html = "<meta charset=utf-8><style>body{margin:0;background:#1e1e1e;color:#d8d8d8}\
            i{display:inline-block;width:1ch;font-style:normal;text-align:center}pre{margin:0;padding:14px 10px;display:inline-block;font:16px/20px 'JetBrains Mono','DejaVu Sans Mono',monospace}</style><pre>"
            .to_string();
        for line in draw(a, columns, rows) {
            for (style, text) in line {
                let (colour, weight) = match style {
                    Plain => ("#d8d8d8", 400),
                    Bold => ("#fff", 700),
                    Dim => ("#9a9a9a", 400),
                    Accent => ("#66c2b4", 400),
                    AccentBold | Pill => ("#66c2b4", 700),
                    Good => ("#7ebe7e", 400),
                    Warn => ("#e6b052", 400),
                    WarnBold | PillWarn => ("#e6b052", 700),
                    Bad => ("#e87a6e", 400),
                    PillEdge => ("#3e4444", 400),
                    PillQuiet => ("#e4e4e4", 400),
                };
                let look = match style {
                    Pill | PillWarn => format!("background:{colour};color:#1e1e1e"),
                    PillQuiet => format!("background:#3e4444;color:{colour}"),
                    _ => format!("color:{colour}"),
                };
                let text = text.replace('&', "&amp;").replace('<', "&lt;").replace(VERSION, "0.4.0");
                // Each in a cell of the same width, as in a terminal.
                let cell = |c: char| if c.is_ascii() { c.to_string() } else { format!("<i>{c}</i>") };
                let text: String = text.chars().map(cell).collect();
                html += &format!("<span style=\"{look};font-weight:{weight}\">{text}</span>");
            }
            html += "\n";
        }
        std::fs::write(dir.join(format!("{name}.html")), html).unwrap();
    };
    use fleet_common::api::{Loaded, Speed};
    let mut a = app(Page::Main);
    let there = &mut a.pcs.as_mut().unwrap()[0];
    let speeds =
        [(4, 600, 30_000, 12_000), (64, 590, 30_000, 12_600), (128, 560, 29_000, 13_400), (256, 400, 27_000, 15_000)];
    let m = |name: &str, title: &str, maker: &str, quant: &str, size_gb, tok_s, vram: i64, ram: i64| Model {
        name: name.into(),
        title: title.into(),
        maker: maker.into(),
        quant: quant.into(),
        size_gb,
        tok_s,
        context: 256 * 1024,
        vram_mib: vram * 1024,
        ram_mib: ram * 1024,
        about: "Fast all-round coding: edits, questions, scripts, reviews.".into(),
        speeds: speeds
            .iter()
            .map(|&(c, tok_s, read_tok_s, vram_mib)| Speed { context: c * 1024, tok_s, read_tok_s, vram_mib })
            .collect(),
        ..Model::default()
    };
    there.models = vec![
        m("qwen4", "Qwen4 35B A3B", "Alibaba", "NVFP4", 34, 600, 10, 11),
        m("deepseek", "DeepSeek V4.1 Flash", "DeepSeek", "IQ1_M", 260, 37, 20, 63),
    ];
    there.loaded = vec![Loaded { name: "qwen4".into(), vram_mib: 10 * 1024, ram_mib: 11 * 1024, running: 0 }];
    a.limits.vram_pct = Some(90);
    draw_to("main", &a, 140, 38);
    draw_to("main-small", &a, 80, 24);
    a.row = Row::Model;
    a.take_kind_named("deepseek");
    draw_to("main-tall", &a, 92, 46);
    draw_to("main-wide-model", &a, 140, 38);
    a.take_kind_named("qwen4");
    a.row = Row::Pc;
    a.row = Row::Context;
    draw_to("context", &a, 80, 24);
    a.tool = Tool::Pi;
    a.ask_after_session(Tool::Pi, "gaming-pc".into(), "qwen4".into());
    draw_to("after", &a, 92, 46);
    a.key(KeyCode::Left);
    draw_to("after-unload", &a, 140, 38);
    a.end_after();
    a.start_unloading("gaming-pc", "qwen4".into());
    draw_to("unloading", &a, 92, 46);
    a.unloading = None;
    a.pcs.as_mut().unwrap()[0].state = State::Ready;
    a.row = Row::Setup;
    a.key(KeyCode::Right);
    draw_to("setup", &a, 92, 46);
    a.tool = Tool::Claude;
    a.row = Row::Pc;
    a.key(KeyCode::Char('s'));
    draw_to("no-sandbox", &a, 80, 24);
    a.key(KeyCode::Char('s'));
    (a.row, a.edits) = (Row::Edits, Edits::Selected);
    draw_to("edits-row", &a, 92, 46);
    let folder = |name: &str| Entry { name: name.into(), folder: true, fixed: false };
    let file = |name: &str| Entry { name: name.into(), folder: false, fixed: false };
    let paths = &mut a.selections.entry(a.folder.clone()).or_default().paths;
    ["src", "src/generated", "README.md"].iter().for_each(|p| paths.toggle(p));
    let found =
        vec![folder(".git"), folder("docs"), folder("src"), folder("tests"), file("package.json"), file("README.md")];
    a.page = Page::Paths { dir: String::new(), found, at: 3 };
    draw_to("edits", &a, 80, 24);
}

#[test]
fn the_main_page_fits_every_window() {
    let mut a = app(Page::Main);
    // All rows there can be: two quantizations, setups, and the question after a session.
    let m = |quant: &str| Model {
        name: format!("qwen4-{quant}"),
        family: "qwen4".into(),
        quant: quant.into(),
        ..Model::default()
    };
    a.pcs.as_mut().unwrap()[0].models = vec![m("Q4"), m("Q8")];
    a.pcs.as_mut().unwrap()[0].models.iter_mut().for_each(|m| m.context = 262_144);
    a.tool = Tool::Pi;
    a.ask_after_session(Tool::Pi, "gaming-pc".into(), "qwen4".into());
    for (columns, rows) in [(80, 24), (81, 25), (100, 24), (100, 30), (117, 60), (118, 24), (130, 30), (200, 60)] {
        for row in a.rows() {
            a.row = row;
            let shown = text(&a, columns, rows);
            assert!(shown.trim_end().lines().last().unwrap().contains("quit"), "{columns}x{rows} {row:?}: {shown}");
            // The boxes are closed on the right, all at the same place.
            let ends: Vec<usize> = shown.lines().filter(|l| l.ends_with(['│', '╮', '╯'])).map(width).collect();
            assert!(ends.len() >= 4 && ends.iter().all(|e| *e == ends[0]), "{shown}");
        }
    }
}

#[test]
fn a_pc_that_cannot_be_used_does_not_start() {
    let mut a = app(Page::Main);
    for (name, says) in [("studio", "needed by its owner right now"), ("old-laptop", "cannot be reached")] {
        a.pc = name.into();
        assert_eq!(a.key(KeyCode::Enter), None);
        assert!(text(&a, 80, 24).contains(says));
    }
    a.pc = "attic".into();
    assert_eq!(a.key(KeyCode::Enter), Some(Do::Start), "it is woken first");
    a.set_pcs(vec![], None);
    assert_eq!(a.key(KeyCode::Enter), None);
}

#[test]
fn updates_keep_the_choice() {
    let mut a = app(Page::Main);
    a.pc = "attic".into();
    a.set_pcs(vec![pc("gaming-pc", State::Ready, 1), pc("attic", State::Waking, 0)], None);
    assert_eq!(a.pc, "attic");
    a.set_pcs(vec![pc("gaming-pc", State::Ready, 1)], None);
    assert_eq!(a.pc, "gaming-pc");
}

#[test]
fn how_much_it_asks() {
    use crate::agent::Approval::*;
    let mut a = app(Page::Main);
    assert_eq!(a.approval(), Bypass);
    press(&mut a, &[KeyCode::Char('a'), KeyCode::Left, KeyCode::Left]);
    assert_eq!(a.approval(), Auto);
    check("main-approval", &a);
    let next = App::new(PLAIN, Page::Main, a.last(), ".".into());
    assert_eq!(next.approval(), Auto, "remembered for the sandbox");
    // Without one it asks until told otherwise, each time.
    a.key(KeyCode::Char('s'));
    assert_eq!(a.approval(), Manual);
    press(&mut a, &[KeyCode::Char('a'), KeyCode::Left, KeyCode::Left]);
    assert_eq!(a.approval(), Bypass);
    check("main-no-sandbox-bypass", &a);
    let mut next = App::new(PLAIN, Page::Main, a.last(), ".".into());
    next.open = true;
    assert_eq!(next.approval(), Manual);
    // What a tool does not have is not offered.
    next.open = false;
    next.approvals[0] = Some(Plan);
    next.tool = Tool::Opencode;
    assert_eq!((next.approval(), next.approval_choices()), (Bypass, &[Manual, Bypass][..]));
    next.open = true;
    next.my_settings = true;
    assert_eq!(next.approval(), Own);
}

#[test]
fn how_long_the_model_stays() {
    let mut a = app(Page::Main);
    assert_eq!(a.more_items().len(), if cfg!(unix) { 9 } else { 8 });
    assert!(a.ask_after, "asked after each session, at first");
    a.key(KeyCode::Char('?'));
    assert_eq!(a.key(KeyCode::Char('5')), Some(Do::Remember));
    assert_eq!((a.last().ask_after, a.last().keep_minutes), (Some(false), Some(0)), "unloaded at once");
    press(&mut a, &[KeyCode::Enter, KeyCode::Enter]);
    assert_eq!(a.keep_minutes, 15);
    check("more-keep", &a);
    press(&mut a, &[KeyCode::Enter; 4]);
    assert!(a.ask_after && a.keep_minutes == 5, "and asking again");
    // Unloading is offered where something is loaded.
    a.page = Page::Main;
    assert_eq!(a.key(KeyCode::Char('u')), None);
    a.pcs.as_mut().unwrap()[0].loaded = vec![fleet_common::api::Loaded { name: "qwen4".into(), ..Default::default() }];
    assert_eq!(a.key(KeyCode::Char('u')), Some(Do::Unload));
    assert!(text(&a, 80, 24).contains("u unload"));
    // The list of chats opens with Enter, as the other lists do.
    (a.row, a.chat) = (Row::Chat, Picked::Last);
    assert_eq!(a.key(KeyCode::Enter), Some(Do::ReadChats));
    press(&mut a, &[KeyCode::Esc, KeyCode::Left]);
    assert_eq!(a.options().chat, Chat::New);
}

/// The question after a session is part of the menu.
#[test]
fn what_becomes_of_the_model() {
    let mut a = app(Page::Main);
    let loaded = || vec![fleet_common::api::Loaded { name: "qwen4".into(), ..Default::default() }];
    a.pcs.as_mut().unwrap()[0].loaded = loaded();
    a.ask_after_session(Tool::Pi, "gaming-pc".into(), "qwen4".into());
    assert_eq!((a.row, a.after.as_ref().unwrap().minutes), (Row::After, 5));
    check("main-after", &a);
    press(&mut a, &[KeyCode::Right, KeyCode::Right]);
    assert_eq!(a.after.as_ref().unwrap().minutes, 30);
    // Both ways are there to see in the smallest window, whatever time is usual.
    for usual in [1, 5, 30, 120, 480, 720] {
        a.keep_minutes = usual;
        a.ask_after_session(Tool::Pi, "gaming-pc".into(), "qwen4".into());
        let shown = text(&a, 80, 24);
        assert!(shown.contains("Unload now") && shown.contains("Keep ") && !shown.contains(" of 6"), "{shown}");
    }
    a.keep_minutes = 5;
    a.ask_after_session(Tool::Pi, "gaming-pc".into(), "qwen4".into());
    press(&mut a, &[KeyCode::Left; 9]);
    check("main-after-unload", &a);
    let Some(Do::Keep(after)) = a.key(KeyCode::Enter) else { panic!("not answered") };
    assert_eq!((after.pc.as_str(), after.minutes, a.row), ("gaming-pc", 0, Row::Start));
    assert!(!a.rows().contains(&Row::After));
    // It shows as unloading until the PC says that it has.
    a.start_unloading("gaming-pc", "qwen4".into());
    a.row = Row::Pc;
    check("main-unloading", &a);
    assert_eq!(a.key(KeyCode::Char('u')), None, "it is on its way");
    let there = |state, loaded| {
        let mut there = pc("gaming-pc", state, 14);
        there.loaded = loaded;
        vec![there]
    };
    a.set_pcs(there(State::Ready, loaded()), None);
    assert_eq!(a.chosen().unwrap().state, State::Unloading, "an old report");
    a.set_pcs(there(State::On, vec![]), None);
    assert!(a.unloading.is_none() && a.note.as_ref().unwrap().1.contains("qwen4 is unloaded on gaming-pc"));
    // One that never says so is not waited for.
    a.start_unloading("gaming-pc", "qwen4".into());
    a.clock += Duration::from_secs(60);
    a.set_pcs(there(State::Ready, loaded()), None);
    assert_eq!(a.chosen().unwrap().state, State::Ready);
    // Esc leaves it as it was proposed, and does not end the menu.
    a.ask_after_session(Tool::Pi, "gaming-pc".into(), "qwen4".into());
    assert_eq!((a.key(KeyCode::Esc), a.after.is_none()), (None, true));
}

#[test]
fn setups_and_tools_that_go_online() {
    let mut a = app(Page::Main);
    assert!(!a.rows().contains(&Row::Setup), "Claude Code has only one");
    a.tool = Tool::Pi;
    (a.row, a.internet) = (Row::Setup, false);
    a.key(KeyCode::Right);
    check("main-setup", &a);
    assert_eq!(a.options().setup, "codemode");
    let next = App::new(PLAIN, Page::Main, a.last(), ".".into());
    assert_eq!(next.options().setup, "codemode", "remembered");
    // pi may go online at once, and in the sandbox that is for its commands too.
    press(&mut a, &[KeyCode::Down, KeyCode::Right]);
    assert!(a.options().online && a.options().mode == Mode::Sandbox { read_only: false, internet: true });
    check("main-online", &a);
    let next = App::new(PLAIN, Page::Main, a.last(), ".".into());
    assert!(!next.options().online, "not remembered");
    // For Claude Code it is not on because it is for pi, and there is a warning first.
    a.tool = Tool::Claude;
    assert!(!a.options().online && a.options().setup.is_empty());
    a.key(KeyCode::Right);
    check("online-warning", &a);
    press(&mut a, &[KeyCode::Enter]);
    assert!(!a.options().online, "no is the first answer");
    a.key(KeyCode::Right);
    assert_eq!(a.key(KeyCode::Char('1')), Some(Do::Online));
    (a.page, a.row) = (Page::Main, Row::Online);
    a.set_online(true);
    check("main-online-warned", &a);
    // Without internet there is nothing to allow.
    a.row = Row::Internet;
    a.key(KeyCode::Right);
    assert!(!a.options().online);
    // Without the sandbox it is a choice of its own; with one's own settings, they decide.
    a.open = true;
    a.set_online(true);
    assert!(a.options().online && !a.internet);
    a.my_settings = true;
    assert!(!a.options().online && !a.rows().contains(&Row::Online));
}

#[test]
fn servers_and_computers() {
    use KeyCode::Char;
    let mut a = app(Page::Main);
    press(&mut a, &[Char('?'), Char('1')]);
    a.servers.push(login("friend"));
    check("servers", &a);
    assert_eq!(press(&mut a, &[KeyCode::Down, Char('a')]), Some(Do::AddComputer(1)));
    press(&mut a, &[Char('x')]);
    assert!(text(&a, 80, 24).contains("Leave friend?"));
    assert_eq!(a.key(KeyCode::Enter), None, "staying is proposed");
    a.page = Page::Servers { at: 0 };
    press(&mut a, &[Char('x')]);
    assert_eq!(a.key(Char('1')), Some(Do::Leave(0)));

    let ca = format!("sha256:{}", "ab".repeat(32));
    let (server, code) = ("https://100.64.0.10:9443".into(), "c".repeat(24));
    let invite = Invite { server, name: "home".into(), user: "alice".into(), ca, code };
    a.page = Page::Code { invite: invite.clone(), until: a.clock + Duration::from_secs(572), copied: false };
    check("add-computer", &a);
    // What is on the screen, in two lines, can be copied and pasted as it is.
    let shown = text(&a, 80, 24);
    let start = shown.find("spr-").unwrap();
    assert_eq!(shown[start..shown.find("Good for").unwrap() - 4].parse::<Invite>().unwrap(), invite);
    assert_eq!(a.key(Char('c')), Some(Do::Copy(invite.to_string())));
}

#[test]
fn an_invite_can_be_used_later() {
    let mut a = app(Page::Main);
    press(&mut a, &[KeyCode::Char('?'), KeyCode::Enter, KeyCode::Char('i')]);
    a.paste("spr-x");
    assert_eq!(a.key(KeyCode::Enter), Some(Do::UseInvite("spr-x".into())));
    assert_eq!(a.key(KeyCode::Esc), None);
    assert!(matches!(a.page, Page::Main));
    assert!(!text(&a, 80, 24).contains("to use an invite"));
    // Until then the main page says so.
    a.servers.clear();
    a.pcs.as_mut().unwrap().truncate(1);
    check("main-not-joined", &a);
    a.key(KeyCode::Char('i'));
    assert!(matches!(a.page, Page::Invite { later: true, .. }));
}

#[test]
fn walking_through_folders() {
    use KeyCode::*;
    let top = fleet_common::files::temp_dir(&std::env::temp_dir().canonicalize().unwrap(), "spr-test-").unwrap();
    for d in ["a", "b/inner", "c"] {
        std::fs::create_dir_all(top.join(d)).unwrap();
    }
    let sep = std::path::MAIN_SEPARATOR;
    let mut a = app(Page::Main);
    a.folder = top.join("b");
    press(&mut a, &[Char('f')]);
    let typed = |a: &App| match &a.page {
        Page::Folder { typed, found, at } => {
            assert!(typed.0.ends_with(sep), "ready to go on typing: {}", typed.0);
            let selected = found.get(*at).cloned().unwrap_or_default();
            (expand(&typed.0).components().collect::<PathBuf>(), PathBuf::from(selected))
        }
        _ => panic!("another page"),
    };
    press(&mut a, &[Left]);
    let b = top.join("b");
    assert_eq!(typed(&a), (top.clone(), b.clone()), "up, and where it came from is selected");
    press(&mut a, &[Right, Left, Char('c')]);
    press(&mut a, &[Char('x'), Left]);
    assert_eq!(typed(&a).0, top, "a half typed name goes away first");
    press(&mut a, &[Down, Right, Enter]);
    assert_eq!(a.folder.components().collect::<PathBuf>(), b);

    // Above the home folder, and at the very top.
    let home = crate::config::home();
    a.folder = home.clone();
    press(&mut a, &[Char('f')]);
    assert_eq!(typed(&a).0, home);
    press(&mut a, &[Left]);
    assert_eq!(typed(&a).0, home.parent().unwrap());
    (0..20).for_each(|_| drop(a.key(Left)));
    let at_the_top = typed(&a).0;
    assert!(at_the_top.parent().is_none(), "{}", at_the_top.display());
    std::fs::remove_dir_all(top).unwrap();
}

#[test]
fn mistyped_passwords() {
    let mut a = app(choose_page(Why::Starting));
    a.paste("MY LONG PASSWORD");
    assert!(text(&a, 80, 24).contains("Is Caps Lock on?") && !text(&a, 80, 24).contains("LONG"));
    a.toggle_reveal();
    check("choose-capitals", &a);
    a.key(KeyCode::Char('x'));
    assert!(!text(&a, 80, 24).contains("Caps Lock"));
    a.key(KeyCode::Enter);
    assert!(!text(&a, 80, 24).contains("LONG"), "hidden again");
    a.page = Page::Invite { typed: Field("secret".into()), wrong: None, later: true };
    a.toggle_reveal();
    assert!(!a.reveal, "only for passwords");
}

#[test]
fn a_new_password_must_be_long_and_typed_twice() {
    use KeyCode::*;
    let mut a = app(choose_page(Why::Joining));
    a.paste("short");
    assert_eq!(press(&mut a, &[Enter, Enter]), None);
    a.paste(" but now long");
    press(&mut a, &[Enter]);
    a.paste("something else");
    assert_eq!(press(&mut a, &[Enter]), None);
    (0..20).for_each(|_| drop(a.key(Backspace)));
    a.paste("short but now long");
    assert_eq!(press(&mut a, &[Enter]), Some(Do::Open("short but now long".into())));
    assert_eq!(strength("aaaaaaaaaaaaaaaa").1, "easy to guess");
    assert!(strength("correct horse battery staple").0);
}
