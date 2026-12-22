//! The menu that opens with plain `spr`: choose a PC, a tool and a mode, and start.
//! It only builds the same options the command line does.
//!
//! - `app`: what it knows, and what each key does;
//! - `pages`: how each page looks;
//! - `paint`: the terminal;
//! - here: the loop, and the work that takes time.

mod app;
mod pages;
mod paint;

use crate::{
    account::{self, Account},
    chats::{self, Found},
    config, doctor, noca, pcs, run,
    sandbox::{self, Problem},
    server::{self, Server},
    setups,
    ssh::Ssh,
    tools::{self, Installed, Release},
    vault::WrongPassword,
};
use anyhow::{Result, anyhow};
use app::{App, Ask, Do, Field, Page, Picked, Why, choose};
use crossterm::event::{self, Event as TermEvent, KeyCode, KeyEventKind, KeyModifiers};
use fleet_common::{api::Invite, sign, unix_now};
use paint::Screen;
use pcs::{Pc, State};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::mpsc, task::AbortHandle};

/// How often the PCs are looked at.
const LOOK_EVERY: Duration = Duration::from_secs(6);

/// Work that has ended.
enum Event {
    Pcs(Vec<Pc>, Option<String>),
    Unlocked(Result<Account>),
    /// The account now has the new server.
    Joined(Result<Account>),
    Left(Result<Account>),
    NewInvite(Result<(Invite, i64)>),
    Changed(Result<()>),
    Sandbox(Option<Problem>),
    SandboxChecked(Result<bool>),
    Found(Result<Release>),
    Installed(Result<Installed>),
    Updated(Result<Vec<String>>),
    Woken(Result<Pc>),
    /// What became of the model on a PC, in words, and whether it is being unloaded.
    Kept(Result<(String, bool)>),
    Chats(Result<Vec<Found>>),
    /// The terminal is gone, or the system shuts down.
    #[cfg_attr(windows, allow(dead_code))]
    End,
}

/// What the user is waiting for, through all the steps it takes.
#[derive(Clone, Copy, PartialEq)]
enum Goal {
    None,
    Setup,
    Start,
    CheckSandbox,
    ReadChats,
}

struct Menu {
    app: App,
    tell: mpsc::UnboundedSender<Event>,
    account: Option<Arc<Account>>,
    /// To use as soon as the password is there.
    invite: Option<Invite>,
    release: Option<Arc<Release>>,
    fix: Option<sandbox::Fix>,
    goal: Goal,
    sandbox_ready: bool,
    job: Option<AbortHandle>,
    watch: Option<AbortHandle>,
}

/// What ends the loop.
enum Then {
    Start,
    Noca,
    Fix,
    Quit(i32),
}

pub async fn menu() -> Result<i32> {
    let (direct, logins) = (config::direct()?, config::logins()?);
    let first = match (logins.is_empty(), direct.pcs.is_empty(), account::exists()) {
        (false, _, true) => Page::Password { typed: Field::default(), wrong: None, later: false },
        // Nothing needs the password yet.
        (true, false, _) => Page::Main,
        (_, _, exists) => {
            let wrong =
                (!logins.is_empty() && !exists).then(|| "This computer's keys are gone. Use a new invite.".into());
            Page::Invite { typed: Field::default(), wrong, later: false }
        }
    };
    let (tell, mut events) = mpsc::unbounded_channel();
    end_when_asked(&tell);
    let mut screen = Screen::open(None)?;
    let look = screen.look();
    let mut app = App::new(look, first, config::last(), std::env::current_dir()?);
    app.servers = if account::exists() { logins } else { vec![] };
    app.selections = config::selections();
    app.set_folder(app.folder.clone()); // with what was chosen for it
    if let Err(e) = setups::of(app.tool) {
        app.note = Some((false, format!("Your own setups cannot be used: {e:#}")));
    }
    let mut menu = Menu {
        app,
        tell,
        account: None,
        invite: None,
        release: None,
        fix: None,
        goal: Goal::None,
        sandbox_ready: false,
        job: None,
        watch: None,
    };
    if matches!(menu.app.page, Page::Main) {
        menu.watch_pcs();
    }
    loop {
        let then = menu.until_done(&mut screen, &mut events).await?;
        drop(screen); // gives the terminal back
        if let Some(watch) = menu.watch.take() {
            watch.abort();
        }
        match then {
            Then::Quit(code) => return Ok(code),
            Then::Fix => menu.run_fix(),
            Then::Start => menu.run_tool().await,
            Then::Noca => menu.run_noca().await,
        }
        screen = Screen::open(Some(look))?;
        menu.watch_pcs();
    }
}

