//! What the menu knows and how it reacts to keys. Nothing here touches the terminal
//! or the network: `key` and `happened` return what should be done.

use super::paint::Look;
use crate::setups::{self, Setup};
use crate::{
    agent::{Approval, Chat},
    chats::{Found, Place},
    config::{self, Last, Login},
    editable::{self, Editable, Entry, Selection},
    models,
    pcs::{Pc, State},
    run::{Mode, Options},
    term::MIN_PASSWORD,
    tools::{self, Tool},
};
use crossterm::event::KeyCode;
use fleet_common::{
    api::{Invite, Model},
    room::{Limits, Over},
};
use std::{collections::BTreeMap, path::PathBuf, time::Duration};

/// A line the user types.
#[derive(Clone, Default)]
pub struct Field(pub String);

impl Field {
    fn key(&mut self, key: KeyCode) {
        match key {
            KeyCode::Char(c) => self.0.push(c),
            KeyCode::Backspace => drop(self.0.pop()),
            _ => {}
        }
    }
}

pub enum Page {
    /// First-time setup: the invite.
    Invite {
        typed: Field,
        wrong: Option<String>,
        /// Opened from the menu, by someone who has used only PCs over SSH so far.
        later: bool,
    },
    /// Choosing a password, or a new one.
    Choose {
        first: Field,
        second: Field,
        repeat: bool,
        wrong: Option<String>,
        why: Why,
    },
    Password {
        typed: Field,
        wrong: Option<String>,
        /// Asked for in the middle of something, so there is a way back.
        later: bool,
    },
    /// The servers this computer has joined.
    Servers {
        at: usize,
    },
    /// An invite for another computer of the same user.
    Code {
        invite: Invite,
        until: Duration,
        copied: bool,
    },
    Main,
    /// Choosing among the models of the PC.
    Models {
        at: usize,
    },
    Folder {
        typed: Field,
        found: Vec<String>,
        at: usize,
    },
    /// Which files and folders can be changed.
    Paths {
        /// In the project, as `Editable` names it; "" is the project itself.
        dir: String,
        found: Vec<Entry>,
        /// 0 is the folder itself, then what is in it.
        at: usize,
    },
    /// The chats on this computer.
    Chats {
        typed: Field,
        at: usize,
        /// Only those in the chosen folder.
        here: bool,
        /// Show what was said last in the one pointed at.
        preview: bool,
    },
    More {
        at: usize,
    },
    Keys,
    /// Something is going on.
    Busy(Busy),
    /// A question with "yes" first or last.
    Ask(Ask),
    /// Something to read, then back.
    Tell {
        good: bool,
        title: String,
        text: Vec<String>,
    },
}

#[derive(Clone, Copy, PartialEq)]
pub enum Why {
    Joining,
    /// To keep the first chat in the sandbox.
    Starting,
    Changing,
}

#[derive(Clone)]
pub struct Busy {
    pub doing: String,
    pub hint: String,
    pub since: Duration,
    /// Megabytes so far, and all of them.
    pub progress: Option<(u64, u64)>,
    pub can_stop: bool,
}

#[derive(Clone)]
pub struct Ask {
    pub title: String,
    pub text: Vec<String>,
    /// A command that will run, shown as it is.
    pub command: Option<String>,
    pub yes: String,
    pub no: String,
    pub at_yes: bool,
    pub then: Do,
}

/// What the program should do now.
#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    UseInvite(String),
    /// Open what is encrypted with this password, or make it the first time.
    Open(String),
    /// Make an invite for another computer on this server, by its place in the list.
    AddComputer(usize),
    Leave(usize),
    Copy(String),
    ChangePassword(String),
    /// Start the chosen tool, after whatever is needed for that.
    Start,
    /// Start NOCA with the chosen PC and model.
    Noca,
    /// Look through the chats on this computer.
    ReadChats,
    Install,
    /// Unload what is loaded on the chosen PC, unless someone uses it.
    Unload,
    /// The answer after a session.
    Keep(After),
    /// Let the chosen tool use the internet itself, after the warning.
    Online,
    /// Run the command that repairs the sandbox.
    Fix,
    CheckSandbox,
    Update,
    /// Keep the settings for next time.
    Remember,
    Stop,
    Quit,
}

/// The rows of the main page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Row {
    /// After a session: whether the model stays loaded.
    After,
    Pc,
    Model,
    /// Only where there is something to choose.
    Quant,
    Context,
    Tool,
    /// Only where the tool has several.
    Setup,
    Online,
    Sandbox,
    /// What the sandbox lets through; only with one.
    Edits,
    Internet,
    /// Only without one.
    Settings,
    Approval,
    Folder,
    Chat,
    Start,
}

/// A session that has ended, as long as it is open what becomes of its model.
#[derive(Clone, Debug, PartialEq)]
pub struct After {
    pub tool: Tool,
    pub pc: String,
    pub model: String,
    /// What is pointed at: minutes, 0 for unloading it.
    pub minutes: u32,
}

/// Models that a PC was told to unload.
#[derive(Clone, Debug, PartialEq)]
pub struct Unloading {
    pub pc: String,
    pub models: String,
    pub since: Duration,
}

/// What the agent may change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edits {
    Folder,
    Nothing,
    /// What the user selected for this folder.
    Selected,
}

/// The chat to start with.
#[derive(Clone, Debug)]
pub enum Picked {
    New,
    /// The last one in the folder.
    Last,
    One(Box<Found>),
}

