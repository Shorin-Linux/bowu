use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bowu_core::apps::{self, App as Program};
use bowu_core::list::{self, Entry, SortBy};
use bowu_core::ops::{self, Conflict, Kind, Progress, Report, TrashItem};
use bowu_core::places::{self, Place, Target};
use bowu_core::theme::{self, Theme};
use bowu_core::remote::{self, Failed, Opened};
use bowu_core::actions::{self, Tool};
use bowu_core::{archive, custom, thumbs, watch::Watcher};
use bowu_ui::{edit::TextEdit, paint::Pixels, window::{Waker, Window as Tx}};

use crate::pictures::{Got, Pictures, Want};

use crate::choose::Choose;
use crate::menu::Menu;
use crate::prefs::{Prefs, ZOOM};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Loc { Dir(PathBuf), Trash, Recent, /** A place only gvfs can list: a server's shares, or the network. */ Net(String) }

impl Loc {
    pub fn title(&self) -> String {
        match self {
            Loc::Trash => "回收站".into(),
            Loc::Recent => "最近访问".into(),
            Loc::Net(u) if u.starts_with("computer:") => "计算机".into(),
            Loc::Net(u) if u.starts_with("network:") => "网络".into(),
            Loc::Net(u) => u.split("://").nth(1).unwrap_or(u).trim_end_matches('/').into(),
            // gvfs names its folders like "smb-share:server=host,share=g".
            Loc::Dir(p) if remote::is_remote(p) && p.parent().is_some_and(|d| d.ends_with("gvfs")) => {
                let n = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let get = |k: &str| n.split([':', ',']).find_map(|x| x.strip_prefix(k)).map(str::to_owned);
                get("share=").or_else(|| get("host=")).unwrap_or(n)
            }
            Loc::Dir(p) => p.file_name().map_or_else(|| "文件系统".into(), |n| n.to_string_lossy().into_owned()),
        }
    }
    pub fn text(&self) -> String { match self { Loc::Net(u) => u.clone(), Loc::Trash => "trash:///".into(), Loc::Recent => "recent:///".into(), Loc::Dir(p) => p.display().to_string() } }
    /// Whether its files are real ones, to copy and change.
    pub fn real(&self) -> bool { matches!(self, Loc::Dir(_) | Loc::Recent) }
}

pub struct Tab {
    pub id: u64,
    pub loc: Loc,
    pub back: Vec<Loc>,
    pub forward: Vec<Loc>,
    /// Everything in the folder, or what a search found.
    pub entries: Vec<Entry>,
    pub shown: Vec<usize>,
    pub selected: HashSet<PathBuf>,
    /// Where Shift extends the selection from, and where the arrow keys are.
    pub anchor: Option<PathBuf>,
    pub cursor: Option<PathBuf>,
    pub loading: bool,
    pub error: Option<String>,
    pub free: Option<u64>,
    pub search: Option<TextEdit>,
    trash: Vec<TrashItem>,
    /// Newest request; older answers are dropped.
    serial: u64,
    stop: Arc<AtomicBool>,
    watch: Option<i32>,
    /// When the folder may be read again after a change, and whether one is waiting.
    rest: Option<Instant>,
    stale: bool,
    asked: Option<Instant>,
    /// To select once it's listed.
    reveal: Vec<PathBuf>,
}

pub struct Job { pub id: u64, pub label: &'static str, /** The file it's about, or how many. */ pub what: String, pub progress: Arc<Progress> }

pub enum Undo { Move(Vec<(PathBuf, PathBuf)>), Made(Vec<PathBuf>), Trash(Vec<ops::TrashItem>), /** Steps that belong together, in the order they were done. */ All(Vec<Undo>) }
impl Undo {
    fn is_empty(&self) -> bool { match self { Undo::Move(v) => v.is_empty(), Undo::Made(v) => v.is_empty(), Undo::Trash(v) => v.is_empty(), Undo::All(v) => v.iter().all(Undo::is_empty) } }
    /// Where the things of this step are now.
    fn places(&self) -> Vec<PathBuf> { match self { Undo::Move(v) => v.iter().map(|m| m.1.clone()).collect(), Undo::Made(v) => v.clone(), Undo::Trash(_) => vec![], Undo::All(v) => v.iter().flat_map(Undo::places).collect() } }

    /// Takes it back. Each step's opposite is a step too.
    fn back(self, p: &Progress, errors: &mut Vec<String>) -> Undo {
        match self {
            Undo::Move(v) => {
                let mut done = vec![];
                for (from, to) in v.into_iter().rev() {
                    let (Some(dir), Some(name)) = (from.parent(), from.file_name().and_then(|n| n.to_str())) else { continue };
                    if from.symlink_metadata().is_ok() { errors.push(format!("{} 已经存在，没有移回去", from.display())); continue; }
                    if to.parent() == Some(dir) { errors.extend(ops::rename(&to, name).err().map(|e| e.to_string())); }
                    else {
                        let r = ops::transfer(Kind::Move, std::slice::from_ref(&to), dir, Conflict::KeepBoth, p);
                        errors.extend(r.errors);
                        for (_, now) in r.made { if now != from { errors.extend(ops::rename(&now, name).err().map(|e| e.to_string())); } }
                    }
                    if from.symlink_metadata().is_ok() { done.push((to, from)); }
                }
                Undo::Move(done)
            }
            Undo::Made(v) => { let (gone, e) = ops::to_trash(&v); errors.extend(e); Undo::Trash(gone) }
            Undo::Trash(v) => {
                errors.extend(ops::restore(v.clone()).err());
                Undo::Made(v.iter().map(|i| i.original_path()).filter(|p| p.symlink_metadata().is_ok()).collect())
            }
            Undo::All(v) => Undo::All(v.into_iter().rev().map(|u| u.back(p, errors)).collect()),
        }
    }
}