fn end_when_asked(tell: &mpsc::UnboundedSender<Event>) {
    #[cfg(unix)]
    for kind in [tokio::signal::unix::SignalKind::terminate(), tokio::signal::unix::SignalKind::hangup()] {
        let tell = tell.clone();
        if let Ok(mut signal) = tokio::signal::unix::signal(kind) {
            tokio::spawn(async move {
                signal.recv().await;
                let _ = tell.send(Event::End);
            });
        }
    }
    let _ = tell;
}

impl Menu {
    async fn until_done(&mut self, screen: &mut Screen, events: &mut mpsc::UnboundedReceiver<Event>) -> Result<Then> {
        let (start, before) = (Instant::now(), self.app.clock);
        loop {
            self.app.clock = before + start.elapsed();
            while let Ok(event) = events.try_recv() {
                if let Some(then) = self.happened(event) {
                    return Ok(then);
                }
            }
            if let (Page::Busy(busy), Some(release)) = (&mut self.app.page, &self.release)
                && busy.progress.is_some()
            {
                busy.progress = Some((release.downloaded() / 1_000_000, release.megabytes()));
            }
            let (columns, rows) = crossterm::terminal::size()?;
            screen.show(pages::draw(&self.app, columns as usize, rows as usize))?;
            let wait = if matches!(self.app.page, Page::Busy(_)) { 80 } else { 160 };
            if !event::poll(Duration::from_millis(wait))? {
                continue;
            }
            let wanted = match event::read()? {
                TermEvent::Key(k) if k.kind == KeyEventKind::Release => None,
                TermEvent::Key(k) if k.modifiers.contains(KeyModifiers::CONTROL) => match k.code {
                    // Often pressed once too often to end the tool.
                    KeyCode::Char('c' | 'd') if self.app.after.is_some() => {
                        self.app.say(
                            false,
                            "Ctrl+C does not end this. Choose what becomes of the model, or press q to quit.",
                        );
                        self.app.row = app::Row::After;
                        None
                    }
                    KeyCode::Char('c' | 'd') => return Ok(Then::Quit(130)),
                    KeyCode::Char('r') => {
                        self.app.toggle_reveal();
                        None
                    }
                    KeyCode::Char('a') => {
                        self.app.toggle_here();
                        None
                    }
                    _ => None,
                },
                TermEvent::Key(k) => self.app.key(k.code),
                TermEvent::Paste(text) => {
                    self.app.paste(&text);
                    None
                }
                _ => None,
            };
            if let Some(then) = wanted.and_then(|w| self.do_it(w)) {
                return Ok(then);
            }
        }
    }

    /// Starts work whose result arrives as an event.
    fn work(&mut self, job: impl Future<Output = Event> + Send + 'static) {
        let tell = self.tell.clone();
        self.job = Some(
            tokio::spawn(async move {
                let _ = tell.send(job.await);
            })
            .abort_handle(),
        );
    }

    fn servers(&self) -> Vec<Arc<Server>> {
        self.account.as_ref().map_or(vec![], |a| a.servers.clone())
    }

    /// Asks for this computer's password, or for a new one.
    fn password_page(&mut self, why: Why) {
        self.app.page = match account::exists() {
            true => Page::Password { typed: Field::default(), wrong: None, later: true },
            false => choose(why),
        };
    }