pub struct App {
    pub look: Look,
    pub page: Page,
    /// The servers this computer has joined.
    pub servers: Vec<Login>,
    /// The password was entered.
    pub unlocked: bool,
    /// Show what is typed as a password.
    pub reveal: bool,
    /// None until the first look.
    pub pcs: Option<Vec<Pc>>,
    pub trouble: Option<String>,
    /// The chosen PC's name.
    pub pc: String,
    /// The model wanted, where the PC has it, and its quantization.
    pub model: String,
    pub quant: String,
    /// None: what is recommended.
    pub context: Option<u64>,
    pub tool: Tool,
    /// No sandbox. Each start of spr proposes one, without internet.
    pub open: bool,
    pub edits: Edits,
    /// By folder.
    pub selections: BTreeMap<PathBuf, Selection>,
    pub internet: bool,
    /// The tools that may use the internet themselves. Not remembered either.
    pub online: Vec<Tool>,
    /// The setup chosen for each tool, by its name.
    pub setups: BTreeMap<String, String>,
    /// Those there are, in the order of `tools::ALL`.
    known_setups: [Vec<Setup>; 4],
    pub after: Option<After>,
    pub unloading: Option<Unloading>,
    pub my_settings: bool,
    /// Chosen with a sandbox, which is remembered, and without one, which is not.
    pub approvals: [Option<Approval>; 2],
    pub keep_minutes: u32,
    /// Asks after each session whether to keep the model.
    pub ask_after: bool,
    /// The user's own; a PC's owner can have set one, too.
    pub limits: Limits,
    pub folder: PathBuf,
    pub chat: Picked,
    /// All of them, once they were read.
    pub chats: Vec<Found>,
    /// When that was, in Unix seconds.
    pub now: i64,
    pub row: Row,
    /// "You are alice on home. ", while joining.
    pub welcome: String,
    /// What first-time setup has done so far.
    pub steps: Vec<String>,
    /// One line about what just happened.
    pub note: Option<(bool, String)>,
    /// Since the menu opened.
    pub clock: Duration,
}

impl App {
    pub fn new(look: Look, page: Page, last: Last, folder: PathBuf) -> Self {
        Self {
            look,
            page,
            servers: vec![],
            unlocked: false,
            reveal: false,
            pcs: None,
            trouble: None,
            pc: last.pc,
            model: last.model,
            quant: last.quant,
            context: last.context,
            tool: last.tool.parse().unwrap_or(Tool::Claude),
            open: false,
            edits: Edits::Folder,
            selections: BTreeMap::new(),
            internet: false,
            online: vec![],
            setups: last.setups,
            known_setups: tools::ALL.map(|t| setups::of(t).unwrap_or_else(|_| setups::built_in(t))),
            after: None,
            unloading: None,
            my_settings: false,
            approvals: [last.approval.parse().ok(), None],
            keep_minutes: last.keep_minutes.unwrap_or(config::KEEP_MINUTES),
            ask_after: last.ask_after.unwrap_or(true),
            limits: last.limits,
            folder,
            chat: Picked::New,
            chats: vec![],
            now: 0,
            row: Row::Pc,
            welcome: String::new(),
            steps: vec![],
            note: None,
            clock: Duration::ZERO,
        }
    }

    pub fn last(&self) -> Last {
        Last {
            pc: self.pc.clone(),
            model: self.model.clone(),
            quant: self.quant.clone(),
            context: self.context,
            tool: self.tool.name().into(),
            approval: self.approvals[0].map_or("", Approval::name).into(),
            keep_minutes: Some(self.keep_minutes),
            ask_after: Some(self.ask_after),
            setups: self.setups.clone(),
            limits: self.limits,
        }
    }

    pub fn options(&self) -> Options {
        Options {
            tool: self.tool,
            mode: self.mode(),
            approval: Some(self.approval()),
            pc: Some(self.pc.clone()),
            ssh: None,
            model: self.form().map(|m| m.name.clone()),
            context: self.form().map(|_| self.context_length()).filter(|c| *c > 0),
            dir: self.folder.clone(),
            editable: self.editable(),
            chat: match self.chat() {
                Picked::New => Chat::New,
                Picked::Last => Chat::Last,
                Picked::One(found) => found.chat,
            },
            online: self.is_online(),
            setup: self.setup().map_or(String::new(), |s| s.name.clone()),
            ask: false, // the menu does
            extra: vec![],
        }
    }

    /// Who one is, if that is the same everywhere.
    pub fn user(&self) -> &str {
        match &self.servers[..] {
            [only] => &only.user,
            _ => "",
        }
    }

    /// Shows or hides the password being typed.
    pub fn toggle_reveal(&mut self) {
        self.reveal = !self.reveal && matches!(self.page, Page::Password { .. } | Page::Choose { .. });
    }

    pub fn busy(&mut self, doing: impl Into<String>, hint: impl Into<String>, can_stop: bool) {
        let (doing, hint) = (doing.into(), hint.into());
        self.page = Page::Busy(Busy { doing, hint, since: self.clock, progress: None, can_stop });
    }

    pub fn chosen(&self) -> Option<&Pc> {
        self.pcs.iter().flatten().find(|p| p.name == self.pc)
    }

    /// What is selected in the chosen folder.
    pub fn selected(&self) -> Editable {
        self.selections.get(&self.folder).map_or(Editable::default(), |s| s.paths.clone())
    }

    /// As long as nothing is selected, nothing can be changed.
    pub fn read_only(&self) -> bool {
        match self.edits {
            Edits::Folder => false,
            Edits::Nothing => true,
            Edits::Selected => self.selected().state("") == editable::State::None,
        }
    }

    fn editable(&self) -> Option<Editable> {
        let some = self.edits == Edits::Selected && !self.open && !self.read_only();
        some.then(|| self.selected()).filter(|e| e.state("") != editable::State::Full)
    }

    fn set_edits(&mut self, edits: Edits) {
        self.edits = edits;
        if edits == Edits::Selected || self.selections.contains_key(&self.folder) {
            self.selections.entry(self.folder.clone()).or_default().chosen = edits == Edits::Selected;
        }
    }

    /// Goes to a folder. Where a selection was in use the last time, it is again: what was
    /// protected there stays so.
    pub fn set_folder(&mut self, folder: PathBuf) {
        let chosen = self.selections.get(&folder).is_some_and(|s| s.chosen);
        if chosen {
            self.edits = Edits::Selected;
        } else if self.edits == Edits::Selected {
            self.edits = Edits::Folder;
        }
        self.folder = folder;
    }