pub enum Dialog {
    Message(String, String),
    Rename(PathBuf, TextEdit),
    Batch { paths: Vec<PathBuf>, find: TextEdit, with: TextEdit },
    NewDir(TextEdit),
    NewFile(TextEdit, Option<PathBuf>),
    Conflict { kind: Kind, sources: Vec<PathBuf>, dir: PathBuf, names: Vec<String> },
    Delete(Vec<PathBuf>),
    /// The program asking for a name would write over this.
    Overwrite(PathBuf),
    Archive { paths: Vec<PathBuf>, name: TextEdit, format: usize, password: TextEdit },
    Unlock { paths: Vec<PathBuf>, here: bool, password: TextEdit, wrong: bool },
    Info(String, Vec<(&'static str, String)>),
    Select(TextEdit),
    NameBookmark(String, TextEdit),
    /// The list of the user's own menu entries.
    Actions,
    /// Name, command, patterns, range, submenu.
    EditAction { at: Option<usize>, action: custom::Action, fields: [TextEdit; 5], error: &'static str },
    EmptyTrash,
    Login { uri: String, user: TextEdit, password: TextEdit, wrong: bool },
    OpenWith { paths: Vec<PathBuf>, mime: &'static str, filter: TextEdit, default: bool },
    Properties { entries: Vec<Entry>, size: Option<(u64, u64)>, stop: Arc<AtomicBool> },
    Shortcuts,
    About,
}

enum Msg {
    List(u64, u64, Result<(Vec<Entry>, Vec<TrashItem>), String>, Option<u64>),
    Changed(i32),
    Interface,
    Devices(Vec<Place>),
    Mounts(Vec<Place>, Vec<Place>),
    Undone(u64, Vec<String>, Undo, bool),
    Unpacked { id: u64, made: Vec<PathBuf>, errors: Vec<String>, locked: Vec<PathBuf>, here: bool, wrong: bool },
    Packed(u64, Result<Option<PathBuf>, String>),
    Info(PathBuf, Vec<(&'static str, String)>),
    Sum((u64, u64), Arc<AtomicBool>),
    Plugged,
    Opened(u64, String, Result<Loc, Failed>, bool),
    Apps(Vec<Program>),
    Go(PathBuf),
    Error(String, String),
    Done(u64, Kind, Report),
    Trashed(u64, Vec<ops::TrashItem>, Vec<String>),
    Refresh(u64, Vec<String>),
    Size((u64, u64), Arc<AtomicBool>),
    Thumb(PathBuf, Option<std::time::SystemTime>, Option<PathBuf>),
    Pixels(Got),
}

/// What the clipboard is being read for.
pub enum Read { Files(PathBuf), Link(PathBuf), Image(PathBuf, &'static str), /** Into the text field being edited. */ Text }

#[derive(Default)]
struct Sum { paths: HashSet<PathBuf>, /** When the folders last changed, and how often a new count was asked for. */ of: (Vec<Option<std::time::SystemTime>>, u64), size: Option<(u64, u64)>, stop: Arc<AtomicBool> }

pub struct App {
    pub tabs: Vec<Tab>,
    pub cur: usize,
    pub path: TextEdit,
    pub path_focus: bool,
    pub theme: Theme,
    /// The next frame waits for its icons, so none is drawn without them.
    pub new_icons: bool,
    pub prefs: Prefs,
    pub special: Vec<(PathBuf, &'static str, &'static str)>,
    pub places: Vec<Place>,
    pub devices: Vec<Place>,
    pub phones: Vec<Place>,
    /// Connected network places.
    pub shares: Vec<Place>,
    pub custom: Vec<custom::Action>,
    pub shift: bool,
    said: Option<(&'static str, Instant)>,
    sum: RefCell<Sum>,
    pub apps: Arc<Vec<Program>>,
    pub menu: Option<Menu>,
    /// Set when the window is there to choose files for another program.
    pub choose: Option<Choose>,
    pub dialog: Option<Dialog>,
    pub jobs: Vec<Job>,
    /// Whether the list of running jobs is open.
    pub jobs_open: bool,
    pub cut: HashSet<PathBuf>,
    pub undo: Vec<Undo>,
    pub redo: Vec<Undo>,
    pub drop_on: Option<PathBuf>,
    /// Rubber band in content points: x0, y0, x1, y1.
    pub band: Option<[f32; 4]>,
    pub band_base: HashSet<PathBuf>,
    pub cols: Cell<usize>,
    pub scale: Cell<f32>,
    /// Counts new arrangements, so what's worked out from one can be kept.
    pub arranged: u64,
    /// A row to bring into view.
    pub want_row: Option<usize>,
    pub ui: crate::input::Ui,
    pub reads: Vec<(u64, Read)>,
    icons: bowu_core::icons::Icons,
    /// Icons and previews are decoded apart, so a big photo doesn't hold up icons.
    decoders: [Pictures; 2],
    pics: RefCell<HashMap<(PathBuf, u32, bool), Rc<Pic>>>,
    asked: RefCell<HashMap<u32, (PathBuf, u32, bool)>>,
    pub frame: u64,
    thumbs: RefCell<HashMap<PathBuf, (Option<std::time::SystemTime>, Thumb)>>,
    thumb_queue: Arc<ThumbQueue>,
    /// When to look again at files on screen that were still being written.
    pub settle: Cell<Option<Instant>>,
    /// Icons by file type, whether it's a program, and size. Saves most lookups while scrolling.
    quick: RefCell<HashMap<(&'static str, bool, u32), Rc<Pic>>>,
    previewed: RefCell<HashMap<&'static str, bool>>,
    recount: u64,
    /// Someone is about to look at the desktop's settings.
    checking: Arc<AtomicBool>,
    typed: (String, Option<Instant>),
    next: u64,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    waker: Waker,
    watcher: Watcher,
    theme_watch: [Option<i32>; 2],
}

type ThumbJob = (PathBuf, Option<std::time::SystemTime>, &'static str);
/// Previews still to make, and how many threads are making them.
#[derive(Default)]
struct ThumbQueue(std::sync::Mutex<(Vec<ThumbJob>, usize)>);

enum Thumb { Wait, None, File(PathBuf) }

/// A decoded picture, and the last frame it was in. None while it's on its way or can't be had.
struct Pic { pixels: RefCell<Option<Rc<Pixels>>>, used: Cell<u64>, icon: bool }

/// Where something from the command line leads. A file opens its folder with the file selected.
fn place(a: &std::ffi::OsStr) -> (Loc, Vec<PathBuf>) {
    match a.to_str() {
        Some(a) if a.starts_with("trash:") => return (Loc::Trash, vec![]),
        Some(a) if a.starts_with("recent:") => return (Loc::Recent, vec![]),
        _ => {}
    }
    let d = a.to_str().and_then(bowu_core::from_uri).unwrap_or_else(|| a.into());
    let d = std::path::absolute(&d).unwrap_or(d);
    match d.parent() { Some(p) if d.is_file() => (Loc::Dir(p.into()), vec![d.clone()]), _ => (Loc::Dir(d), vec![]) }
}

impl App {
    pub fn new(theme: Theme, waker: Waker, choose: Option<Choose>, places: Vec<std::ffi::OsString>) -> Self {
        let (tx, rx) = channel();
        let (w, t) = (waker.clone(), tx.clone());
        let watcher = Watcher::new(move |wd| { t.send(Msg::Changed(wd)).ok(); w.wake(); });
        let config = bowu_core::config_dir();
        let theme_watch = [watcher.add(&config.join("gtk-3.0")), watcher.add(&config.join("dconf"))];
        let decoders = [(); 2].map(|()| { let (t, w) = (tx.clone(), waker.clone()); Pictures::new(move |g| { t.send(Msg::Pixels(g)).ok(); w.wake(); }) });
        decoders[0].prepare();
        let special = places::special_dirs();
        let mut s = App {
            tabs: vec![], cur: 0, path: TextEdit::new(""), path_focus: false, icons: bowu_core::icons::Icons::new(&theme.icon_theme), theme, new_icons: true, prefs: if choose.is_some() { Prefs::load_chooser() } else { Prefs::load() },
            places: places::places(&special), special, devices: vec![], phones: vec![], shares: vec![], custom: custom::load(), shift: false, said: None, sum: RefCell::default(), apps: Arc::default(), menu: None, choose, dialog: None, jobs: vec![], jobs_open: false,
            cut: HashSet::new(), undo: vec![], redo: vec![], drop_on: None, band: None, band_base: HashSet::new(),
            cols: Cell::new(1), scale: Cell::new(1.0), arranged: 0, want_row: None, ui: Default::default(), reads: vec![], decoders, pics: RefCell::default(), asked: RefCell::default(), frame: 0, thumbs: RefCell::default(),
            thumb_queue: Arc::default(), settle: Cell::default(), quick: RefCell::default(), previewed: RefCell::default(), recount: 0, checking: Arc::default(), typed: (String::new(), None), next: 0, tx, rx, waker, watcher, theme_watch,
        };
        if let Some(c) = &s.choose {
            let dir = c.request.folder.clone().into_iter().chain(bowu_core::from_uri(&s.prefs.folder)).find(|d| d.is_dir()).unwrap_or_else(bowu_core::home);
            s.open_tab(Loc::Dir(dir));
            return s;
        }
        if places.is_empty() && s.restore_tabs() { return s; }
        let mut v = places.iter().map(|a| place(a));
        let (loc, reveal) = v.next().unwrap_or_else(|| (Loc::Dir(bowu_core::home()), vec![]));
        s.open_tab(loc);
        // A small folder has been read by now.
        s.tabs[0].reveal = reveal;
        s.apply_reveal(0);
        // Only the front one is read now.
        for (loc, reveal) in v { let t = Tab { reveal, ..s.new_tab(loc) }; s.tabs.push(t); }
        s
    }

    /// Opens last time's tabs. Only the front one is read now.
    fn restore_tabs(&mut self) -> bool {
        let Ok(text) = std::fs::read_to_string(tabs_file()) else { return false };
        let mut front = 0;
        for l in text.lines() {
            let (on, u) = l.strip_prefix('*').map_or((false, l), |u| (true, u));
            let loc = if u == "trash:///" { Loc::Trash } else if u == "recent:///" { Loc::Recent } else { match bowu_core::from_uri(u) { Some(p) if remote::is_remote(&p) || p.is_dir() => Loc::Dir(p), None if u.contains("://") => Loc::Net(u.into()), _ => continue } };
            if on { front = self.tabs.len(); }
            let t = self.new_tab(loc);
            self.tabs.push(t);
        }
        if self.tabs.is_empty() { return false; }
        self.switch(front);
        true
    }

    pub fn save_tabs(&self) {
        if self.choose.is_some() { return; }
        let s: String = self.tabs.iter().enumerate().map(|(i, t)| format!("{}{}\n", if i == self.cur { "*" } else { "" }, match &t.loc { Loc::Dir(p) => bowu_core::to_uri(p), l => l.text() })).collect();
        std::fs::create_dir_all(tabs_file().parent().unwrap()).and_then(|()| std::fs::write(tabs_file(), s)).ok();
    }

    pub fn setup(&mut self) {
        self.refresh_devices();
        let (tx, w) = (self.tx.clone(), self.waker.clone());
        places::watch_devices(move || { tx.send(Msg::Plugged).ok(); w.wake(); });
        if self.choose.is_none() { self.spawn(|| Some(Msg::Apps(apps::installed()))); }
        self.spawn(|| theme::refresh_interface().then_some(Msg::Interface));
    }

    fn spawn(&self, f: impl FnOnce() -> Option<Msg> + Send + 'static) {
        let (tx, w) = (self.tx.clone(), self.waker.clone());
        std::thread::spawn(move || if let Some(m) = f() { tx.send(m).ok(); w.wake(); });
    }

    pub fn refresh_devices(&self) {
        self.spawn(|| Some(Msg::Devices(places::devices())));
        self.spawn(|| { let (p, s) = remote::mounts(); Some(Msg::Mounts(p, s)) });
    }

    pub fn tab(&self) -> &Tab { &self.tabs[self.cur] }
    pub fn tab_mut(&mut self) -> &mut Tab { &mut self.tabs[self.cur] }
    /// The folder on screen, unless it's the trash.
    pub fn dir(&self) -> Option<PathBuf> { match &self.tab().loc { Loc::Dir(p) => Some(p.clone()), _ => None } }

    // Navigation

    fn new_tab(&mut self, loc: Loc) -> Tab {
        self.next += 1;
        Tab {
            id: self.next, loc, back: vec![], forward: vec![], entries: vec![], shown: vec![], selected: HashSet::new(), anchor: None, cursor: None,
            loading: false, error: None, free: None, search: None, trash: vec![], serial: 0, stop: Arc::default(), watch: None, rest: None, stale: false, asked: None, reveal: vec![],
        }
    }

    pub fn open_tab(&mut self, loc: Loc) {
        if self.choose.is_some() && !self.tabs.is_empty() { return self.go(loc); }
        let at = (self.cur + 1).min(self.tabs.len());
        let t = self.new_tab(loc);
        self.tabs.insert(at, t);
        self.cur = at;
        self.load(true);
    }

    pub fn close_tab(&mut self, i: usize, tx: &mut Tx) {
        if self.choose.is_some() { return self.leave(); }
        if self.tabs.len() == 1 { self.save_tabs(); tx.close(); return; }
        let t = self.tabs.remove(i);
        t.stop.store(true, Relaxed);
        self.unwatch(t.watch);
        if self.cur > i || self.cur == self.tabs.len() { self.cur -= 1; }
        let c = self.cur;
        self.switch(c);
    }

    pub fn switch(&mut self, i: usize) {
        self.cur = i.min(self.tabs.len() - 1);
        // A restored tab that hasn't been read yet.
        if self.tab().serial == 0 { let v = std::mem::take(&mut self.tab_mut().reveal); self.load(true); self.tab_mut().reveal = v; self.apply_reveal(self.cur); } else { self.show_path(); }
        self.waker.wake();
    }

    fn show_path(&mut self) {
        self.path = TextEdit::new(&self.tab().loc.text());
        self.path_focus = false;
        self.band = None;
        self.menu = None;
    }

    /// Two tabs on the same folder share one watch.
    fn unwatch(&self, wd: Option<i32>) {
        if let Some(wd) = wd && !self.tabs.iter().any(|t| t.watch == Some(wd)) && !self.theme_watch.contains(&Some(wd)) { self.watcher.remove(wd); }
    }

    pub fn go(&mut self, loc: Loc) {
        let t = self.tab_mut();
        if t.loc != loc { let old = std::mem::replace(&mut t.loc, loc); t.back.push(old); t.forward.clear(); }
        self.load(true);
    }
    pub fn back(&mut self) {
        let t = self.tab_mut();
        if let Some(l) = t.back.pop() { let old = std::mem::replace(&mut t.loc, l); t.forward.push(old); self.load(true); }
    }
    pub fn forward(&mut self) {
        let t = self.tab_mut();
        if let Some(l) = t.forward.pop() { let old = std::mem::replace(&mut t.loc, l); t.back.push(old); self.load(true); }
    }
    pub fn up(&mut self) {
        if let Some(d) = self.dir() && let Some(p) = d.parent() {
            self.go(Loc::Dir(p.into()));
            self.tab_mut().reveal = vec![d];
            self.apply_reveal(self.cur);
        }
    }

    /// Lists the tab's folder off the UI thread. `fresh` clears what's on screen first.
    pub fn load(&mut self, fresh: bool) {
        self.next += 1;
        let serial = self.next;
        self.tab_mut().stale = false;
        if fresh {
            // Previews known from folders long left.
            if self.thumbs.borrow().len() > 5000 { self.thumbs.borrow_mut().clear(); }
            let old = self.tab_mut().watch.take();
            self.unwatch(old);
            let wd = match &self.tab().loc { Loc::Dir(p) if !remote::is_remote(p) => self.watcher.add(p), Loc::Dir(_) | Loc::Net(_) | Loc::Recent => None, Loc::Trash => self.watcher.add(&bowu_core::data_dir().join("Trash/files")) };
            let t = self.tab_mut();
            t.watch = wd;
            (t.entries, t.shown, t.search, t.error) = (vec![], vec![], None, None);
            t.free = None;
            t.selected.clear();
            (t.anchor, t.cursor) = (None, None);
            t.reveal.clear();
            self.ui.scroll = 0.0;
            self.ui.stop();
            self.show_path();
        }
        let t = self.tab_mut();
        t.stop.store(true, Relaxed);
        t.stop = Arc::default();
        (t.serial, t.loading) = (serial, true);
        t.asked = Some(Instant::now());
        let (id, loc) = (t.id, t.loc.clone());
        if fresh { self.drop_thumb_queue(); }
        self.spawn(move || {
            let free = if let Loc::Dir(p) = &loc { bowu_core::free_space(p) } else { None };
            let r = match loc {
                Loc::Net(u) => remote::list(&u).map(|v| (v, vec![])),
                Loc::Dir(p) => list::list(&p).map(|v| (v, vec![])).map_err(|e| e.to_string()),
                Loc::Recent => Ok((places::recent(), vec![])),
                Loc::Trash => ops::trash_list().map(|items| items.into_iter().filter_map(|i| {
                    let mut e = Entry::read(ops::trash_file(&i)?).ok()?;
                    e.name = i.name.to_string_lossy().into_owned();
                    Some((e, i))
                }).unzip()),
            };
            Some(Msg::List(id, serial, r, free))
        });
        // Most folders are read in a few milliseconds: waiting that long saves an empty frame.
        if fresh {
            let until = Instant::now() + Duration::from_millis(40);
            while self.tab().loading && let Ok(m) = self.rx.recv_timeout(until.saturating_duration_since(Instant::now())) { self.handle(m); }
        }
    }

    /// Previews of a folder that was left aren't worth making. They're asked for again on return.
    fn drop_thumb_queue(&self) {
        let old = std::mem::take(&mut self.thumb_queue.0.lock().unwrap().0);
        for (p, ..) in old { self.thumbs.borrow_mut().remove(&p); }
    }

    pub fn search(&mut self) {
        let Loc::Dir(dir) = self.tab().loc.clone() else { self.arrange(self.cur); return };
        let q = self.tab().search.as_ref().map(|e| e.text.trim().to_lowercase()).unwrap_or_default();
        if q.is_empty() { self.load(false); return; }
        self.next += 1;
        let (serial, hidden) = (self.next, self.prefs.hidden);
        let t = self.tab_mut();
        t.stop.store(true, Relaxed);
        t.stop = Arc::default();
        (t.serial, t.loading) = (serial, true);
        t.selected.clear();
        let (id, stop) = (t.id, t.stop.clone());
        self.spawn(move || {
            // Lets a fast typist finish.
            std::thread::sleep(Duration::from_millis(120));
            let (mut queue, mut found) = (std::collections::VecDeque::from([dir]), vec![]);
            while let Some(d) = queue.pop_front() {
                for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                    if stop.load(Relaxed) { return None; }
                    let name = e.file_name().to_string_lossy().to_lowercase();
                    if !hidden && name.starts_with('.') { continue; }
                    if e.file_type().is_ok_and(|t| t.is_dir()) { queue.push_back(e.path()); }
                    if name.contains(&q) && let Ok(e) = Entry::read(e.path()) { found.push(e); }
                }
                if found.len() >= 5000 { break; }
            }
            Some(Msg::List(id, serial, Ok((found, vec![])), None))
        });
    }

    /// Sorts and filters a tab's entries again.
    pub fn arrange(&mut self, i: usize) {
        let p = self.prefs.clone();
        self.arranged += 1;
        let t = &mut self.tabs[i];
        // These keep their order, newest first.
        if !matches!(t.loc, Loc::Trash | Loc::Recent) { list::sort(&mut t.entries, p.sort, p.desc); }
        let q = if !matches!(t.loc, Loc::Dir(_)) { t.search.as_ref().map(|e| e.text.to_lowercase()) } else { None };
        t.shown = (0..t.entries.len()).filter(|&i| {
            let e = &t.entries[i];
            self.choose.as_ref().is_none_or(|c| c.shows(e) && (c.usable(e) || t.search.is_none())) && (p.hidden || matches!(t.loc, Loc::Trash | Loc::Recent) || !e.hidden()) && q.as_ref().is_none_or(|q| e.name.to_lowercase().contains(q.as_str()))
        }).collect();
        let there: HashSet<&PathBuf> = t.shown.iter().map(|&i| &t.entries[i].path).collect();
        t.selected.retain(|p| there.contains(p));
    }

    fn arrange_all(&mut self) { for i in 0..self.tabs.len() { self.arrange(i); } }

    fn apply_reveal(&mut self, i: usize) {
        let t = &mut self.tabs[i];
        let hit: Vec<PathBuf> = t.shown.iter().map(|&i| &t.entries[i].path).filter(|p| t.reveal.contains(p)).cloned().collect();
        if hit.is_empty() { return; }
        t.reveal.clear();
        t.cursor = hit.first().cloned();
        t.anchor = t.cursor.clone();
        t.selected = hit.into_iter().collect();
    }

    // Selection

    pub fn shown(&self) -> impl Iterator<Item = &Entry> { let t = self.tab(); t.shown.iter().map(|&i| &t.entries[i]) }
    pub fn chosen(&self) -> Vec<Entry> { let t = self.tab(); self.shown().filter(|e| t.selected.contains(&e.path)).cloned().collect() }
    pub fn chosen_paths(&self) -> Vec<PathBuf> { self.chosen().into_iter().map(|e| e.path).collect() }

    pub fn click(&mut self, p: &Path, ctrl: bool, shift: bool) {
        let (mut ctrl, mut shift) = (ctrl, shift);
        if let Some(c) = &self.choose {
            if !c.multiple() { (ctrl, shift) = (false, false); }
            let Some(e) = self.shown().find(|e| e.path == p) else { return };
            // The arrow keys still get past it.
            if !c.usable(e) { let t = self.tab_mut(); t.selected.clear(); (t.cursor, t.anchor) = (Some(p.into()), None); return; }
            // Saving over a file takes its name.
            if c.saves() && !e.is_dir { let n = e.name.clone(); self.choose.as_mut().unwrap().name = TextEdit::new(&n); }
        }
        let order: Vec<PathBuf> = if shift { self.shown().map(|e| e.path.clone()).collect() } else { vec![] };
        let t = self.tab_mut();
        if shift && let Some(a) = &t.anchor && let (Some(a), Some(b)) = (order.iter().position(|x| x == a), order.iter().position(|x| x == p)) {
            if !ctrl { t.selected.clear(); }
            t.selected.extend(order[a.min(b)..=a.max(b)].iter().cloned());
            self.keep_usable();
            self.tab_mut().cursor = Some(p.into());
            return;
        } else if ctrl {
            if !t.selected.remove(p) { t.selected.insert(p.into()); }
            (t.anchor, t.cursor) = (Some(p.into()), Some(p.into()));
            return self.keep_usable();
        } else {
            t.selected = HashSet::from([p.to_owned()]);
            t.anchor = Some(p.into());
        }
        t.cursor = Some(p.into());
    }

    pub fn move_cursor(&mut self, by: isize, shift: bool, tx: &mut Tx) {
        let n = self.tab().shown.len();
        if n == 0 { return; }
        let at = self.tab().cursor.as_ref().and_then(|c| self.shown().position(|e| e.path == *c));
        let to = at.map_or(if by == isize::MAX / 2 || (by < 0 && by != isize::MIN / 2) { n - 1 } else { 0 }, |a| a.saturating_add_signed(by).min(n - 1));
        let p = self.shown().nth(to).unwrap().path.clone();
        self.click(&p, false, shift);
        self.want_row = Some(to);
        tx.redraw();
    }

    pub fn select_all(&mut self) { if self.choose.as_ref().is_some_and(|c| !c.multiple()) { return; } let all = self.shown().map(|e| e.path.clone()).collect(); self.tab_mut().selected = all; self.keep_usable(); }
    /// Drops what the program asking can't have.
    pub fn keep_usable(&mut self) {
        let Some(c) = &self.choose else { return };
        let t = self.tab();
        // Folders beside files wouldn't be handed over, so they don't look as if they were.
        let files = !c.folders() && self.shown().any(|e| !e.is_dir && t.selected.contains(&e.path));
        let not: Vec<PathBuf> = self.shown().filter(|e| !c.usable(e) || files && e.is_dir).map(|e| e.path.clone()).collect();
        for p in not { self.tab_mut().selected.remove(&p); }
    }
    pub fn invert(&mut self) { let v = self.shown().filter(|e| !self.tab().selected.contains(&e.path)).map(|e| e.path.clone()).collect(); self.tab_mut().selected = v; self.keep_usable(); }

    pub fn type_ahead(&mut self, s: &str) {
        if self.typed.1.is_none_or(|t| t.elapsed() > Duration::from_millis(900)) { self.typed.0.clear(); }
        self.typed.0.push_str(&s.to_lowercase());
        self.typed.1 = Some(Instant::now());
        let hit = self.shown().enumerate().find(|(_, e)| e.name.to_lowercase().starts_with(&self.typed.0)).map(|(i, e)| (i, e.path.clone()));
        if let Some((i, p)) = hit { self.click(&p, false, false); self.want_row = Some(i); }
    }

    // Files

    fn fail(&mut self, title: &str, body: impl Into<String>) { self.dialog = Some(Dialog::Message(title.into(), body.into())); }
    fn check(&mut self, title: &str, r: Result<(), String>) { if let Err(e) = r { self.fail(title, e); } }

    /// What a double click does. `launch` always hands files to their program, even archives.
    pub fn open(&mut self, e: &Entry, launch: bool) {
        if let Loc::Net(_) = self.tab().loc { self.open_place(&Target::Remote(e.path.to_string_lossy().into_owned()), false); }
        else if self.tab().loc == Loc::Trash { self.properties(vec![e.clone()]); }
        else if e.is_dir { self.go(Loc::Dir(e.path.clone())); }
        else if self.choose.is_some() { if self.usable(e) { self.click(&e.path, false, false); self.accept(); } }
        else if !launch && archive::is_archive(e.mime) { self.extract(vec![e.path.clone()], false, None); }
        else if actions::program(e) { let r = actions::start(&e.path); self.report(r); }
        else if archive::is_archive(e.mime) && !self.apps.is_empty() && apps::for_mime(&self.apps, e.mime).is_empty() {
            let mut filter = TextEdit::new("");
            filter.focused = true;
            self.dialog = Some(Dialog::OpenWith { mime: e.mime, paths: vec![e.path.clone()], filter, default: false });
        }
        else { self.check("打不开文件", apps::open(std::slice::from_ref(&e.path))); }
    }

    pub fn open_chosen(&mut self, launch: bool) {
        let v = self.chosen();
        if let [one] = &v[..] { self.open(one, launch); return; }
        if self.choose.is_some() { return self.accept(); }
        if self.tab().loc == Loc::Trash { return; }
        let (dirs, files): (Vec<_>, Vec<_>) = v.into_iter().partition(|e| e.is_dir);
        for d in dirs { self.open_tab(Loc::Dir(d.path)); }
        // Each opens in the default app for its own type.
        let (packed, files): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| !launch && archive::is_archive(f.mime));
        self.extract(packed.into_iter().map(|f| f.path).collect(), false, None);
        for f in files { self.check("打不开文件", apps::open(&[f.path])); }
    }

    pub fn open_place(&mut self, t: &Target, new_tab: bool) {
        match t.clone() {
            Target::Dir(p) => if new_tab { self.open_tab(Loc::Dir(p)) } else { self.go(Loc::Dir(p)) },
            Target::Trash => if new_tab { self.open_tab(Loc::Trash) } else { self.go(Loc::Trash) },
            Target::Recent => if new_tab { self.open_tab(Loc::Recent) } else { self.go(Loc::Recent) },
            Target::Remote(u) => self.connect(u, None, new_tab),
            Target::Device(d) => self.spawn(move || Some(places::mount(&d).map_or_else(|e| Msg::Error("挂载失败".into(), e), Msg::Go))),
        }
    }

    fn connect(&mut self, uri: String, login: Option<(String, String)>, new_tab: bool) {
        let (id, _) = self.job("正在连接");
        self.spawn(move || {
            let r = remote::open(&uri, login.as_ref().map(|(u, p)| (u.as_str(), p.as_str())));
            Some(Msg::Opened(id, uri, r.map(|o| match o { Opened::Dir(p) => Loc::Dir(p), Opened::Listing(u) => Loc::Net(u) }), new_tab))
        });
    }

    pub fn eject(&mut self, device: String, mount: &Path) {
        for i in 0..self.tabs.len() {
            if matches!(&self.tabs[i].loc, Loc::Dir(p) if p.starts_with(mount)) { let cur = self.cur; self.cur = i; self.go(Loc::Dir(bowu_core::home())); self.switch(cur); }
        }
        self.spawn(move || Some(match places::unmount(&device) { Ok(()) => Msg::Plugged, Err(e) => Msg::Error("卸载失败".into(), e) }));
    }

    /// From the path bar: a folder, a file, or an address.
    pub fn go_text(&mut self) {
        let s = self.path.text.trim().to_owned();
        if s.starts_with("trash:") && self.choose.is_none() { self.go(Loc::Trash); return; }
        if s.starts_with("recent:") { self.go(Loc::Recent); return; }
        let p = bowu_core::from_uri(&s).unwrap_or_else(|| match s.strip_prefix('~') {
            Some(r) if r.is_empty() || r.starts_with('/') => bowu_core::home().join(r.trim_start_matches('/')),
            _ => PathBuf::from(&s),
        });
        if s.contains("://") && !s.starts_with("file:") { self.open_place(&Target::Remote(s), false); }
        else if p.is_dir() {
            let p = if p.is_absolute() { p } else { self.dir().unwrap_or_default().join(p) };
            self.go(Loc::Dir(p));
        } else if p.is_file() && self.choose.is_some() { self.point_at(&[p]); }
        else if p.is_file() { self.check("打不开文件", apps::open(&[p])); self.show_path(); }
        else { self.fail("找不到这个位置", s); }
    }

    pub fn copy(&mut self, cut: bool, tx: &mut Tx) {
        let v = self.chosen_paths();
        if v.is_empty() || !self.tab().loc.real() { return; }
        let uris: Vec<String> = v.iter().map(|p| bowu_core::to_uri(p)).collect();
        let text: Vec<String> = v.iter().map(|p| p.display().to_string()).collect();
        let mut f = vec![("x-special/gnome-copied-files".to_owned(), format!("{}\n{}", if cut { "cut" } else { "copy" }, uris.join("\n")).into_bytes()), ("text/uri-list".to_owned(), format!("{}\r\n", uris.join("\r\n")).into_bytes())];
        f.extend(["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"].map(|m| (m.to_owned(), text.join("\n").into_bytes())));
        tx.copy(f);
        self.cut = if cut { v.into_iter().collect() } else { HashSet::new() };
    }

    /// Reads the first of these the clipboard has.
    fn read(&mut self, kinds: &[&str], what: Read, tx: &mut Tx) -> bool {
        let all = tx.formats();
        let Some(m) = kinds.iter().find(|k| all.iter().any(|a| a == *k)) else { return false };
        let id = tx.read(m);
        self.reads.push((id, what));
        true
    }
    pub fn paste(&mut self, dir: PathBuf, tx: &mut Tx) { if !self.read(&["x-special/gnome-copied-files", "text/uri-list"], Read::Files(dir.clone()), tx) { self.paste_image(dir, tx); } }
    pub fn paste_link(&mut self, dir: PathBuf, tx: &mut Tx) { self.read(&["text/uri-list", "x-special/gnome-copied-files"], Read::Link(dir), tx); }
    pub fn paste_text(&mut self, tx: &mut Tx) { self.read(&["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"], Read::Text, tx); }

    /// The clipboard's answer. Returns text meant for a text field.
    pub fn pasted(&mut self, id: u64, data: Option<Vec<u8>>) -> Option<String> {
        let what = self.reads.swap_remove(self.reads.iter().position(|r| r.0 == id)?).1;
        let text = |d: Option<Vec<u8>>| String::from_utf8_lossy(&d.unwrap_or_default()).into_owned();
        match what {
            Read::Files(dir) => self.paste_uris(&text(data), dir),
            Read::Link(dir) => self.link_uris(&text(data), dir),
            Read::Text => return Some(text(data)),
            Read::Image(dir, ending) => {
                let Some(d) = data.filter(|d| !d.is_empty()) else { self.fail("粘贴失败", "剪贴板里的图片读不出来，请重新复制一次。"); return None };
                let name = format!("图片_{}.{ending}", bowu_core::local(std::time::SystemTime::now(), "_", true).replace(':', "-"));
                match ops::save_new(&dir, &name, &d) {
                    Ok(p) => { self.did(Undo::Made(vec![p.clone()])); self.tab_mut().reveal = vec![p]; self.load(false); }
                    Err(e) => self.fail("粘贴失败", e.to_string()),
                }
            }
        }
        None
    }
    fn link_uris(&mut self, s: &str, dir: PathBuf) { self.transfer(Kind::Link, s.lines().filter_map(|l| bowu_core::from_uri(l.trim())).collect(), dir); }

    /// Saves a copied picture as a file.
    pub fn paste_image(&mut self, dir: PathBuf, tx: &mut Tx) {
        const KINDS: [(&str, &str); 8] = [("image/png", "png"), ("image/jpeg", "jpg"), ("image/webp", "webp"), ("image/gif", "gif"), ("image/svg+xml", "svg"), ("image/avif", "avif"), ("image/tiff", "tif"), ("image/bmp", "bmp")];
        let all = tx.formats();
        if let Some((mime, ending)) = KINDS.into_iter().find(|k| all.iter().any(|a| a == k.0)) { self.read(&[mime], Read::Image(dir, ending), tx); }
    }

    /// Opens the folder menu once it's known what can be pasted, so it never changes on screen.
    pub fn background_menu(&mut self, x: f32, y: f32, tx: &mut Tx) {
        self.tab_mut().selected.clear();
        let v = crate::menu::background(self, &tx.formats());
        self.open_menu(x, y, v);
    }

    fn paste_uris(&mut self, s: &str, dir: PathBuf) {
        let kind = if s.lines().next() == Some("cut") { Kind::Move } else { Kind::Copy };
        let v: Vec<PathBuf> = s.lines().filter_map(|l| bowu_core::from_uri(l.trim())).collect();
        if kind == Kind::Move { self.cut.clear(); }
        self.transfer(kind, v, dir);
    }

    pub fn dropped(&mut self, files: &[PathBuf], dir: PathBuf, tx: &mut Tx) {
        if self.choose.is_some() { return self.point_at(files); }
        let (own, m) = (std::mem::take(&mut self.ui.over_own), tx.mods());
        self.drop_on = None;
        // Let go where the drag began.
        if own && !m.ctrl && files.iter().all(|f| f.parent() == Some(&dir) || *f == dir) { return; }
        let kind = if m.alt { Kind::Link } else if own && !m.ctrl && same_disk(files, &dir) { Kind::Move } else { Kind::Copy };
        self.transfer(kind, files.to_vec(), dir);
    }

    /// Asks first when names are taken.
    pub fn transfer(&mut self, kind: Kind, sources: Vec<PathBuf>, dir: PathBuf) {
        if sources.is_empty() { return; }
        let names = if kind == Kind::Link { vec![] } else { ops::conflicts(&sources, &dir) };
        if names.is_empty() { self.start(kind, sources, dir, Conflict::KeepBoth); } else { self.dialog = Some(Dialog::Conflict { kind, sources, dir, names }); }
    }

    fn job_for(&mut self, label: &'static str, v: &[PathBuf]) -> (u64, Arc<Progress>) {
        let r = self.job(label);
        self.jobs.last_mut().unwrap().what = if let [p] = v { p.file_name().unwrap_or_default().to_string_lossy().into_owned() } else { format!("{} 项", v.len()) };
        r
    }

    fn job(&mut self, label: &'static str) -> (u64, Arc<Progress>) {
        self.next += 1;
        let progress = Arc::<Progress>::default();
        self.jobs.push(Job { id: self.next, label, what: String::new(), progress: progress.clone() });
        (self.next, progress)
    }

    pub fn start(&mut self, kind: Kind, sources: Vec<PathBuf>, dir: PathBuf, how: Conflict) {
        let (id, p) = self.job_for(match kind { Kind::Copy => "正在复制", Kind::Move => "正在移动", Kind::Link => "正在创建链接" }, &sources);
        self.spawn(move || Some(Msg::Done(id, kind, ops::transfer(kind, &sources, &dir, how, &p))));
    }

    pub fn trash(&mut self) {
        if self.choose.is_some() { return; }
        let v = self.chosen_paths();
        if v.is_empty() || matches!(self.tab().loc, Loc::Net(_)) { return; }
        if self.tab().loc == Loc::Trash { self.dialog = Some(Dialog::Delete(v)); return; }
        let (id, _) = self.job_for("正在移到回收站", &v);
        self.spawn(move || { let (v, e) = ops::to_trash(&v); Some(Msg::Trashed(id, v, e)) });
    }

    pub fn delete(&mut self, v: Vec<PathBuf>) {
        let items = self.trash_items(&v);
        let in_trash = self.tab().loc == Loc::Trash;
        let (id, _) = self.job("正在删除");
        self.spawn(move || Some(Msg::Refresh(id, if in_trash { ops::purge(items).err().into_iter().collect() } else { ops::delete(&v) })));
    }

    fn trash_items(&self, v: &[PathBuf]) -> Vec<TrashItem> { self.tab().trash.iter().filter(|i| ops::trash_file(i).is_some_and(|p| v.contains(&p))).cloned().collect() }

    pub fn trash_count(&self) -> usize { self.tab().trash.len() }

    pub fn restore(&mut self) {
        let items = self.trash_items(&self.chosen_paths());
        let (id, _) = self.job("正在还原");
        self.spawn(move || Some(Msg::Refresh(id, ops::restore(items).err().into_iter().collect())));
    }

    pub fn empty_trash(&mut self) {
        let (id, _) = self.job("正在清空回收站");
        self.spawn(move || Some(Msg::Refresh(id, ops::trash_list().and_then(ops::purge).err().into_iter().collect())));
    }

    /// Remembers something to undo. What was undone before can't be redone after it.
    fn did(&mut self, u: Undo) { if self.undo.len() >= 100 { self.undo.remove(0); } self.undo.push(u); self.redo.clear(); }

    /// Undoes the last thing, or with `back` false redoes what was undone.
    pub fn undo(&mut self, back: bool) {
        let Some(u) = (if back { &mut self.undo } else { &mut self.redo }).pop() else { return };
        let (id, p) = self.job(if back { "正在撤销" } else { "正在重做" });
        self.spawn(move || {
            let mut errors = vec![];
            let other = u.back(&p, &mut errors);
            Some(Msg::Undone(id, errors, other, back))
        });
    }

    // Archives and tools

    /// Several with the same password are asked for once.
    pub fn extract(&mut self, v: Vec<PathBuf>, here: bool, password: Option<String>) {
        if v.is_empty() { return; }
        let (id, p) = self.job_for("正在解压", &v);
        p.total.store(v.iter().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum::<u64>().max(1), Relaxed);
        self.spawn(move || {
            let (mut made, mut errors, mut locked, mut wrong) = (vec![], vec![], vec![], false);
            for a in v {
                if p.cancel.load(Relaxed) { break; }
                let (m, e) = archive::extract(&a, here, password.as_deref(), &p);
                made.extend(m);
                match e {
                    Some(archive::Failed::Password(w)) => { wrong |= w; locked.push(a); }
                    Some(archive::Failed::Other(e)) => errors.push(format!("{}：{e}", a.file_name().unwrap_or_default().to_string_lossy())),
                    None => {}
                }
            }
            Some(Msg::Unpacked { id, made, errors, locked, here, wrong })
        });
    }

    pub fn archive_dialog(&mut self) {
        let v = self.chosen();
        let (Some(first), Some(dir)) = (v.first(), self.dir()) else { return };
        let name = if v.len() > 1 { Loc::Dir(dir).title() } else if first.is_dir { first.name.clone() } else { first.path.file_stem().unwrap_or_default().to_string_lossy().into_owned() };
        let mut e = TextEdit::new(&name);
        e.focused = true;
        e.set_selection(0, name.len());
        let can = archive::formats();
        let format = if can.contains(&self.prefs.format) { self.prefs.format } else { can.first().copied().unwrap_or(0) };
        self.dialog = Some(Dialog::Archive { paths: v.into_iter().map(|e| e.path).collect(), name: e, format, password: TextEdit::new("").secure() });
    }

    /// Runs something that makes a new file from each selected one.
    pub fn convert(&mut self, label: &'static str, f: impl FnOnce(&[PathBuf], &Progress) -> Report + Send + 'static) {
        let v = self.chosen_paths();
        if v.is_empty() { return; }
        let (id, p) = self.job_for(label, &v);
        self.spawn(move || Some(Msg::Done(id, Kind::Copy, f(&v, &p))));
    }

    pub fn tool(&mut self, t: Tool) {
        let v = self.chosen_paths();
        match t {
            Tool::Terminal => if let Some(d) = v.first().cloned().or_else(|| self.dir()) { let r = actions::open_terminal(&d); self.report(r); },
            Tool::Code | Tool::Winc => {
                let v = if v.is_empty() { self.dir().into_iter().collect() } else { v };
                let r = apps::spawn(if t == Tool::Code { let mut c = std::process::Command::new("code"); c.arg("--"); c } else { std::process::Command::new("winc") }.args(v));
                self.report(r);
            }
            Tool::Png => self.convert("正在转换图片", actions::to_png),
            Tool::Info => if let Some(p) = v.into_iter().next() { self.spawn(move || Some(match actions::probe(&p) { Ok(i) => Msg::Info(p, i.lines), Err(e) => Msg::Error("读不出多媒体信息".into(), e) })); },
            Tool::Own => { let (id, _) = self.job("正在更改所有者"); self.spawn(move || Some(Msg::Refresh(id, actions::take_ownership(&v)))); }
            Tool::CopyPath | Tool::Compress | Tool::Gif => {}
        }
    }

    // Sidebar

    /// Every section with all it could show.
    pub fn sections(&self) -> [(&'static str, &'static str, Vec<Place>); 3] {
        let one = |label: &str, icon, target| Place { label: label.into(), icon, target, eject: None };
        let mut devices = vec![one("文件系统", "drive-harddisk-system-symbolic", Target::Dir("/".into()))];
        let places = self.places.iter().filter(|p| self.choose.is_none() || p.target != Target::Trash).cloned().collect();
        devices.extend(self.devices.iter().chain(&self.phones).cloned());
        let mut net = vec![one("浏览网络", "network-workgroup-symbolic", Target::Remote("network:///".into()))];
        net.extend(self.shares.iter().cloned());
        [("位置", "folder-symbolic", places), ("设备", "drive-harddisk-symbolic", devices), ("网络", "network-workgroup-symbolic", net)]
    }

    pub fn show_place(&mut self, key: &str) {
        let h = &mut self.prefs.hide;
        if h.iter().any(|k| k == key) { h.retain(|k| k != key); } else { h.push(key.into()); }
        self.prefs.save();
    }

    /// Reads everything again: the folder, previews that failed, drives and the user's actions.
    pub fn refresh(&mut self) {
        self.recount += 1;
        self.thumbs.borrow_mut().retain(|_, t| !matches!(t.1, Thumb::None));
        self.places = places::places(&self.special);
        self.custom = custom::load();
        if self.tab().search.as_ref().is_some_and(|q| !q.text.trim().is_empty()) { self.search(); } else { self.load(false); }
        self.refresh_devices();
        self.note("已刷新");
    }

    /// Says something in the status bar for a moment.
    pub fn note(&mut self, s: &'static str) { self.said = Some((s, Instant::now() + Duration::from_millis(1500))); }

    pub fn show_in_folder(&mut self, p: PathBuf) {
        let Some(d) = p.parent() else { return };
        self.go(Loc::Dir(d.into()));
        self.tab_mut().reveal = vec![p];
        self.apply_reveal(self.cur);
    }

    pub fn select_dialog(&mut self) {
        if !self.allows(&crate::menu::Cmd::SelectBy) { return; }
        let mut e = TextEdit::new("*");
        e.focused = true;
        e.set_selection(0, 1);
        self.dialog = Some(Dialog::Select(e));
    }

    /// Bytes and items in the selected folders, once known. Asking starts counting.
    pub fn folder_size(&self) -> Option<(u64, u64)> {
        let (t, mut sum) = (self.tab(), self.sum.borrow_mut());
        // A busy folder is read again and again, which says nothing about the ones inside.
        let of = (self.shown().filter(|e| e.is_dir && t.selected.contains(&e.path)).map(|e| e.modified).collect(), self.recount);
        if sum.paths == t.selected && (sum.of == of || sum.size.is_none()) { return sum.size; }
        let old = if sum.paths == t.selected { sum.size } else { None };
        sum.stop.store(true, Relaxed);
        *sum = Sum { paths: t.selected.clone(), of, size: old, stop: Arc::default() };
        let (dirs, stop) = (self.shown().filter(|e| e.is_dir && t.selected.contains(&e.path)).map(|e| e.path.clone()).collect::<Vec<_>>(), sum.stop.clone());
        self.spawn(move || {
            // Someone moving through folders with the arrow keys doesn't stop at each.
            std::thread::sleep(Duration::from_millis(120));
            let s = dirs.iter().map(|p| ops::total_size(p, &stop)).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1.saturating_sub(1)));
            (!stop.load(Relaxed)).then_some(Msg::Sum(s, stop))
        });
        old
    }

    pub fn rename_dialog(&mut self) {
        let v = self.chosen();
        if !self.tab().loc.real() { return; }
        let [e] = &v[..] else {
            if v.is_empty() { return; }
            let mut find = TextEdit::new("");
            find.focused = true;
            self.dialog = Some(Dialog::Batch { paths: v.into_iter().map(|e| e.path).collect(), find, with: TextEdit::new("") });
            return;
        };
        let mut edit = TextEdit::new(e.name.as_str());
        edit.focused = true;
        // The ending stays unselected, so typing keeps it.
        let end = if e.is_dir { e.name.len() } else { e.name.rfind('.').filter(|&i| i > 0).unwrap_or(e.name.len()) };
        edit.set_selection(0, end);
        self.dialog = Some(Dialog::Rename(e.path.clone(), edit));
    }

    fn batch(&mut self, paths: Vec<PathBuf>, new: Vec<String>) {
        let (mut done, mut errors) = (vec![], vec![]);
        let mut todo: Vec<(PathBuf, String)> = paths.into_iter().zip(new).filter(|(p, n)| p.file_name().is_none_or(|o| o.to_string_lossy() != *n)).collect();
        // A name another file is about to give up works on a later pass.
        loop {
            let before = todo.len();
            errors.clear();
            todo.retain(|(p, n)| match ops::rename(p, n) { Ok(to) => { done.push((p.clone(), to)); false } Err(e) => { errors.push(format!("{}：{e}", p.file_name().unwrap_or_default().to_string_lossy())); true } });
            if todo.is_empty() || todo.len() == before { break; }
        }
        self.tab_mut().reveal = done.iter().map(|d| d.1.clone()).collect();
        if !done.is_empty() { self.did(Undo::Move(done)); }
        self.end_job(0, errors);
        self.load(false);
    }

    pub fn new_dialog(&mut self, template: Option<PathBuf>, dir: bool) {
        if self.dir().is_none() { return; }
        let name = template.as_ref().and_then(|t| t.file_name()).map_or_else(|| if dir { "新建文件夹" } else { "新文件" }.to_owned(), |n| n.to_string_lossy().into_owned());
        let mut e = TextEdit::new(&name);
        e.focused = true;
        e.set_selection(0, if dir { name.len() } else { name.rfind('.').filter(|&i| i > 0).unwrap_or(name.len()) });
        self.dialog = Some(if dir { Dialog::NewDir(e) } else { Dialog::NewFile(e, template) });
    }

    /// The dialog's main button.
    pub fn confirm(&mut self) {
        let Some(d) = self.dialog.take() else { return };
        let made = match d {
            Dialog::Rename(p, e) => match ops::rename(&p, e.text.trim()) {
                Ok(to) => { if to != p { self.did(Undo::Move(vec![(p, to.clone())])); } Ok(to) }
                Err(x) => { self.fail("重命名失败", x.to_string()); return; }
            },
            Dialog::NewDir(e) => self.dir().map(|d| ops::new_dir(&d, e.text.trim())).unwrap_or_else(|| Err(std::io::ErrorKind::NotFound.into())).inspect(|p| self.did(Undo::Made(vec![p.clone()]))),
            Dialog::NewFile(e, t) => self.dir().map(|d| ops::new_file(&d, e.text.trim(), t.as_deref())).unwrap_or_else(|| Err(std::io::ErrorKind::NotFound.into())).inspect(|p| self.did(Undo::Made(vec![p.clone()]))),
            Dialog::Batch { paths, find, with } => { let new = batch_names(&paths, &find.text, &with.text); self.batch(paths, new); return; }
            Dialog::Delete(v) => { self.delete(v); return; }
            Dialog::Overwrite(p) => { if let Some(d) = p.parent().map(Path::to_owned) { self.settle(vec![p], &d); } return; }
            Dialog::Archive { paths, name, format, password } => {
                let Some(dir) = self.dir() else { return };
                let n = name.text.trim().to_owned();
                if let Err(e) = ops::valid_name(&n) { self.fail("压缩失败", e.to_string()); return; }
                if self.prefs.format != format { self.prefs.format = format; self.prefs.save(); }
                let (id, p) = self.job_for("正在压缩", &paths);
                self.spawn(move || Some(Msg::Packed(id, archive::create(&paths, &dir, &n, format, if archive::FORMATS[format].2 { &password.text } else { "" }, &p))));
                return;
            }
            Dialog::Unlock { paths, here, password, .. } => { self.extract(paths, here, Some(password.text.clone())); return; }
            Dialog::Select(e) => { let v = self.shown().filter(|f| custom::matches(&e.text, &f.name)).map(|f| f.path.clone()).collect(); self.tab_mut().selected = v; return; }
            Dialog::NameBookmark(u, e) => { let r = places::rename_bookmark(&u, &e.text).map_err(|e| e.to_string()); self.report(r); return; }
            Dialog::EditAction { at, mut action, fields, .. } => {
                let [name, command, patterns, range, submenu] = std::array::from_fn(|i| fields[i].text.trim().to_owned());
                if name.is_empty() || command.is_empty() { self.dialog = Some(Dialog::EditAction { at, action, fields, error: "名称和命令都要填。" }); return; }
                (action.name, action.command, action.patterns, action.range, action.submenu) = (name, command, patterns, range, submenu);
                match at.and_then(|i| self.custom.get_mut(i)) { Some(a) => *a = action, None => self.custom.push(action) }
                self.dialog = Some(Dialog::Actions);
                self.save_actions();
                return;
            }
            Dialog::Login { uri, user, password, .. } => { self.connect(uri, Some((user.text.trim().to_owned(), password.text.clone())), false); return; }
            Dialog::EmptyTrash => { self.empty_trash(); return; }
            Dialog::Conflict { kind, sources, dir, .. } => { self.start(kind, sources, dir, Conflict::KeepBoth); return; }
            Dialog::Properties { stop, .. } => { stop.store(true, Relaxed); return; }
            _ => return,
        };
        match made {
            Ok(p) => { self.tab_mut().reveal = vec![p]; self.load(false); }
            Err(e) => self.fail("创建失败", e.to_string()),
        }
    }

    pub fn cancel(&mut self) {
        match self.dialog.take() { Some(Dialog::Properties { stop, .. }) => stop.store(true, Relaxed), Some(Dialog::EditAction { .. }) => self.dialog = Some(Dialog::Actions), _ => {} }
    }

    pub fn properties(&mut self, entries: Vec<Entry>) {
        let stop = Arc::<AtomicBool>::default();
        let (paths, st): (Vec<PathBuf>, _) = (entries.iter().map(|e| e.path.clone()).collect(), stop.clone());
        self.spawn(move || {
            let sum = paths.iter().map(|p| ops::total_size(p, &st)).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
            Some(Msg::Size(sum, st))
        });
        self.dialog = Some(Dialog::Properties { entries, size: None, stop });
    }

    pub fn set_mode(&mut self, change: impl FnOnce(u32) -> u32) {
        let Some(Dialog::Properties { entries, .. }) = &mut self.dialog else { return };
        let [e] = &mut entries[..] else { return };
        let mode = change(e.mode);
        match actions::set_mode(&e.path, mode) { Ok(()) => e.mode = mode, Err(x) => self.fail("改不了权限", x.to_string()) }
    }

    pub fn save_actions(&mut self) { if let Err(e) = custom::save(&self.custom) { self.fail("自定义动作没有保存", e.to_string()); } }
    pub fn edit_action(&mut self, at: Option<usize>) {
        let a = at.and_then(|i| self.custom.get(i).cloned()).unwrap_or_else(|| custom::Action { patterns: "*".into(), types: [true; 6], ..Default::default() });
        let mut fields = [&a.name, &a.command, &a.patterns, &a.range, &a.submenu].map(|s| TextEdit::new(&s));
        fields[0].focused = true;
        self.dialog = Some(Dialog::EditAction { at, action: a, fields, error: "" });
    }

    pub fn program(&mut self, name: &str, args: &[&std::ffi::OsStr]) {
        let r = apps::spawn(std::process::Command::new(name).args(args));
        self.check("启动失败", r);
    }
    pub fn report(&mut self, r: Result<(), String>) { self.check("启动失败", r); }

    // View settings

    pub fn zoom(&mut self, by: isize) { self.prefs.zoom = self.prefs.zoom.saturating_add_signed(by).min(ZOOM.len() - 1); self.prefs.save(); }
    pub fn set_prefs(&mut self, f: impl FnOnce(&mut Prefs)) { f(&mut self.prefs); self.prefs.save(); self.arrange_all(); }
    pub fn sort_by(&mut self, by: SortBy) { self.set_prefs(|p| if p.sort == by { p.desc = !p.desc } else { (p.sort, p.desc) = (by, false) }); }

    // Pictures

    /// A picture once it's decoded. Asking starts that.
    fn pic(&self, file: PathBuf, px: u32, mask: bool, icon: bool) -> Option<Rc<Pixels>> {
        let key = (file, px, mask);
        if let Some(p) = self.pics.borrow().get(&key) { p.used.set(self.frame); return p.pixels.borrow().clone(); }
        let id = self.ui.next_id();
        self.decoders[!icon as usize].ask(Want { id, file: key.0.clone(), px, mask });
        self.asked.borrow_mut().insert(id, key.clone());
        self.pics.borrow_mut().insert(key, Rc::new(Pic { pixels: RefCell::default(), used: Cell::new(self.frame), icon }));
        None
    }
    /// Forgets pictures that aren't on screen, once they take this much.
    pub fn trim_pictures(&self, most: usize) {
        let mut v = self.pics.borrow_mut();
        if v.values().filter_map(|p| p.pixels.borrow().as_ref().map(|p| p.data.len())).sum::<usize>() > most { v.retain(|_, p| p.used.get() == self.frame || p.pixels.borrow().is_none()); v.shrink_to_fit(); self.quick.borrow_mut().clear(); }
    }
    /// Waits a moment for icons on their way.
    pub fn await_icons(&mut self, most: Duration) {
        let until = Instant::now() + most;
        while self.asked.borrow().values().any(|k| self.pics.borrow().get(k).is_some_and(|p| p.icon)) && let Ok(m) = self.rx.recv_timeout(until.saturating_duration_since(Instant::now())) { self.handle(m); }
    }

    /// A themed icon; the first name that exists wins. Symbolic ones come as a shape to colour.
    pub fn icon(&self, names: &[&str], size: f32) -> Option<Rc<Pixels>> {
        let px = (size * self.scale.get()).round() as u32;
        // Drawn here, since themes don't have them.
        if ["format-text-code-symbolic", "winc-symbolic", "copy-path-symbolic", "github-symbolic"].contains(&names[0]) { return self.pic(format!("own:{}", names[0]).into(), px, true, true); }
        let f = self.icons.find(names, size, px)?;
        let mask = f.file_stem().is_some_and(|n| n.to_string_lossy().ends_with("-symbolic"));
        self.pic(f, px, mask, true)
    }

    pub fn file_icon(&self, e: &Entry, size: f32) -> Option<Rc<Pixels>> {
        if e.is_dir {
            let own = self.special.iter().find(|d| d.0 == e.path).map(|d| d.1);
            return self.icon(&own.into_iter().chain(["folder", "inode-directory"]).collect::<Vec<_>>(), size);
        }
        let key = (e.mime, e.mode & 0o111 != 0, (size * self.scale.get()).round() as u32);
        if let Some(p) = self.quick.borrow().get(&key) { p.used.set(self.frame); return p.pixels.borrow().clone(); }
        let names = bowu_core::mime::icons(key.0, key.1);
        let f = names.iter().find_map(|n| self.icons.find(&[n], size, key.2))?;
        let p = self.pic(f.clone(), key.2, false, true);
        if p.is_some() && let Some(q) = self.pics.borrow().get(&(f, key.2, false)) { self.quick.borrow_mut().insert(key, q.clone()); }
        p
    }

    /// Whether a file was written just now. A new preview for each write of a long download would keep
    /// the machine busy, so the old one stays until it's been left alone for a moment.
    fn busy(&self, e: &Entry) -> bool {
        const QUIET: Duration = Duration::from_secs(2);
        let Some(left) = e.modified.and_then(|m| m.elapsed().ok()).and_then(|t| QUIET.checked_sub(t)) else { return false };
        let at = Instant::now() + left;
        self.settle.set(Some(self.settle.get().map_or(at, |o| o.min(at))));
        true
    }

    /// A preview once there is one. Asking starts making it.
    pub fn thumb(&self, e: &Entry, size: f32) -> Option<Rc<Pixels>> {
        // Every byte of a remote file comes over the wire.
        let limit = if !remote::is_remote(&e.path) { 4 << 30 } else if e.mime.starts_with("image/") { 20 << 20 } else { 0 };
        if e.is_dir || e.size == 0 || e.size > limit || matches!(self.tab().loc, Loc::Net(_)) { return None; }
        if !e.mime.starts_with("image/") && !*self.previewed.borrow_mut().entry(e.mime).or_insert_with(|| thumbs::supported(e.mime)) { return None; }
        match self.thumbs.borrow().get(&e.path) {
            Some((m, t)) if *m == e.modified || self.busy(e) => return if let Thumb::File(f) = t { self.pic(f.clone(), (size * self.scale.get()).round() as u32, false, false) } else { None },
            _ => {}
        }
        self.thumbs.borrow_mut().insert(e.path.clone(), (e.modified, Thumb::Wait));
        let (path, modified, mime) = (e.path.clone(), e.modified, e.mime);
        let q = &self.thumb_queue;
        let mut work = q.0.lock().unwrap();
        work.0.push((path, modified, mime));
        // Two at a time leave the rest of the machine alone.
        if work.1 < 2 {
            work.1 += 1;
            let (q, tx, w) = (q.clone(), self.tx.clone(), self.waker.clone());
            std::thread::spawn(move || loop {
                let next = { let mut work = q.0.lock().unwrap(); let n = work.0.pop(); if n.is_none() { work.1 -= 1; } n };
                // The newest request is what's on screen now.
                let Some((path, modified, mime)) = next else { return };
                let t = make_thumb(&path, modified, mime);
                tx.send(Msg::Thumb(path, modified, t)).ok();
                w.wake();
            });
        }
        None
    }

    // Messages

    pub fn poll(&mut self, tx: &mut Tx) -> bool {
        let mut any = !self.jobs.is_empty();
        while let Ok(m) = self.rx.try_recv() { self.handle(m); any = true; }
        let (cur, now) = (self.cur, Instant::now());
        if let Some(t) = self.settle.get() { if t > now { tx.wake_after(t - now); } else { self.settle.set(None); any = true; } }
        if let Some((_, until)) = self.said { if until > now { tx.wake_after(until - now); } else { self.said = None; any = true; } }
        for i in 0..self.tabs.len() {
            // Others are read when they're shown.
            if i != cur || tx.is_hidden() || !self.tabs[i].stale || self.tabs[i].loading { continue; }
            if let Some(wait) = self.tabs[i].rest.and_then(|r| r.checked_duration_since(now)).filter(|w| !w.is_zero()) { tx.wake_after(wait); continue; }
            self.tabs[i].stale = false;
            if self.tabs[i].search.is_none() { self.cur = i; self.load(false); any = true; }
        }
        self.cur = cur;
        if !self.jobs.is_empty() { tx.wake_after(Duration::from_millis(150)); }
        any
    }

    fn reload_all(&mut self) {
        self.recount += 1;
        for t in &mut self.tabs { if t.search.is_none() && t.serial != 0 { t.stale = true; } }
        if self.tab().stale { self.load(false); }
    }

    fn end_job(&mut self, id: u64, errors: Vec<String>) {
        self.jobs.retain(|j| j.id != id);
        if self.jobs.len() < 2 { self.jobs_open = false; }
        if !errors.is_empty() {
            let more = errors.len().saturating_sub(8);
            let mut s = errors.into_iter().take(8).collect::<Vec<_>>().join("\n");
            if more > 0 { s.push_str(&format!("\n还有 {more} 个错误")); }
            self.fail("有些文件没有处理成功", s);
        }
    }

    fn handle(&mut self, m: Msg) {
        match m {
            Msg::List(id, serial, r, free) => {
                let Some(i) = self.tabs.iter().position(|t| t.id == id && t.serial == serial) else { return };
                let t = &mut self.tabs[i];
                t.loading = false;
                t.free = free.or(t.free);
                match r { Ok((e, items)) => (t.entries, t.trash, t.error) = (e, items, None), Err(e) => (t.entries, t.trash, t.error) = (vec![], vec![], Some(e)) }
                self.arrange(i);
                self.apply_reveal(i);
                // A folder that keeps changing gets read a tenth of the time at most.
                let t = &mut self.tabs[i];
                t.rest = t.asked.map(|a| Instant::now() + a.elapsed() * 9);
            }
            Msg::Changed(wd) => {
                if self.theme_watch.contains(&Some(wd)) {
                    self.special = places::special_dirs();
                    self.places = places::places(&self.special);
                    self.reload_theme();
                    // Every program's settings are in there, and asking for ours takes a process.
                    let c = self.checking.clone();
                    if !c.swap(true, Relaxed) { self.spawn(move || { std::thread::sleep(Duration::from_millis(250)); c.store(false, Relaxed); theme::refresh_interface().then_some(Msg::Interface) }); }
                }
                // `poll` reads it, now or once that makes sense.
                for i in 0..self.tabs.len() {
                    if self.tabs[i].watch != Some(wd) || self.tabs[i].search.is_some() { continue; }
                    self.tabs[i].stale = true;
                }
            }
            Msg::Interface => self.reload_theme(),
            Msg::Devices(d) => self.devices = d,
            Msg::Mounts(p, s) => (self.phones, self.shares) = (p, s),
            Msg::Undone(id, errors, other, back) => {
                self.tab_mut().reveal = other.places();
                if !other.is_empty() { (if back { &mut self.redo } else { &mut self.undo }).push(other); }
                self.end_job(id, errors);
                self.reload_all();
            }
            Msg::Unpacked { id, made, errors, locked, here, wrong } => {
                self.end_job(id, errors);
                if !locked.is_empty() && self.dialog.is_none() {
                    let mut password = TextEdit::new("").secure();
                    password.focused = true;
                    self.dialog = Some(Dialog::Unlock { paths: locked, here, password, wrong });
                }
                self.made(made);
            }
            Msg::Packed(id, r) => match r {
                Ok(p) => { self.end_job(id, vec![]); self.made(p.into_iter().collect()); }
                Err(e) => { self.end_job(id, vec![]); self.fail("压缩失败", e); }
            },
            Msg::Info(p, v) => self.dialog = Some(Dialog::Info(p.file_name().unwrap_or_default().to_string_lossy().into_owned(), v)),
            Msg::Sum(v, st) => { let mut s = self.sum.borrow_mut(); if Arc::ptr_eq(&s.stop, &st) { s.size = Some(v); } }
            Msg::Plugged => self.refresh_devices(),
            Msg::Opened(id, uri, r, new_tab) => {
                self.jobs.retain(|j| j.id != id);
                match r {
                    Ok(l) => { if new_tab { self.open_tab(l) } else { self.go(l) } self.refresh_devices(); }
                    Err(Failed::Other(e)) => self.fail("连接失败", format!("{uri}\n{e}")),
                    Err(Failed::Password(wrong)) => {
                        let mut user = TextEdit::new(std::env::var("USER").unwrap_or_default().as_str());
                        let n = user.text.len();
                        user.set_selection(0, n);
                        user.focused = true;
                        self.dialog = Some(Dialog::Login { uri, user, password: TextEdit::new("").secure(), wrong });
                    }
                }
            }
            Msg::Apps(a) => self.apps = Arc::new(a),
            Msg::Go(p) => { self.go(Loc::Dir(p)); self.refresh_devices(); }
            Msg::Error(t, b) => self.fail(&t, b),
            Msg::Done(id, kind, r) => {
                let to: Vec<PathBuf> = r.made.iter().map(|m| m.1.clone()).collect();
                let new = if kind == Kind::Move { Undo::Move(r.made) } else { Undo::Made(to.clone()) };
                let step = if r.replaced.is_empty() { new } else { Undo::All(vec![Undo::Trash(r.replaced), new]) };
                if !step.is_empty() { self.did(step); }
                self.end_job(id, r.errors);
                if to.first().and_then(|p| p.parent()) == self.dir().as_deref() { self.tab_mut().reveal = to; }
                self.reload_all();
            }
            Msg::Trashed(id, v, errors) => {
                if !v.is_empty() { self.did(Undo::Trash(v)); }
                self.end_job(id, errors);
                self.reload_all();
            }
            Msg::Refresh(id, errors) => { self.end_job(id, errors); self.reload_all(); }
            Msg::Size(s, st) => if let Some(Dialog::Properties { size, stop, .. }) = &mut self.dialog && Arc::ptr_eq(stop, &st) { *size = Some(s); },
            Msg::Thumb(p, m, t) => {
                if let Some(f) = &t { self.pics.borrow_mut().retain(|k, _| k.0 != *f); }
                self.thumbs.borrow_mut().insert(p, (m, t.map_or(Thumb::None, Thumb::File)));
            }
            Msg::Pixels(g) => {
                let Some(k) = self.asked.borrow_mut().remove(&g.id) else { return };
                if let Some(p) = self.pics.borrow().get(&k) && !g.data.is_empty() { *p.pixels.borrow_mut() = Some(Rc::new(Pixels { id: g.id, w: g.w, h: g.h, mask: g.mask, data: g.data })); }
            }
        }
    }

    /// Selects new files, when they're in the folder on screen.
    fn made(&mut self, v: Vec<PathBuf>) {
        if v.is_empty() { return; }
        if v[0].parent() == self.dir().as_deref() { self.tab_mut().reveal = v.clone(); }
        self.did(Undo::Made(v));
        self.reload_all();
    }

    pub fn said(&self) -> Option<&'static str> { self.said.map(|s| s.0) }

    fn reload_theme(&mut self) {
        let t = theme::load();
        // Symbolic icons are coloured as they're drawn, so new colours alone need no new pictures.
        if t.icon_theme != self.theme.icon_theme {
            self.icons = bowu_core::icons::Icons::new(&t.icon_theme);
            self.pics.borrow_mut().retain(|_, p| !p.icon);
            self.quick.borrow_mut().clear();
            self.new_icons = true;
        }
        self.theme = t;
    }
}

pub fn same_disk(files: &[PathBuf], dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let dev = |p: &Path| p.symlink_metadata().ok().map(|m| m.dev());
    dev(dir).is_some() && files.iter().all(|f| dev(f) == dev(dir))
}

/// New names for a batch rename. `{n}` counts, padded so the names sort.
pub fn batch_names(paths: &[PathBuf], find: &str, with: &str) -> Vec<String> {
    let digits = paths.len().to_string().len();
    paths.iter().enumerate().map(|(i, p)| {
        let old = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let with = with.replace("{n}", &format!("{:0digits$}", i + 1));
        if !find.is_empty() { return old.replace(find, &with); }
        if with.is_empty() { return old; }
        let cut = if p.is_dir() { old.len() } else { old.rfind('.').filter(|&i| i > 0).unwrap_or(old.len()) };
        format!("{}{}", with.replace("{name}", &old[..cut]), &old[cut..])
    }).collect()
}

fn tabs_file() -> PathBuf { bowu_core::config_dir().join("bowu/tabs") }

/// A preview file, or the picture itself when it's small or nothing can make one.
fn make_thumb(p: &Path, modified: Option<std::time::SystemTime>, mime: &str) -> Option<PathBuf> {
    let image = mime.starts_with("image/");
    if image && p.metadata().is_ok_and(|m| m.len() < 200 << 10) { return Some(p.to_owned()); }
    let name = format!("{:x}.png", md5::compute(bowu_core::to_uri(p)));
    thumbs::get(p, mime, modified, &name).or_else(|| image.then(|| p.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn batch_rename_keeps_endings_and_counts() {
        let v: Vec<PathBuf> = ["/x/one.jpg", "/x/two.jpg", "/x/.rc"].map(PathBuf::from).into();
        assert_eq!(batch_names(&v, "", ""), ["one.jpg", "two.jpg", ".rc"]);
        assert_eq!(batch_names(&v, "", "照片 {n}-{name}"), ["照片 1-one.jpg", "照片 2-two.jpg", "照片 3-.rc"]);
        assert_eq!(batch_names(&v, "o", "0"), ["0ne.jpg", "tw0.jpg", ".rc"]);
    }
}