    fn do_it(&mut self, what: Do) -> Option<Then> {
        match what {
            Do::Quit => return Some(Then::Quit(0)),
            Do::Fix => return Some(Then::Fix),
            Do::Remember => self.remember(),
            Do::Stop => {
                if let Some(job) = self.job.take() {
                    job.abort();
                }
                (self.goal, self.invite) = (Goal::None, None);
            }
            Do::UseInvite(typed) => {
                match typed.parse::<Invite>() {
                    Ok(invite) => {
                        self.app.welcome = format!("You are {} on {}. ", invite.user, invite.name);
                        self.invite = Some(invite);
                    }
                    Err(e) => {
                        let later = matches!(self.app.page, Page::Invite { later: true, .. });
                        self.app.page = Page::Invite { typed: Field::default(), wrong: Some(format!("{e:#}")), later };
                        return None;
                    }
                }
                match self.account {
                    Some(_) => self.join(),
                    None => self.password_page(Why::Joining),
                }
            }
            Do::Open(password) => {
                self.app.busy("Opening", "", false);
                self.work(async move {
                    // Slow on purpose, so not on the threads for everything else.
                    let opened = tokio::task::spawn_blocking(move || account::open(&password)).await;
                    Event::Unlocked(opened.unwrap_or_else(|e| Err(anyhow!(e))))
                });
            }
            Do::AddComputer(at) => {
                let server = self.servers().get(at)?.clone();
                self.app.busy("Making an invite", "", true);
                self.work(async move { Event::NewInvite(server.new_invite().await) });
            }
            Do::Leave(at) => {
                let (server, account) = (self.servers().get(at)?.clone(), self.account.clone()?);
                self.app.busy(format!("Leaving {}", server.login.name), "", false);
                self.work(async move {
                    let left = server.leave().await;
                    Event::Left(left.and_then(|()| account::open(&account.password)))
                });
            }
            Do::Copy(text) => {
                // The terminal's own way to the clipboard, which works over SSH too.
                print!("\x1b]52;c;{}\x07", sign::encode_standard(text.as_bytes()));
            }
            Do::ChangePassword(new) => {
                let account = self.account.clone()?;
                self.app.busy("Changing your password", "", false);
                self.work(async move {
                    let changed = tokio::task::spawn_blocking(move || account.vault.set_password(&new)).await;
                    Event::Changed(changed.unwrap_or_else(|e| Err(anyhow!(e))))
                });
            }
            Do::Online => {
                self.app.set_online(true);
                self.app.page = Page::Main;
            }
            Do::Start => {
                self.app.end_after();
                self.goal = Goal::Start;
                return self.next();
            }
            Do::Noca => {
                self.app.chosen()?;
                self.app.end_after();
                return Some(Then::Noca);
            }
            Do::ReadChats => {
                self.goal = Goal::ReadChats;
                return self.next();
            }
            Do::CheckSandbox => {
                (self.goal, self.sandbox_ready) = (Goal::CheckSandbox, false);
                return self.next();
            }
            Do::Install => {
                let release = self.release.clone()?;
                self.app.busy(format!("Downloading {}", self.app.tool.title()), "spr keeps this copy to itself.", true);
                if let Page::Busy(busy) = &mut self.app.page {
                    busy.progress = Some((0, release.megabytes()));
                }
                self.work(async move { Event::Installed(release.install().await) });
            }
            Do::Unload => {
                let pc = self.app.chosen()?.clone();
                self.app.end_after();
                self.keep(pc, "the model", 0);
            }
            Do::Keep(after) => {
                if after.minutes > 0 {
                    self.app.keep_minutes = after.minutes;
                    self.remember();
                }
                let pc = self.app.pcs.iter().flatten().find(|p| p.name == after.pc)?.clone();
                self.keep(pc, &after.model, after.minutes);
            }
            Do::Update => {
                self.app.busy("Looking for newer versions", "", true);
                self.work(async { Event::Updated(tools::update().await) });
            }
        }
        None
    }

    /// Tells a PC how long its model stays, beside whatever else goes on.
    fn keep(&mut self, pc: Pc, model: &str, minutes: u32) {
        let names = pc.loaded.iter().map(|l| l.name.clone()).collect::<Vec<_>>().join(", ");
        let names = if names.is_empty() { model.into() } else { names };
        if minutes == 0 {
            self.app.start_unloading(&pc.name, names.clone());
        }
        let tell = self.tell.clone();
        tokio::spawn(async move {
            let kept = tokio::time::timeout(Duration::from_secs(20), pcs::keep(&pc, &Ssh::default(), minutes)).await;
            let kept = kept.unwrap_or_else(|_| Err(anyhow!("{} did not answer", pc.name)));
            let _ = tell.send(Event::Kept(
                kept.map(|k| (pcs::kept_words(&pc.name, &names, minutes, &k), minutes == 0 && !k.others)),
            ));
        });
    }