    fn open_paths(&mut self, dir: String, from: Option<&str>) {
        let found = editable::entries(&self.folder.join(&dir));
        let at = from.and_then(|name| found.iter().position(|e| e.name == name)).map_or(0, |at| at + 1);
        self.page = Page::Paths { dir, found, at };
    }

    /// Whether the chosen tool may use the internet itself. With the user's own settings, those decide.
    pub fn is_online(&self) -> bool {
        self.online.contains(&self.tool) && if self.open { !self.my_settings } else { self.internet }
    }

    /// In the sandbox the tool and what it runs have the same network, so this is for both.
    pub fn set_online(&mut self, on: bool) {
        self.online.retain(|t| *t != self.tool);
        if on {
            self.online.push(self.tool);
            self.internet |= !self.open;
        }
    }

    /// The setups of the chosen tool.
    pub fn setups(&self) -> &[Setup] {
        &self.known_setups[self.tool as usize]
    }

    /// The one chosen, unless it is the standard one.
    pub fn setup(&self) -> Option<&Setup> {
        let name = self.setups.get(self.tool.name())?;
        self.setups().iter().skip(1).find(|s| s.name == *name)
    }

    /// The times to choose from after a session, 0 first. No more than fit beside each other in
    /// the smallest window: that the model can be unloaded must always be seen.
    pub fn after_times(&self) -> Vec<u32> {
        let usual = config::keep_at_least(self.keep_minutes);
        let mut all = vec![0, 5, 15, 30, 60, 120];
        if !all.contains(&usual) {
            all.remove(if usual > 60 { 5 } else { 2 });
            all.push(usual);
            all.sort();
        }
        all
    }

    /// Asks what becomes of the model of a session that has ended.
    pub fn ask_after_session(&mut self, tool: Tool, pc: String, model: String) {
        let minutes = config::keep_at_least(self.keep_minutes);
        self.after = Some(After { tool, pc, model, minutes });
        (self.page, self.row) = (Page::Main, Row::After);
    }

    /// The question is not open any more.
    pub fn end_after(&mut self) {
        self.after = None;
        if self.row == Row::After {
            self.row = Row::Start;
        }
    }

    fn mode(&self) -> Mode {
        match self.open {
            true => Mode::Open { my_settings: self.my_settings },
            false => Mode::Sandbox { read_only: self.read_only(), internet: self.internet },
        }
    }

    pub fn approval_choices(&self) -> &'static [Approval] {
        Approval::choices(self.tool, self.mode())
    }

    /// The one chosen, if the tool has it; else the usual one.
    pub fn approval(&self) -> Approval {
        let chosen = self.approvals[self.open as usize].filter(|a| self.approval_choices().contains(a));
        chosen.unwrap_or(Approval::usual(self.tool, self.mode()))
    }

    /// Takes the next choice, or the one before.
    fn turn_approval(&mut self, back: bool) {
        let all = self.approval_choices();
        let at = all.iter().position(|a| *a == self.approval()).unwrap_or(0);
        let step = if back { all.len() - 1 } else { 1 };
        self.approvals[self.open as usize] = Some(all[(at + step) % all.len()]);
    }

    /// What the chosen PC offers.
    pub fn models(&self) -> &[Model] {
        self.chosen().map_or(&[], |p| &p.models)
    }

    /// One entry for each model and quantization, and which of them is chosen: the one
    /// wanted, else the first that fits.
    pub fn kinds(&self) -> (Vec<&Model>, usize) {
        let kinds = models::kinds(self.models());
        let named = |m: &&Model| models::family(m) == self.model;
        let at = kinds.iter().position(|m| named(m) && m.quant == self.quant).or(kinds.iter().position(named));
        let usual = || {
            let usual = self.chosen()?.usual_model(self.limits)?;
            kinds.iter().position(|m| models::family(m) == models::family(usual) && m.quant == usual.quant)
        };
        let at = at.or_else(usual).unwrap_or(0);
        (kinds, at)
    }

    /// Why an entry cannot be loaded on the chosen PC now.
    pub fn over(&self, entry: &Model) -> Option<Over> {
        self.chosen()?.over(entry, self.limits)
    }

    /// The entry that choosing this model and quantization would load.
    pub fn form_of(&self, kind: &Model) -> Option<&Model> {
        if Some(kind) == self.kind() {
            return self.form();
        }
        let forms = models::forms(self.models(), kind);
        models::form_for(&forms, self.chosen()?.usual_context(&forms, self.limits))
    }

    /// Whether any entry of this model and quantization is loaded there.
    pub fn is_loaded(&self, kind: &Model) -> bool {
        let there = |m: &&Model| self.chosen().is_some_and(|pc| pc.is_loaded(m).is_some());
        models::forms(self.models(), kind).iter().any(there)
    }

    /// Whether none of its entries can be loaded now.
    pub fn is_over(&self, kind: &Model) -> bool {
        let forms = models::forms(self.models(), kind);
        !forms.is_empty() && forms.iter().all(|m| self.over(m).is_some())
    }

    pub fn kind(&self) -> Option<&Model> {
        let (kinds, at) = self.kinds();
        kinds.get(at).copied()
    }

    /// One entry for each model.
    pub fn families(&self) -> Vec<&Model> {
        let mut all = self.kinds().0;
        all.dedup_by_key(|m| models::family(m).to_string());
        all
    }

    /// The quantizations of the chosen model.
    pub fn quants(&self) -> Vec<&Model> {
        let family = self.kind().map(models::family);
        self.kinds().0.into_iter().filter(|m| Some(models::family(m)) == family).collect()
    }

    /// The entries for the chosen model and quantization.
    pub fn forms(&self) -> Vec<&Model> {
        self.kind().map_or(vec![], |kind| models::forms(self.models(), kind))
    }

    /// The context to use.
    pub fn context_length(&self) -> u64 {
        let forms = self.forms();
        let most = forms.last().map_or(0, |m| m.context);
        let usual = || self.chosen().map_or(0, |pc| pc.usual_context(&forms, self.limits));
        self.context.unwrap_or_else(usual).min(most)
    }

    /// The entry that will be loaded.
    pub fn form(&self) -> Option<&Model> {
        models::form_for(&self.forms(), self.context_length())
    }

    /// The chat that was picked, as long as the settings are those it was made with.
    pub fn chat(&self) -> Picked {
        match &self.chat {
            Picked::One(found)
                if found.tool != self.tool || found.folder != self.folder || found.place != self.place() =>
            {
                Picked::New
            }
            other => other.clone(),
        }
    }

    fn place(&self) -> Place {
        match (self.open, self.my_settings) {
            (false, _) => Place::Sandbox,
            (true, false) => Place::Separate,
            (true, true) => Place::Own,
        }
    }

    /// The chats that fit what was typed, and the one pointed at.
    pub fn fitting(&self, typed: &str, here: bool) -> Vec<&Found> {
        let words: Vec<String> = typed.to_lowercase().split_whitespace().map(Into::into).collect();
        let fits = |c: &&Found| {
            let text = format!("{} {} {} {}", c.title, c.folder.display(), c.branch, c.tool.title()).to_lowercase();
            (!here || c.folder == self.folder) && words.iter().all(|w| text.contains(w))
        };
        self.chats.iter().filter(fits).collect()
    }

    /// Goes on with a chat: with its tool, in its folder, and in or out of the sandbox.
    fn take_chat(&mut self, found: Found) {
        if !found.folder.is_dir() {
            self.note = Some((false, format!("Its folder is not there any more: {}", found.folder.display())));
            return;
        }
        self.tool = found.tool;
        self.set_folder(found.folder.clone());
        let was_open = self.open;
        (self.open, self.my_settings) = (found.place != Place::Sandbox, found.place == Place::Own);
        (self.page, self.row, self.note) = (Page::Main, Row::Start, None);
        // Where a chat is kept decides where it goes on. Say so when that changes the sandbox.
        self.note = match (was_open, self.open) {
            (true, false) => {
                Some((false, "This chat was made in the sandbox, so it goes on there: the sandbox is on again.".into()))
            }
            (false, true) => Some((false, "This chat was made without the sandbox, so it goes on without it.".into())),
            _ => None,
        };
        self.chat = Picked::One(Box::new(found));
    }

    /// New states of the PCs. A choice is made only if there is none yet.
    pub fn set_pcs(&mut self, mut pcs: Vec<Pc>, trouble: Option<String>) {
        self.see_unloading(&mut pcs);
        if !pcs.iter().any(|p| p.name == self.pc) {
            let best = pcs.iter().find(|p| p.state == State::Ready).or(pcs.iter().find(|p| p.state.usable()));
            self.pc = best.or(pcs.first()).map_or(String::new(), |p| p.name.clone());
        }
        self.pcs = Some(pcs);
        self.trouble = trouble;
    }

    /// Shows a PC as unloading from when it was told so until it has done that.
    fn see_unloading(&mut self, pcs: &mut [Pc]) {
        const MOST: Duration = Duration::from_secs(45);
        let Some(u) = &self.unloading else { return };
        let Some(pc) = pcs.iter_mut().find(|p| p.name == u.pc) else { return };
        if matches!(pc.state, State::On | State::Off) && pc.loaded.is_empty() {
            self.note = Some((true, format!("{} is unloaded on {}.", u.models, u.pc)));
            self.unloading = None;
        } else if pc.state == State::Loading || self.clock.saturating_sub(u.since) > MOST {
            self.unloading = None; // someone wants it again, or it does not say
        } else if pc.state.usable() {
            pc.state = State::Unloading;
        }
    }

    /// From now on the PC shows as unloading.
    pub fn start_unloading(&mut self, pc: &str, models: String) {
        self.unloading = Some(Unloading { pc: pc.into(), models, since: self.clock });
        if let Some(known) = self.pcs.iter_mut().flatten().find(|p| p.name == pc && p.state.usable()) {
            known.state = State::Unloading;
        }
    }

    pub fn rows(&self) -> Vec<Row> {
        let model = (!self.models().is_empty()).then_some(Row::Model);
        let quant = (self.quants().len() > 1).then_some(Row::Quant);
        let context = (models::contexts(&self.forms()).len() > 1).then_some(Row::Context);
        let after = self.after.as_ref().map(|_| Row::After);
        let setup = (self.setups().len() > 1).then_some(Row::Setup);
        let online = (!self.open || !self.my_settings).then_some(Row::Online);
        let rows = after.into_iter().chain([Row::Pc]).chain(model).chain(quant).chain(context);
        let rows = rows.chain([Row::Tool]).chain(setup).chain(online).chain([Row::Folder, Row::Sandbox]);
        let more = if self.open { vec![Row::Settings] } else { vec![Row::Edits, Row::Internet] };
        rows.chain(more).chain([Row::Approval, Row::Chat, Row::Start]).collect()
    }

    pub fn paste(&mut self, text: &str) {
        // An invite can be broken into lines by a messenger; nothing else has any.
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        match &mut self.page {
            Page::Invite { typed, .. } => typed.0 += text.trim(),
            Page::Password { typed, .. } | Page::Folder { typed, .. } | Page::Chats { typed, .. } => typed.0 += &text,
            Page::Choose { first, second, repeat, .. } => if *repeat { second } else { first }.0 += &text,
            _ => {}
        }
    }

    pub fn key(&mut self, key: KeyCode) -> Option<Do> {
        if key == KeyCode::Enter || key == KeyCode::Esc {
            self.reveal = false;
        }
        match &mut self.page {
            Page::Invite { typed, wrong, later } => match key {
                KeyCode::Enter if !typed.0.trim().is_empty() => return Some(Do::UseInvite(typed.0.clone())),
                KeyCode::Esc if *later => self.page = Page::Main,
                KeyCode::Esc => return Some(Do::Quit),
                _ => {
                    *wrong = None;
                    typed.key(key);
                }
            },
            Page::Password { typed, wrong, later } => match key {
                KeyCode::Enter if !typed.0.is_empty() => return Some(Do::Open(std::mem::take(&mut typed.0))),
                KeyCode::Esc if *later => {
                    self.page = Page::Main;
                    return Some(Do::Stop);
                }
                KeyCode::Esc => return Some(Do::Quit),
                _ => {
                    *wrong = None;
                    typed.key(key);
                }
            },
            Page::Servers { at } => {
                let (here, count) = (*at, self.servers.len());
                match key {
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab if count > 0 => *at = (here + 1) % count,
                    KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab if count > 0 => {
                        *at = (here + count - 1) % count
                    }
                    KeyCode::Char('i') => self.page = self.invite_page(),
                    KeyCode::Char('a') if count > 0 => return Some(Do::AddComputer(here)),
                    KeyCode::Char('x') if count > 0 => self.page = leave_page(&self.servers[here].name, here),
                    KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => self.page = Page::Main,
                    _ => {}
                }
            }
            Page::Code { invite, copied, .. } => match key {
                KeyCode::Char('c') => {
                    *copied = true;
                    return Some(Do::Copy(invite.to_string()));
                }
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => self.page = Page::Servers { at: 0 },
                _ => {}
            },
            Page::Choose { first, second, repeat, wrong, why } => match key {
                KeyCode::Enter if !*repeat => *repeat = first.0.chars().count() >= MIN_PASSWORD,
                KeyCode::Enter if *first.0 == second.0 => {
                    let password = first.0.clone();
                    return Some(if *why == Why::Changing { Do::ChangePassword(password) } else { Do::Open(password) });
                }
                KeyCode::Enter => {}
                KeyCode::Tab | KeyCode::Up | KeyCode::Down => *repeat = !*repeat,
                KeyCode::Esc => {
                    self.page = Page::Main;
                    return Some(Do::Stop);
                }
                _ => {
                    *wrong = None;
                    if *repeat { second } else { first }.key(key);
                }
            },
            Page::Main => return self.main_key(key),
            Page::Models { at } => {
                let at = *at;
                let count = self.kinds().0.len().max(1);
                self.page = match key {
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => Page::Models { at: (at + 1) % count },
                    KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                        Page::Models { at: (at + count - 1) % count }
                    }
                    // It can be looked at, and the page says why it cannot be chosen.
                    KeyCode::Enter if self.kinds().0.get(at).is_some_and(|kind| self.is_over(kind)) => return None,
                    KeyCode::Enter => {
                        self.take_kind(at);
                        Page::Main
                    }
                    KeyCode::Esc | KeyCode::Char('q') => Page::Main,
                    _ => return None,
                };
            }
            Page::Folder { typed, found, at } => {
                match key {
                    KeyCode::Esc => {
                        self.page = Page::Main;
                        return None;
                    }
                    KeyCode::Enter => {
                        let dir = expand(&typed.0);
                        if dir.is_dir() {
                            self.set_folder(dir);
                            self.page = Page::Main;
                        }
                        return None;
                    }
                    KeyCode::Down => *at = (*at + 1).min(found.len().saturating_sub(1)),
                    KeyCode::Up => *at = at.saturating_sub(1),
                    KeyCode::Left => {
                        // Up, with the folder we come from selected, so that right goes back.
                        let (above, from) = up(&typed.0);
                        typed.0 = above;
                        *found = folders(&typed.0);
                        *at = found.iter().position(|f| Some(std::path::Path::new(f)) == from.as_deref()).unwrap_or(0);
                        return None;
                    }
                    KeyCode::Tab | KeyCode::Right => {
                        if let Some(dir) = found.get(*at) {
                            typed.0 = with_end(dir.as_ref());
                        }
                        *at = 0;
                    }
                    _ => {
                        typed.key(key);
                        *at = 0;
                    }
                }
                *found = folders(&typed.0);
            }
            Page::Paths { .. } => return self.paths_key(key),
            Page::Chats { .. } => self.chats_key(key),
            Page::More { .. } => {
                let count = self.more_items().len();
                let Page::More { at } = &mut self.page else { return None };
                match key {
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => *at = (*at + 1) % count,
                    KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => *at = (*at + count - 1) % count,
                    KeyCode::Char(c @ '1'..='9') if (c as usize - '1' as usize) < count => {
                        *at = c as usize - '1' as usize;
                        return self.more();
                    }
                    KeyCode::Enter => return self.more(),
                    KeyCode::Esc | KeyCode::Char('q' | '?') => self.page = Page::Main,
                    _ => {}
                }
            }
            Page::Ask(ask) => match key {
                KeyCode::Up | KeyCode::Down | KeyCode::Char('j' | 'k') | KeyCode::Tab => ask.at_yes = !ask.at_yes,
                KeyCode::Char('1') => return Some(ask.then.clone()),
                KeyCode::Enter if ask.at_yes => return Some(ask.then.clone()),
                KeyCode::Enter | KeyCode::Char('2') | KeyCode::Esc => self.page = Page::Main,
                _ => {}
            },
            Page::Busy(busy) => {
                if busy.can_stop && key == KeyCode::Esc {
                    self.page = Page::Main;
                    return Some(Do::Stop);
                }
            }
            Page::Tell { .. } | Page::Keys => {
                if matches!(key, KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q' | '?')) {
                    self.page = Page::Main;
                }
            }
        }
        None
    }

    fn main_key(&mut self, key: KeyCode) -> Option<Do> {
        self.note = None;
        match key {
            KeyCode::Esc if self.after.is_some() => self.end_after(), // it stays as it was proposed
            KeyCode::Enter if self.row == Row::After => {
                let after = self.after.clone()?;
                self.end_after();
                return Some(Do::Keep(after));
            }
            KeyCode::Char('q') | KeyCode::Esc => return Some(Do::Quit),
            KeyCode::Char('?') => self.page = Page::More { at: 0 },
            KeyCode::Char('i') if self.servers.is_empty() => self.page = self.invite_page(),
            KeyCode::Char('p') => self.turn(Row::Pc),
            KeyCode::Char('m') => self.turn(Row::Model),
            KeyCode::Char('s') => self.turn(Row::Sandbox),
            KeyCode::Char('t') => self.turn(Row::Tool),
            KeyCode::Char('c') => {
                self.row = Row::Chat;
                return Some(Do::ReadChats);
            }
            KeyCode::Char('e') => self.turn(Row::Edits),
            KeyCode::Char('u') if self.can_unload() => return Some(Do::Unload),
            // New starts, as Enter does everywhere; Resume opens the list to choose from.
            KeyCode::Enter if self.row == Row::Chat && !matches!(self.chat(), Picked::New) => {
                return Some(Do::ReadChats);
            }
            KeyCode::Enter if self.row == Row::Edits && self.edits == Edits::Selected => {
                self.open_paths(String::new(), None)
            }
            KeyCode::Char('f') => self.turn(Row::Folder),
            KeyCode::Char('a') => self.turn(Row::Approval),
            KeyCode::Enter if self.row == Row::Folder => self.turn(Row::Folder),
            KeyCode::Enter if self.row == Row::Model => self.page = Page::Models { at: self.kinds().1 },
            KeyCode::Enter => match self.chosen().map(|p| p.state) {
                Some(State::InUse) => self.say(
                    false,
                    format!("{} is needed by its owner right now. Choose another PC, or try later.", self.pc),
                ),
                Some(State::Unreachable) => {
                    self.say(false, format!("{} cannot be reached. Is it on, and is your network connected?", self.pc))
                }
                Some(_) => match self.form().and_then(|m| Some((m.name.clone(), self.over(m)?))) {
                    Some((model, over)) => self.say(false, format!("{model} {over}")),
                    None => return Some(Do::Start),
                },
                None => {}
            },
            _ => {
                let rows = self.rows();
                let at = rows.iter().position(|r| *r == self.row).unwrap_or(0);
                match key {
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => self.row = rows[(at + 1) % rows.len()],
                    KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                        self.row = rows[(at + rows.len() - 1) % rows.len()]
                    }
                    KeyCode::Right | KeyCode::Char('l' | ' ') => self.change(self.row, false),
                    KeyCode::Left | KeyCode::Char('h') => self.change(self.row, true),
                    _ => {}
                }
            }
        }
        None
    }

    pub fn can_unload(&self) -> bool {
        self.chosen().is_some_and(|pc| !pc.loaded.is_empty() && pc.state != State::Unloading)
    }

    /// Keys in the list of what can be changed.
    fn paths_key(&mut self, key: KeyCode) -> Option<Do> {
        let Page::Paths { dir, found, at } = &mut self.page else { return None };
        let count = found.len() + 1;
        let inside = |name: &str| if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") };
        let pointed = at.checked_sub(1).and_then(|at| found.get(at)).cloned();
        match key {
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => *at = (*at + 1) % count,
            KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => *at = (*at + count - 1) % count,
            KeyCode::PageDown => *at = (*at + 10).min(count - 1),
            KeyCode::PageUp => *at = at.saturating_sub(10),
            KeyCode::Char(' ' | 'x') => {
                let path = match &pointed {
                    None => dir.clone(),
                    Some(e) if e.fixed => return None,
                    Some(e) => inside(&e.name),
                };
                self.selections.entry(self.folder.clone()).or_default().paths.toggle(&path);
            }
            KeyCode::Right | KeyCode::Char('l') => {
                if let Some(e) = pointed.filter(|e| e.folder && !e.fixed) {
                    let dir = inside(&e.name);
                    self.open_paths(dir, None);
                }
            }
            KeyCode::Left | KeyCode::Char('h') if !dir.is_empty() => {
                let here = dir.clone();
                let (above, name) = here.rsplit_once('/').unwrap_or(("", &here));
                self.open_paths(above.into(), Some(name));
            }
            KeyCode::Enter | KeyCode::Esc | KeyCode::Left | KeyCode::Char('h' | 'q') => {
                self.page = Page::Main;
                return Some(Do::Remember);
            }
            _ => {}
        }
        None
    }

    /// Keys in the list of chats. Letters search, so moving takes the arrows.
    fn chats_key(&mut self, key: KeyCode) {
        let Page::Chats { typed, at, here, preview } = &self.page else { return };
        let (mut typed, mut at, here, mut preview) = (typed.clone(), *at, *here, *preview);
        let count = self.fitting(&typed.0, here).len();
        self.note = None;
        match key {
            KeyCode::Esc | KeyCode::Left if preview => preview = false,
            KeyCode::Esc if !typed.0.is_empty() => (typed, at) = (Field::default(), 0),
            KeyCode::Esc | KeyCode::Left => {
                self.page = Page::Main;
                return;
            }
            KeyCode::Enter => {
                if let Some(found) = self.fitting(&typed.0, here).get(at).map(|c| (*c).clone()) {
                    self.take_chat(found);
                }
                return;
            }
            KeyCode::Right => preview = count > 0,
            KeyCode::Down => at = (at + 1).min(count.saturating_sub(1)),
            KeyCode::Up => at = at.saturating_sub(1),
            KeyCode::PageDown => at = (at + 8).min(count.saturating_sub(1)),
            KeyCode::PageUp => at = at.saturating_sub(8),
            KeyCode::Char(_) | KeyCode::Backspace if !preview => {
                typed.key(key);
                at = 0;
            }
            _ => {}
        }
        self.page = Page::Chats { typed, at, here, preview };
    }

    /// Between the chats of all folders and those of this one.
    pub fn toggle_here(&mut self) {
        if let Page::Chats { here, at, preview, .. } = &mut self.page {
            (*here, *at, *preview) = (!*here, 0, false);
        }
    }

    /// Takes one of `kinds`.
    fn take_kind(&mut self, at: usize) {
        if let Some((model, quant)) = self.kinds().0.get(at).map(|m| (models::family(m).into(), m.quant.clone())) {
            (self.model, self.quant) = (model, quant);
            self.context = None; // what is recommended is different for each
        }
    }

    #[cfg(test)]
    pub fn take_kind_named(&mut self, family: &str) {
        let at = self.kinds().0.iter().position(|m| models::family(m) == family);
        at.into_iter().for_each(|at| self.take_kind(at));
    }

    /// The same, for an entry that is one of them.
    fn take(&mut self, entry: &Model) {
        let at = self.kinds().0.iter().position(|m| m.name == entry.name);
        at.into_iter().for_each(|at| self.take_kind(at));
    }

    fn turn(&mut self, row: Row) {
        if self.rows().contains(&row) {
            self.row = row;
            self.change(row, false);
        }
    }

    /// Takes a row's next value, or the one before.
    fn change(&mut self, row: Row, back: bool) {
        let step = |at: usize, count: usize| (at + if back { count - 1 } else { 1 }) % count;
        match row {
            Row::Pc => {
                let names: Vec<&String> = self.pcs.iter().flatten().map(|p| &p.name).collect();
                if let Some(at) = names.iter().position(|n| **n == self.pc) {
                    self.pc = names[step(at, names.len())].clone();
                }
            }
            Row::Model | Row::Quant => {
                let all = if row == Row::Model { self.families() } else { self.quants() };
                let same = |m: &&Model| match (row, self.kind()) {
                    (Row::Model, Some(kind)) => models::family(m) == models::family(kind),
                    (_, kind) => Some(*m) == kind,
                };
                let at = all.iter().position(same).unwrap_or(0);
                if let Some(next) = all.get(step(at, all.len().max(1))).map(|m| (*m).clone()) {
                    self.take(&next);
                }
            }
            Row::Context => {
                let (all, now) = (models::contexts(&self.forms()), self.context_length());
                let at = all.iter().rposition(|c| *c <= now).unwrap_or(0);
                let next = all.get(if back { at.saturating_sub(1) } else { at + 1 }).copied();
                self.context = next.or(Some(now));
            }
            Row::Tool => {
                let at = tools::ALL.iter().position(|t| *t == self.tool).unwrap_or(0);
                self.tool = tools::ALL[step(at, tools::ALL.len())];
            }
            Row::Setup => {
                let all = self.setups();
                let now = self.setup().map_or(0, |s| all.iter().position(|a| a.name == s.name).unwrap_or(0));
                if let Some(next) = all.get(step(now, all.len().max(1))).map(|s| s.name.clone()) {
                    self.setups.insert(self.tool.name().into(), next);
                }
            }
            Row::Online if self.is_online() => self.set_online(false),
            Row::Online if self.tool.calls_its_maker() => self.page = online_page(self.tool),
            Row::Online => self.set_online(true),
            Row::After => {
                let times = self.after_times();
                if let Some(after) = &mut self.after {
                    let at = times.iter().position(|t| *t == after.minutes).unwrap_or(0);
                    let next = if back { at.saturating_sub(1) } else { (at + 1).min(times.len() - 1) };
                    after.minutes = times[next];
                }
            }
            Row::Start => {}
            Row::Sandbox => self.open = !self.open,
            Row::Edits => {
                const ALL: [Edits; 3] = [Edits::Folder, Edits::Nothing, Edits::Selected];
                let at = ALL.iter().position(|e| *e == self.edits).unwrap_or(0);
                self.set_edits(ALL[step(at, ALL.len())]);
            }
            Row::Internet => {
                self.internet = !self.internet;
                if !self.internet {
                    self.online.clear(); // there is nothing to use
                }
            }
            Row::Settings => self.my_settings = !self.my_settings,
            Row::Approval => self.turn_approval(back),
            // New, or Resume: the last chat here until one is chosen from the list.
            Row::Chat => match self.chat() {
                Picked::New => self.chat = Picked::Last,
                _ => self.chat = Picked::New,
            },
            Row::Folder => {
                let typed = Field(with_end(&self.folder));
                self.page = Page::Folder { found: folders(&typed.0), typed, at: 0 };
            }
        }
    }

    fn invite_page(&self) -> Page {
        Page::Invite { typed: Field::default(), wrong: None, later: true }
    }

    pub fn say(&mut self, good: bool, text: impl Into<String>) {
        self.page = Page::Main;
        self.note = Some((good, text.into()));
    }

    /// What "more" offers here.
    pub fn more_items(&self) -> Vec<More> {
        let keep = Some(More::Keep);
        let password = self.unlocked.then_some(More::Password);
        let first = [More::Servers, More::Sandbox, More::Update];
        let limits = [More::GraphicsLimit, More::RamLimit];
        let noca = cfg!(unix).then_some(More::Noca);
        first.into_iter().chain(password).chain(keep).chain(limits).chain(noca).chain([More::Keys]).collect()
    }

    fn more(&mut self) -> Option<Do> {
        let Page::More { at } = self.page else { return None };
        match self.more_items().get(at)? {
            More::Sandbox => return Some(Do::CheckSandbox),
            More::Update => return Some(Do::Update),
            More::Noca => return Some(Do::Noca),
            More::Password => self.page = choose(Why::Changing),
            More::Servers => self.page = Page::Servers { at: 0 },
            More::Keep => {
                // Asking, then each time without asking, then asking again.
                const STEPS: [u32; 6] = [0, 5, 15, 30, 60, 120];
                match self.ask_after {
                    true => (self.ask_after, self.keep_minutes) = (false, 0),
                    false => match STEPS.into_iter().find(|s| *s > self.keep_minutes) {
                        Some(next) => self.keep_minutes = next,
                        None => (self.ask_after, self.keep_minutes) = (true, config::KEEP_MINUTES),
                    },
                }
                return Some(Do::Remember);
            }
            limit @ (More::GraphicsLimit | More::RamLimit) => {
                let graphics = *limit == More::GraphicsLimit;
                let of = if graphics { &mut self.limits.vram_pct } else { &mut self.limits.ram_pct };
                // Down from none, and round again. One set with `spr limit` can be in between.
                *of = match *of {
                    None => Some(90),
                    Some(p) => [80, 70, 60, 50].into_iter().find(|next| *next < p),
                };
                return Some(Do::Remember);
            }
            More::Keys => self.page = Page::Keys,
        }
        None
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum More {
    Noca,
    Sandbox,
    Update,
    Password,
    Servers,
    Keep,
    GraphicsLimit,
    RamLimit,
    Keys,
}

impl More {
    pub fn words(self, app: &App) -> (String, &'static str) {
        let (title, explanation) = match self {
            More::Sandbox => ("Check the sandbox", "Try the known ways out of it, and repair what is missing"),
            More::Update => ("Update the tools", "Look for newer versions of Claude Code, opencode, Codex and pi"),
            More::Noca => ("Start NOCA", "NVIDIA's agent for desktops, with the chosen model. Not in spr's sandbox"),
            More::Password => ("Change your password", "It opens your encrypted history on this computer"),
            More::Servers => ("Servers and computers", "Use an invite, or add another computer of yours"),
            More::Keep => {
                let time = match (app.ask_after, app.keep_minutes) {
                    (true, _) => "ask each time".into(),
                    (false, 0) => "unload it at once".into(),
                    (false, minutes) => format!("keep it {minutes} minutes"),
                };
                let explanation = "Whether the model stays loaded for your next session. Enter changes it";
                return (format!("After a session: {time}"), explanation);
            }
            limit @ (More::GraphicsLimit | More::RamLimit) => {
                let (name, pct) = match limit {
                    More::GraphicsLimit => ("graphics memory", app.limits.vram_pct),
                    _ => ("RAM", app.limits.ram_pct),
                };
                let most = pct.map_or("none".into(), |p| format!("{p}%"));
                let explanation = "Of all a PC has, in use in all. Models above it cannot be started";
                return (format!("Limit for {name}: {most}"), explanation);
            }
            More::Keys => ("All keys", "And the same things as plain commands"),
        };
        (title.into(), explanation)
    }
}

/// Before a tool that tells its maker things may use the internet itself.
fn online_page(tool: Tool) -> Page {
    let (title, maker) = (tool.title(), tool.maker());
    Page::Ask(Ask {
        title: format!("Let {title} itself use the internet? This is not recommended."),
        text: vec![
            format!(
                "{title} is made to work with {maker}'s servers. With this it can contact them by itself, and spr \
                 cannot promise what they learn about you and your work. Your model needs none of it."
            ),
            "For commands and web pages, the row Internet is enough. To download extensions, opencode and pi are \
             the better choice."
                .into(),
        ],
        command: None,
        yes: "Allow it anyway, this time".into(),
        no: "Keep it off".into(),
        at_yes: false,
        then: Do::Online,
    })
}

fn leave_page(name: &str, at: usize) -> Page {
    Page::Ask(Ask {
        title: format!("Leave {name}?"),
        text: vec!["Its PCs disappear from here, and you need a new invite to come back. Your chats stay.".into()],
        command: None,
        yes: "Leave it".into(),
        no: "Stay".into(),
        at_yes: false,
        then: Do::Leave(at),
    })
}

pub fn choose(why: Why) -> Page {
    Page::Choose { first: Field::default(), second: Field::default(), repeat: false, wrong: None, why }
}

/// How hard a password is to guess, in words: its length and its variety.
pub fn strength(p: &str) -> (bool, &'static str) {
    let has = |f: fn(&char) -> bool| p.chars().any(|c| f(&c)) as usize;
    let kinds = has(char::is_ascii_lowercase)
        + has(char::is_ascii_uppercase)
        + has(char::is_ascii_digit)
        + has(|c| !c.is_ascii_alphanumeric());
    let distinct = p.chars().collect::<std::collections::BTreeSet<_>>().len();
    match p.chars().count() {
        n if n < MIN_PASSWORD => (false, "too short"),
        _ if distinct < 6 => (false, "easy to guess"),
        n if n >= 20 || (n >= 16 && kinds >= 3) => (true, "very strong"),
        n if n >= 16 || kinds >= 3 => (true, "strong"),
        _ => (true, "fair; a few more words make it strong"),
    }
}

/// "~" for the home folder.
pub fn shorten(p: &std::path::Path) -> String {
    match p.strip_prefix(config::home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// The same with a separator at the end, to go on typing.
fn with_end(p: &std::path::Path) -> String {
    let mut s = shorten(p);
    if !s.ends_with(std::path::MAIN_SEPARATOR) {
        s.push(std::path::MAIN_SEPARATOR);
    }
    s
}

/// The folder above what is typed, and the one that was left. A name typed halfway only
/// goes away. Above the home folder it goes on with real paths, up to the top.
fn up(typed: &str) -> (String, Option<PathBuf>) {
    let here = expand(typed);
    let halfway = !typed.ends_with(['/', '\\']) && typed.trim() != "~" && !here.is_dir();
    match here.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(above) if halfway => (with_end(above), None),
        Some(above) => (with_end(above), Some(here.components().collect())),
        None => (with_end(&here), None),
    }
}

pub fn expand(typed: &str) -> PathBuf {
    match typed.trim().strip_prefix('~') {
        Some(rest) => config::home().join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(typed.trim()),
    }
}

/// The folders whose path starts with what was typed.
fn folders(typed: &str) -> Vec<String> {
    let path = expand(typed);
    let (dir, start) = if typed.ends_with(['/', '\\']) || typed == "~" {
        (path, String::new())
    } else {
        let start = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        (path.parent().map(Into::into).unwrap_or_default(), start)
    };
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.path().is_dir());
    let mut found: Vec<String> = entries
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            name.starts_with(&start) && (start.starts_with('.') || !name.starts_with('.'))
        })
        .map(|e| e.path().to_string_lossy().into_owned())
        .collect();
    found.sort_by_key(|f| f.to_lowercase());
    found
}