    /// Uses the invite, with the password known.
    fn join(&mut self) {
        let (Some(account), Some(invite)) = (self.account.clone(), self.invite.take()) else { return };
        self.app.busy(format!("Joining {}", invite.name), "", false);
        self.work(async move {
            let joined = server::join(&account.vault, invite).await;
            Event::Joined(joined.and_then(|()| account::open(&account.password)))
        });
    }

    fn opened(&mut self, account: Account) {
        (self.app.servers, self.app.unlocked) = (account.servers.iter().map(|s| s.login.clone()).collect(), true);
        self.account = Some(Arc::new(account));
        self.app.page = Page::Main;
        if let Some(before) = self.watch.take() {
            before.abort(); // it does not know these servers
        }
        self.watch_pcs();
    }

    /// The next thing needed for what the user wants, or the thing itself.
    fn next(&mut self) -> Option<Then> {
        if self.goal == Goal::None {
            return None;
        }
        if self.goal == Goal::ReadChats {
            let Some(account) = self.account.clone() else {
                self.password_page(Why::Starting); // they are encrypted
                return None;
            };
            self.goal = Goal::None;
            let own = self.app.open && self.app.my_settings;
            self.app.busy("Reading your chats", "", true);
            self.work(async move {
                let found = tokio::task::spawn_blocking(move || chats::find(&account.vault, own)).await;
                Event::Chats(found.unwrap_or_else(|e| Err(anyhow!(e))))
            });
            return None;
        }
        let secure = !self.app.open || self.goal != Goal::Start;
        if secure && !self.sandbox_ready {
            self.app.busy("Checking what the sandbox needs", "", false);
            self.work(async { Event::Sandbox(tokio::task::spawn_blocking(sandbox::problem).await.unwrap_or(None)) });
            return None;
        }
        if self.goal == Goal::CheckSandbox {
            self.goal = Goal::None;
            return None;
        }
        if secure && self.account.is_none() {
            self.password_page(Why::Starting); // the chat will be kept encrypted
            return None;
        }
        // Windows keeps the tools for the sandbox inside WSL; the spr there sees to them.
        let in_wsl = cfg!(windows) && !self.app.open;
        let own = self.app.open && self.app.my_settings && self.app.tool.users_own().is_some();
        if !in_wsl && !own && self.app.tool.installed().is_none() {
            let tool = self.app.tool;
            self.app.busy(format!("Looking up {}", tool.title()), "", true);
            self.work(async move { Event::Found(tool.latest().await) });
            return None;
        }
        if self.goal == Goal::Setup {
            self.goal = Goal::None;
            self.app.steps.clear();
            self.app.say(true, "Everything is ready.");
            return None;
        }
        let pc = self.app.chosen()?.clone();
        if matches!(pc.state, State::Off | State::Waking) {
            let hint = "A PC usually needs one to three minutes to start.";
            self.app.busy(format!("Waking {}", pc.name), hint, true);
            self.work(async move { Event::Woken(pcs::wake(&pc, &Ssh::default()).await) });
            return None;
        }
        self.goal = Goal::None;
        Some(Then::Start)
    }

    fn happened(&mut self, event: Event) -> Option<Then> {
        match event {
            Event::End => return Some(Then::Quit(1)),
            Event::Pcs(pcs, trouble) => self.app.set_pcs(pcs, trouble.map(plain)),
            Event::Unlocked(Ok(account)) => {
                self.opened(account);
                if self.invite.is_some() {
                    self.join();
                    return None;
                }
                return self.next();
            }
            Event::Unlocked(Err(e)) => {
                let wrong = if e.is::<WrongPassword>() {
                    "That is not the password. Try again.".into()
                } else {
                    format!("{e:#}")
                };
                let later = self.invite.is_some() || self.goal != Goal::None;
                self.app.page = Page::Password { typed: Field::default(), wrong: Some(wrong), later };
            }
            Event::Joined(Ok(account)) => {
                self.opened(account);
                self.app.steps = vec![self.app.welcome.trim().trim_end_matches('.').into()];
                self.goal = Goal::Setup;
                return self.next();
            }
            Event::Joined(Err(e)) => {
                self.app.page = Page::Invite { typed: Field::default(), wrong: Some(format!("{e:#}")), later: true };
            }
            Event::Left(Ok(account)) => {
                self.opened(account);
                self.app.page = Page::Servers { at: 0 };
            }
            Event::Left(Err(e)) => self.failed("This server could not be left", e),
            Event::NewInvite(Ok((invite, minutes))) => {
                let until = self.app.clock + Duration::from_secs(minutes as u64 * 60);
                self.app.page = Page::Code { invite, until, copied: false };
            }
            Event::NewInvite(Err(e)) => self.failed("No invite could be made", e),
            Event::Changed(result) => match result {
                Ok(()) => {
                    let text = vec!["Use it the next time you open spr on this computer. Others keep theirs.".into()];
                    self.app.page = Page::Tell { good: true, title: "Your password is changed".into(), text };
                }
                Err(e) => self.failed("Your password was not changed", e),
            },
            Event::Sandbox(None) => {
                self.app.busy("Trying the known ways out of the sandbox", "", false);
                if cfg!(windows) {
                    return self.sandbox_is_good(); // the Linux side checks itself
                }
                self.work(async { Event::SandboxChecked(doctor::check(true).await) });
            }
            Event::Sandbox(Some(problem)) => {
                let Some(fix) = problem.fix else {
                    self.goal = Goal::None;
                    self.failed("The sandbox cannot be used on this computer", anyhow!(problem.what));
                    return None;
                };
                self.app.page = Page::Ask(Ask {
                    title: problem.what,
                    text: vec![fix.why.clone()],
                    command: Some(fix.command.clone()),
                    yes: "Run this command now".into(),
                    no: "Not now".into(),
                    at_yes: true,
                    then: Do::Fix,
                });
                self.fix = Some(fix);
            }
            Event::SandboxChecked(Ok(true)) => return self.sandbox_is_good(),
            Event::SandboxChecked(result) => {
                self.goal = Goal::None;
                let e = result.err().unwrap_or(anyhow!(
                    "Something got out. Run `spr doctor` to see what, and do not use the sandbox until it passes."
                ));
                self.failed("The sandbox does not hold on this computer", e);
            }
            Event::Found(Ok(release)) => {
                let tool = self.app.tool;
                self.app.page = Page::Ask(Ask {
                    title: format!("Download {} {}? ({} MB)", tool.title(), release.version, release.megabytes()),
                    text: vec![
                        format!(
                            "It is made by {} and comes from {}. Its checksum is verified.",
                            tool.maker(),
                            tool.source()
                        ),
                        "spr keeps its own copy. If you have one already, that one and its settings stay as they are."
                            .into(),
                    ],
                    command: None,
                    yes: "Download it".into(),
                    no: "Not now".into(),
                    at_yes: true,
                    then: Do::Install,
                });
                self.release = Some(Arc::new(release));
            }
            Event::Found(Err(e)) | Event::Installed(Err(e)) => {
                self.goal = Goal::None;
                self.failed(&format!("{} could not be downloaded", self.app.tool.title()), e);
            }
            Event::Installed(Ok(_)) => return self.next(),
            Event::Updated(Ok(text)) => {
                self.app.page = Page::Tell { good: true, title: "Your tools are up to date".into(), text };
            }
            Event::Updated(Err(e)) => self.failed("The tools could not be updated", e),
            Event::Chats(Ok(found)) => {
                (self.app.chats, self.app.now) = (found, unix_now());
                self.app.page = Page::Chats { typed: Field::default(), at: 0, here: false, preview: false };
            }
            Event::Chats(Err(e)) => self.failed("Your chats could not be read", e),
            Event::Kept(result) => {
                let unloading = matches!(result, Ok((_, true)));
                if !unloading {
                    self.app.unloading = None;
                    self.app.note = Some(match result {
                        Ok((words, _)) => (true, words),
                        Err(e) => (false, format!("{e:#}")),
                    });
                }
                if let Some(watch) = self.watch.take() {
                    watch.abort();
                }
                self.watch_pcs_soon(if unloading { 45 } else { 2 });
            }
            Event::Woken(Ok(pc)) => {
                if let Some(known) = self.app.pcs.iter_mut().flatten().find(|p| p.name == pc.name) {
                    *known = pc;
                }
                return self.next();
            }
            Event::Woken(Err(e)) => {
                self.goal = Goal::None;
                self.app.say(false, format!("{}. Choose another PC, or try again.", plain(format!("{e:#}"))));
            }
        }
        None
    }

    fn sandbox_is_good(&mut self) -> Option<Then> {
        self.sandbox_ready = true;
        if self.goal == Goal::Setup {
            self.app.steps.push("The sandbox works".into());
        }
        if self.goal == Goal::CheckSandbox {
            let text =
                vec!["Every way out that was tried is blocked. Only the model can be reached from inside.".into()];
            self.app.page = Page::Tell { good: true, title: "The sandbox holds".into(), text };
        }
        self.next()
    }

    fn failed(&mut self, title: &str, e: anyhow::Error) {
        self.app.page = Page::Tell { good: false, title: title.into(), text: vec![format!("{e:#}")] };
    }

    /// Looks at the PCs now and then, as long as the menu is there.
    fn watch_pcs(&mut self) {
        self.watch_pcs_soon(0);
    }

    /// The same, the first few times every second.
    fn watch_pcs_soon(&mut self, mut soon: u32) {
        if self.watch.is_some() {
            return;
        }
        let (tell, servers) = (self.tell.clone(), self.servers());
        let watch = tokio::spawn(async move {
            let direct = config::direct().unwrap_or_default();
            loop {
                let (pcs, trouble) = pcs::list(&servers, &direct, &Ssh::default()).await;
                if tell.send(Event::Pcs(pcs, trouble)).is_err() {
                    return;
                }
                tokio::time::sleep(if soon > 0 { Duration::from_secs(1) } else { LOOK_EVERY }).await;
                soon = soon.saturating_sub(1);
            }
        });
        self.watch = Some(watch.abort_handle());
    }

    /// Runs in the ordinary terminal, because the system asks for a password there.
    fn run_fix(&mut self) {
        let Some(fix) = self.fix.take() else { return };
        println!("{}\n", fix.command);
        match doctor::run_fix(&fix) {
            Ok(()) => drop(self.next()), // looks again
            Err(e) => {
                self.goal = Goal::None;
                self.failed("The command did not work", e);
            }
        }
    }

    fn remember(&mut self) {
        config::remember(&self.app.last());
        if let Err(e) = config::remember_selections(&self.app.selections) {
            self.app.note = Some((false, format!("What can be edited could not be stored: {e:#}")));
        }
    }

    async fn run_noca(&mut self) {
        self.remember();
        let o = self.app.options();
        // It asks by itself what becomes of the model.
        let o = noca::Options { pc: o.pc, ssh: o.ssh, model: o.model, context: o.context, ask: true, extra: vec![] };
        match noca::run(o, Ssh::default(), self.account.clone()).await {
            Ok(_) => self.app.say(true, "NOCA has ended, and has your own model routes back."),
            Err(e) => self.failed("NOCA did not work", e),
        }
    }

    async fn run_tool(&mut self) {
        self.remember();
        let options = self.app.options();
        let (tool, secure) = (options.tool, options.mode.sandboxed());
        let (pc, model) = (options.pc.clone().unwrap_or_default(), options.model.clone());
        let result = run::run(options, Ssh::default(), self.account.clone()).await;
        self.app.chat = Picked::Last; // what one wants after coming back, most of the time
        match result {
            Ok(_) if secure => {
                self.app.say(true, format!("{} has ended. Your chat is stored encrypted.", tool.title()))
            }
            Ok(_) => self.app.say(true, format!("{} has ended.", tool.title())),
            Err(e) => return self.failed(&format!("{} could not be started", tool.title()), e),
        }
        self.app.row = app::Row::Start;
        if self.app.ask_after {
            self.app.ask_after_session(tool, pc, model.unwrap_or("the model".into()));
        }
    }
}

/// An error as one sentence for people.
fn plain(error: String) -> String {
    match error.split_once(": ") {
        Some((first, _)) if first.starts_with("cannot reach the server") => {
            "The server cannot be reached. Is your network connected, for example Tailscale? Trying again.".into()
        }
        _ => error,
    }
}
