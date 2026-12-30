//! The large preview over the window: the space bar opens it, or Tab in the column view, and the arrow keys go through the files.
//!
//! `App::look_over` runs once a frame before anything is drawn. It has `preview` look at the file, starts and ends what
//! `live` shows, and works out a `Face`: all that's drawn, with its size. While the next file isn't ready the last face
//! stays for a moment. Nothing here exists until it's opened, and closing it drops everything.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use qingqi::lang::tr;
use bowu_core::list::Entry;
use bowu_core::mime::describe;
use qingqi::human_size;
use qingqi::el::{Cut, col, el, picture, row, text};
use qingqi::font::Style;
use qingqi::keys::{Key, Mods};
use qingqi::paint::{Painter, Pixels};

use crate::input::{Act, Strip};
use crate::live::{Film, Moves, PAGES, Pages, Said, Sort};
use crate::pictures::cut;
use crate::preview::{Content, EDGE, Shown, Spot, kind, nothing, rest, rows, size_of, sums, written};
use crate::state::{App, Msg, Turn};
use crate::view::{El, Look, glyph, handle, look, row_picture, scroll_bar, shut};

/// Around the content, and the line below it.
const PAD: f32 = 12.0;
const FOOT: f32 = 42.0;
/// What a film has between its picture and that line.
const BAR: f32 = 36.0;
const KNOB: f32 = 13.0;
/// The slider for the volume, if there's room for all of it, what's around its line, and how far above the speaker it is.
const LOUD: [f32; 2] = [36.0, 136.0];
const EDGES: f32 = 12.0;
const ABOVE: f32 = 6.0;
/// How long it stays after a key.
const STAY: Duration = Duration::from_millis(1200);
/// Narrower than this there'd be no room for a name.
const NARROW: f32 = 460.0;
/// Lines of text get hard to follow beyond this.
const TEXT: f32 = 780.0;
const LIST: f32 = 560.0;
const ROW: f32 = 28.0;
/// Between a document's pages.
const GAP: f32 = 10.0;
/// How long the last file stays while the next one isn't ready, and the first frame waits for something to show.
const HOLD: Duration = Duration::from_millis(220);
const FIRST: Duration = Duration::from_millis(70);
/// Something smaller is ready in no time, and may be small on screen too. Showing its thumbnail first would only make it hop.
const QUICK: u64 = 200 << 10;

enum Live { Film(Film), Pages(Pages), Moves(Moves) }
/// What the helper that's running was started for.
#[derive(PartialEq)]
struct Of { path: PathBuf, modified: Option<SystemTime>, size: u64, moves: bool }

pub struct Quick {
    tab: u64, columns: bool, arranged: u64,
    pub entry: Entry, /** Its place among those the arrows go through. */ at: usize, /** It's no longer there. */ gone: bool,
    /// When several files were selected, only these.
    among: Option<Vec<PathBuf>>,
    since: Instant, first: bool,
    live: Option<Live>, of: Option<Of>, serial: u64,
    /// The newest frame of a moving picture.
    frame: Option<Rc<Pixels>>,
    /// The thumbnail this was made from, to be stretched.
    thumb: Option<(u32, Rc<Pixels>)>,
    face: Option<Face>,
    /// Where the pages are: for which width and how many, how far down each begins, and the width of a point.
    tops: ([u32; 2], Vec<f32>, f32),
    /// Where the bar for the time is held, and whether the film only went near that place yet.
    drag: Option<(f64, bool)>,
    /// How loud it was when the slider opened or was taken, for when it's pulled all the way down. And until when it stays by itself.
    from: u8, until: Option<Instant>,
}

/// Everything there is to draw.
struct Face { path: PathBuf, name: String, facts: String, show: Show, /** How much of it is in sight. */ w: f32, h: f32, /** And of the panel, inside its edges. */ wide: f32, /** How high all of it is, and what its scrolling is kept under. */ total: f32, key: String }
#[derive(Clone)]
enum Show {
    Picture(Rc<Pixels>),
    /** Its icon, and something said below. */ Icon(String),
    Text, Folder, Words(String),
    /** Those in sight: how far down each one is, and its size. */ Pages(Vec<(f32, [f32; 2], Option<Option<Rc<Pixels>>>)>),
    Film(Option<Rc<Pixels>>, Playing),
}
#[derive(Clone, Copy)]
struct Playing { paused: bool, sound: bool, at: f64, long: f64, /** Without a film there's only the bar. */ music: bool }

/// Where a step leads among `n` things. Past an end it stays at the last one there.
fn next(n: usize, at: usize, by: isize, gone: bool) -> usize {
    // The one after it has taken the place of one that's gone.
    let by = if gone && by > 0 { by - 1 } else { by };
    at.saturating_add_signed(by).min(n.saturating_sub(1))
}
/// As large as it is, or as fits.
fn fit([w, h]: [f32; 2], [rw, rh]: [f32; 2]) -> [f32; 2] { let k = (rw / w.max(1.0)).min(rh / h.max(1.0)).min(1.0); [w * k, h * k] }
/// The same in whole pixels, for a film to be drawn in.
fn whole([w, h]: [u32; 2], [rw, rh]: [u32; 2]) -> [u32; 2] { let [w, h] = fit([w as f32, h as f32], [rw as f32, rh as f32]); [w, h].map(|v| (v.round() as u32).max(1)) }
/// How wide a document's page is: a little more than on paper, but not lost in a wide window or too small to read.
fn page_width(points: f32, room: f32) -> f32 { (points * 96.0 / 72.0 * 1.15).max(480.0).min(room) }
/// Where each page begins, and at the end where the last one ends. `k` is the size of a point.
fn page_tops(size: impl Fn(usize) -> [f32; 2], n: usize, k: f32) -> Vec<f32> {
    let mut y = 0.0;
    let mut v = Vec::with_capacity(n + 1);
    for i in 0..n { v.push(y); y += size(i)[1] * k + if i + 1 < n { GAP } else { 0.0 }; }
    v.push(y);
    v
}
pub fn clock(s: f64) -> String { let s = s.max(0.0) as u64; if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) } }
/// The first of these that fits, or nothing.
fn first_that_fits(v: &[String], room: f32, mut wide: impl FnMut(&str) -> f32) -> String { v.iter().find(|s| wide(s) <= room).cloned().unwrap_or_default() }

impl App {
    /// Opens it on what's selected. False if there's nothing to open it on, or no place for it.
    pub fn open_quick(&mut self) -> bool {
        let t = self.tab();
        if self.large.is_some() || self.menu.is_some() || self.dialog.is_some() { return false; }
        // There it's about the file under the cursor, whatever is marked.
        let columns = self.columns();
        let v: Vec<&Entry> = if columns { t.under_cursor().into_iter().collect() } else { self.shown().filter(|e| t.selected.contains(&e.path)).collect() };
        let Some(at) = v.iter().position(|e| Some(&e.path) == t.cursor.as_ref()).or(if v.is_empty() { None } else { Some(0) }) else { return false };
        let (entry, among) = (v[at].clone(), (v.len() > 1).then(|| v.iter().map(|e| e.path.clone()).collect()));
        let at = if among.is_some() { at } else { self.shown().position(|e| e.path == entry.path).unwrap_or(0) };
        let tab = t.id;
        self.let_go();
        self.large = Some(Box::new(Quick { tab, columns, arranged: self.arranged, entry, at, gone: false, among, since: Instant::now(), first: true, live: None, of: None, serial: 0, frame: None, thumb: None, face: None, tops: Default::default(), drag: None, from: 100, until: None }));
        true
    }

    /// Goes on by so many files, and has the selection below follow.
    fn step_quick(&mut self, by: isize) {
        self.follow_quick();
        let Some(q) = &self.large else { return };
        if q.columns {
            // The cursor is on the one that took the place of one that's gone.
            let by = if q.gone && by > 0 && self.tab().under_cursor().is_some() { by - 1 } else { by };
            self.step(by, false);
            if let Some(e) = self.tab().under_cursor().cloned() { self.turn_quick(e, 0); }
            return;
        }
        let (at, p) = if let Some(v) = &q.among {
            let there: std::collections::HashSet<&PathBuf> = self.shown().map(|e| &e.path).collect();
            // Those that are gone are passed over.
            let n = next(v.len(), q.at, by, false);
            let on = |i: &usize| there.contains(&v[*i]);
            let Some(i) = (if by > 0 { (n..v.len()).find(on) } else { (0..=n).rev().find(on) }) else { return };
            (i, v[i].clone())
        } else {
            let i = next(self.tab().shown.len(), q.at, by, q.gone);
            let Some(e) = self.shown().nth(i) else { return };
            (i, e.path.clone())
        };
        let many = q.among.is_some();
        let Some((row, e)) = self.shown().enumerate().find(|(_, e)| e.path == p).map(|(i, e)| (i, e.clone())) else { return };
        if many { self.tab_mut().cursor = Some(p); } else { self.click(&p, false, false); }
        self.want_row = Some(row);
        self.turn_quick(e, at);
    }
    fn turn_quick(&mut self, e: Entry, at: usize) {
        let Some(q) = &mut self.large else { return };
        if q.entry.path == e.path { return; }
        (q.entry, q.at, q.gone, q.since, q.drag) = (e, at, false, Instant::now(), None);
        // Whatever is heard stops now, not when the next one is there.
        // Its helper may still have something to say, which isn't about the next one.
        (q.live, q.of, q.frame, q.thumb, q.serial) = (None, None, None, None, 0);
    }
    /// Finds the file again after the folder changed.
    fn follow_quick(&mut self) {
        let Some(q) = &self.large else { return };
        if q.arranged == self.arranged { return; }
        let new = self.shown().enumerate().find(|(_, e)| e.path == q.entry.path).map(|(i, e)| (i, e.clone()));
        let arranged = self.arranged;
        let q = self.large.as_mut().unwrap();
        (q.arranged, q.gone) = (arranged, new.is_none());
        if let Some((i, e)) = new { q.entry = e; if q.among.is_none() { q.at = i; } }
    }

    /// `held` is for one that only comes again because it's held down.
    pub fn quick_key(&mut self, key: &Key, m: Mods, held: bool) {
        let plain = !m.ctrl && !m.alt && !m.shift && !m.logo;
        let columns = self.large.as_ref().is_some_and(|q| q.columns);
        let cols = if self.prefs.view.rows() || self.large.as_ref().is_some_and(|q| q.among.is_some()) { 1 } else { self.cols.get().max(1) as isize };
        match key {
            Key::Escape => self.large = None,
            // Held since it opened this, it would only flicker.
            Key::Text(t) if t == " " && plain && !held => self.large = None,
            Key::Tab if columns && plain && !held => self.large = None,
            Key::Text(t) if columns && !m.ctrl && !m.alt && !m.logo && ["j", "k", "J", "K", "l", "o"].contains(&t.as_str()) => match t.as_str() {
                "j" => self.step_quick(1), "k" => self.step_quick(-1), "J" => self.scroll_quick(ROW * 3.0), "K" => self.scroll_quick(-ROW * 3.0),
                t => if !held && (t == "o" || self.large.as_ref().is_some_and(|q| self.leads(&q.entry))) { self.open_shown(true); },
            },
            Key::Enter if plain && !held => self.open_shown(false),
            Key::Left if plain => self.step_quick(-1),
            Key::Right if plain => self.step_quick(1),
            Key::Up if plain => self.step_quick(-cols),
            Key::Down if plain => self.step_quick(cols),
            Key::Up | Key::Down if m.ctrl && !m.alt && !m.shift => { self.step_loud(if *key == Key::Up { 5 } else { -5 }); if let Some(q) = &mut self.large { q.until = Some(Instant::now() + STAY); } }
            Key::Left | Key::Right if m.ctrl && !m.alt && !m.shift => if let Some(f) = self.film() { f.by(if *key == Key::Left { -5.0 } else { 5.0 }); },
            Key::PageUp | Key::PageDown | Key::Home | Key::End if plain => if let Some(f) = self.large.as_ref().and_then(|q| q.face.as_ref()) {
                let page = (f.h - 40.0).max(f.h / 2.0);
                let by = match key { Key::PageUp => -page, Key::PageDown => page, Key::Home => f32::MIN, _ => f32::MAX };
                self.scroll_quick(by);
            },
            Key::Text(t) if t.eq_ignore_ascii_case("p") && !m.alt && !m.logo => self.pause(),
            Key::Text(t) if t.eq_ignore_ascii_case("m") && !m.alt && !m.logo && !held => self.sound(),
            _ => {}
        }
    }
    /// Opens the file with its program, or enters the folder.
    pub fn open_shown(&mut self, launch: bool) {
        self.follow_quick();
        let Some(q) = self.large.take_if(|q| !q.gone) else { return };
        if q.columns { self.enter(launch); } else { self.open(&q.entry, launch); }
    }
    fn film(&mut self) -> Option<&mut Film> { match &mut self.large.as_mut()?.live { Some(Live::Film(f)) => Some(f), _ => None } }
    pub fn pause(&mut self) { if let Some(f) = self.film() { f.pause(); } }
    pub fn sound(&mut self) {
        let on = !self.prefs.sound;
        let Some(f) = self.film().filter(|f| f.sound) else { return };
        f.hear(on);
        self.prefs.sound = on;
        self.prefs.save();
    }
    /// How loud it is, 0 when it's off.
    pub fn loud(&self) -> u8 { if self.prefs.sound { self.prefs.volume } else { 0 } }
    /// `done` unless the slider is still held.
    fn set_loud(&mut self, v: u8, done: bool) {
        let from = self.large.as_ref().map_or(100, |q| q.from);
        let Some(f) = self.film().filter(|f| f.sound) else { return };
        f.volume(v);
        if v > 0 { f.hear(true); }
        // Off it keeps the volume it comes back with.
        else if done { f.hear(false); f.volume(from); }
        self.prefs.sound = v > 0;
        self.prefs.volume = if v > 0 { v } else { from };
        if done { self.prefs.save(); }
    }
    pub fn step_loud(&mut self, by: i32) {
        if !self.loud_open() { self.mark_loud(); }
        let v = (self.loud() as i32 + by).clamp(0, 100) as u8;
        self.set_loud(v, true);
    }
    /// The slider opens or is taken.
    pub fn mark_loud(&mut self) { let v = self.prefs.volume; if let Some(q) = &mut self.large { q.from = v; } }
    /// Whether the slider is there because of a key, and until when.
    pub fn loud_until(&self) -> Option<Instant> { self.large.as_ref()?.until.filter(|t| *t > Instant::now()) }
    /// Takes hold of the slider, as with the bar for the time.
    pub fn hold_loud(&mut self, y: f32) -> f32 {
        self.mark_loud();
        let Some(k) = self.ui.tree.find(&|e| e.key == "look-level").map(|e| e.rect) else { return 0.0 };
        let off = y - k[1] - k[3] / 2.0;
        if off.abs() <= k[3] / 2.0 { return off; }
        self.drag_loud(y);
        0.0
    }
    pub fn drag_loud(&mut self, y: f32) {
        let Some(r) = self.ui.tree.find(&|e| e.key == "look-volume").map(|e| e.rect) else { return };
        let v = (100.0 * (1.0 - (y - r[1] - EDGES - KNOB / 2.0) / (r[3] - EDGES * 2.0 - KNOB).max(1.0))).round().clamp(0.0, 100.0) as u8;
        if v != self.loud() { self.set_loud(v, false); }
    }
    pub fn drop_loud(&mut self) { let v = self.loud(); self.set_loud(v, true); }
    /// Takes hold of the bar at `x`. Off the knob, that comes to where the pointer is. The answer is how far from the knob's middle it's held.
    pub fn hold_time(&mut self, x: f32) -> f32 {
        let Some(k) = self.ui.tree.find(&|e| e.key == "look-knob").map(|e| e.rect) else { return 0.0 };
        let off = x - k[0] - k[2] / 2.0;
        if off.abs() > k[2] / 2.0 { self.drag_time(x, false); return 0.0; }
        let at = self.film().map(|f| f.at());
        if let Some(q) = &mut self.large { q.drag = at.map(|t| (t, false)); }
        off
    }
    /// The knob's middle goes to `x`. `near` while more will follow.
    pub fn drag_time(&mut self, x: f32, near: bool) {
        let Some(r) = self.ui.tree.find(&|e| e.key == "look-seek").map(|e| e.rect) else { return };
        let had = self.large.as_ref().and_then(|q| q.drag);
        let Some(f) = self.film().filter(|f| f.long > 0.0) else { return };
        let to = f.long * ((x - r[0] - KNOB / 2.0) / (r[2] - KNOB).max(1.0)).clamp(0.0, 1.0) as f64;
        let to = f.within(to);
        if had.is_some_and(|d| d.0 == to) { return; }
        f.to(to, near);
        if let Some(q) = &mut self.large { q.drag = Some((to, near)); }
    }
    /// Lets go of it.
    pub fn drop_time(&mut self) {
        let Some((to, near)) = self.large.as_mut().and_then(|q| q.drag.take()) else { return };
        if near && let Some(f) = self.film() { f.to(to, false); }
    }
    /// How far the preview is scrolled, how much is in sight, and how high all of it is.
    pub fn quick_extent(&self) -> Option<(f32, f32, f32)> {
        let f = self.large.as_ref()?.face.as_ref().filter(|f| f.total > f.h)?;
        Some((self.ui.scrolls.get(&f.key).copied().unwrap_or(0.0).clamp(0.0, f.total - f.h), f.h, f.total))
    }
    pub fn scroll_quick(&mut self, by: f32) { if let Some((at, view, total)) = self.quick_extent() { let k = self.large.as_ref().unwrap().face.as_ref().unwrap().key.clone(); self.ui.scrolls.insert(k, (at + by).clamp(0.0, total - view)); } }

    /// News from the helper.
    pub fn heard(&mut self, serial: u64, m: Said) {
        let id = self.ui.next_id();
        let Some(q) = self.large.as_mut().filter(|q| q.serial == serial) else { return };
        let poor = match (&m, &q.live) {
            (Said::Lacks, Some(Live::Film(_))) => Some(tr("mpv is not installed", "需要安装 mpv")),
            (Said::Lacks, _) => Some(tr("poppler-glib is not installed", "需要安装 poppler-glib")),
            (Said::Failed, Some(Live::Film(_))) => Some(tr("Couldn't open", "无法打开")),
            (Said::Failed, _) => Some(tr("Couldn't open", "无法打开")),
            (Said::Locked, _) => Some(tr("Encrypted", "已加密")),
            _ => None,
        };
        if poor.is_some() {
            (q.live, q.of, q.serial) = (None, None, 0);
            return self.over.settle_for(poor);
        }
        match (&mut q.live, m) {
            (Some(Live::Film(f)), m) => f.heard(id, m),
            (Some(Live::Pages(p)), Said::Document(sizes, n)) => (p.sizes, p.count) = (sizes, n),
            (Some(Live::Pages(p)), Said::Page(i, d)) => p.got(id, i, d),
            (Some(Live::Moves(v)), Said::Move((w, h, _, d), last)) => { (v.seen, v.done) = (false, last); q.frame = Some(Rc::new(Pixels::apart(id, w, h, d))); }
            _ => {}
        }
    }
    /// Stops what nobody sees, and goes on once it's in sight again.
    pub fn hide_quick(&mut self, on: bool) { let loud = self.prefs.sound; if let Some(f) = self.film() { f.hide(on, loud); } }

    /// Before each frame.
    pub fn look_over(&mut self, p: &mut Painter, w: f32, h: f32) {
        self.follow_quick();
        if self.large.as_ref().is_some_and(|q| q.tab != self.tab().id || q.columns != self.columns() || self.is_leaving(&q.entry.path)) { self.large = None; }
        let Some(q) = &self.large else { return self.look_in(Spot::Over, p, None, 0.0, [1; 2]) };
        let (k, l, e, first) = (self.scale.get(), look(self), q.entry.clone(), q.first);
        let room = [(w * 0.92).min(w - 16.0) - PAD * 2.0, (h * 0.92).min(h - 16.0) - PAD - FOOT].map(|v| v.max(40.0));
        let wide = room[0].min(TEXT);
        // A picture for a larger window than can be sent is stretched a little.
        let px = cut(room.map(|v| (v * k) as u32));
        self.look_in(Spot::Over, p, Some(e), wide, px);
        self.start_live();
        if first {
            // It opens with its content rather than an icon that's replaced at once, if that's quick to get.
            self.await_over(FIRST, |s| s.large.as_ref().is_none_or(|q| s.seen(q).is_some_and(|s| !matches!(s.content, Content::Wait))));
            self.start_live();
            self.size_film(room, k);
            self.await_over(FIRST, |s| s.large.as_ref().is_none_or(|q| s.is_ready(q)));
            self.look_in(Spot::Over, p, self.large.as_ref().map(|q| q.entry.clone()), wide, px);
            self.start_live();
        }
        self.size_film(room, k);
        if let Some(t) = self.loud_until() { self.settle_by(t); }
        let Some(mut q) = self.large.take() else { return };
        q.first = false;
        self.work_out(&mut q, p, room, wide, k, &l);
        self.large = Some(q);
    }

    /// Whether what's to be seen of the file is there.
    fn is_ready(&self, q: &Quick) -> bool {
        self.seen(q).is_some_and(|s| match (&s.content, &q.live) {
            (Content::Wait, _) => false,
            (Content::Live(Sort::Film), Some(Live::Film(f))) => f.ready && (f.w == 0 || f.frame.is_some()),
            (Content::Live(Sort::Pages), Some(Live::Pages(p))) => p.count > 0,
            (Content::Live(_), _) => false,
            _ => true,
        })
    }
    /// What `preview` has of this file.
    fn seen(&self, q: &Quick) -> Option<&Shown> { self.over.shown.as_ref().filter(|s| s.entry.path == q.entry.path) }

    /// Starts the helper the file needs, and ends one that was for another or for what the file was before.
    fn start_live(&mut self) {
        let Some(q) = &self.large else { return };
        let want = self.seen(q).filter(|_| !q.gone).and_then(|s| { let (moves, sort) = match s.content { Content::Live(s) => (false, Some(s)), Content::Picture(_, _, true) => (true, None), _ => return None }; Some((Of { path: s.entry.path.clone(), modified: s.entry.modified, size: s.entry.size, moves }, sort)) });
        // What's being read again still plays until it's known to have changed.
        let of = want.as_ref().map(|w| &w.0);
        if of == q.of.as_ref() { return; }
        let (serial, send, loud, volume) = (self.new_serial(), self.sender(), self.prefs.sound, self.prefs.volume);
        let say = std::sync::Arc::new(std::sync::Mutex::new(send));
        let say = move |m| say.lock().unwrap()(Msg::Live(serial, m));
        let mut failed = false;
        let live = want.as_ref().and_then(|(of, sort)| match sort {
            Some(Sort::Film) => Film::open(&of.path, loud, volume, say).inspect_err(|_| failed = true).ok().map(Live::Film),
            Some(Sort::Pages) => Some(Live::Pages(Pages::open(&of.path, say))),
            None => Some(Live::Moves(Moves::open(&of.path, say))),
        });
        let q = self.large.as_mut().unwrap();
        (q.live, q.of, q.serial, q.frame) = (live, want.map(|w| w.0), serial, None);
        if failed { self.over.settle_for(Some(tr("Couldn't open", "无法打开"))); }
    }
    /// Has a film come in the size it's shown in.
    fn size_film(&mut self, room: [f32; 2], k: f32) {
        let Some(f) = self.film().filter(|f| f.w > 0 && f.h > 0) else { return };
        let room = [room[0], if f.cover { room[1].min(400.0) } else { room[1] } - BAR].map(|v| ((v * k) as u32).clamp(1, 3840));
        f.resize(whole([f.w, f.h], [room[0], room[1].min(2400)]));
    }

    fn work_out(&mut self, q: &mut Quick, p: &mut Painter, room: [f32; 2], wide: f32, k: f32, l: &Look) {
        let ready = self.is_ready(q);
        let small = |s: &str, p: &mut Painter| p.line(s, Style { size: (l.small * k * 64.0) as i32, bold: false, mono: false }).width / k;
        let size: [f32; 2];
        let (mut total, mut dims) = (0.0, None);
        let mut key = String::new();
        let show = if q.gone { size = [240.0, 210.0]; Show::Icon(tr("Deleted", "已删除").into()) } else if ready {
            let s = self.over.shown.as_ref().unwrap();
            key = format!("over-{}", s.turn);
            let at = self.ui.scrolls.get(&key).copied().unwrap_or(0.0);
            match (&s.content, &mut q.live) {
                (Content::Picture(p, full, _), live) => {
                    let pic = q.frame.clone().unwrap_or_else(|| p.clone());
                    // What's drawn from shapes has no size of its own, and is as large as was asked for.
                    let own = if full.0 > 0 { [full.0 as f32 / k, full.1 as f32 / k] } else { [p.w as f32 / k, p.h as f32 / k] };
                    let to = fit(own, room);
                    // It was made for this place, give or take the rounding.
                    size = if (to[0] * k - p.w as f32).abs() < 1.6 && (to[1] * k - p.h as f32).abs() < 1.6 { [p.w as f32 / k, p.h as f32 / k] } else { to };
                    if full.0 > 0 { dims = Some(format!("{} × {}", full.0, full.1)); }
                    if let Some(Live::Moves(m)) = live { m.next([p.w, p.h]); }
                    Show::Picture(pic)
                }
                (Content::Text { text, .. }, _) if text.text.is_empty() => { size = [240.0, 210.0]; Show::Icon(tr("Empty file", "空文件").into()) }
                (Content::Text { text, rows, line, .. }, _) => { total = (rows.len() + text.more as usize) as f32 * line + EDGE * 2.0; size = [wide, total.min(room[1])]; Show::Text }
                (Content::Folder(f), _) if f.entries.is_empty() => { size = [LIST.min(room[0]), 200f32.min(room[1])]; Show::Words(nothing(f).into()) }
                (Content::Folder(f), _) => { dims = match &f.pack { Some(p) => sums(p), None => Some({ let n = f.entries.len() + f.more; count!(n, "{n} item", "{n} items", "{n} 项") }) }; total = (f.entries.len() + rest(f).is_some() as usize) as f32 * ROW + EDGE * 2.0; size = [LIST.min(room[0]), total.min(room[1])]; Show::Folder }
                (Content::Shut(e), _) => { size = [LIST.min(room[0]), 200f32.min(room[1])]; Show::Words(shut(e)) }
                (Content::Live(_), Some(Live::Pages(d))) => {
                    let widest = (0..d.count.min(d.sizes.len())).map(|i| d.size(i)[0]).fold(1.0, f32::max);
                    // Room for the scroll bar, so that it isn't on the paper.
                    let to = page_width(widest, room[0] - 20.0);
                    let of = [to.to_bits(), d.count as u32];
                    if q.tops.0 != of { q.tops = (of, page_tops(|i| d.size(i), d.count, to / widest), to / widest); }
                    let (tops, scale) = (&q.tops.1, q.tops.2);
                    total = *tops.last().unwrap();
                    size = [to + 20.0, total.min(room[1])];
                    let at = at.clamp(0.0, (total - size[1]).max(0.0));
                    let first = tops.partition_point(|y| *y <= at).saturating_sub(1).min(d.count - 1);
                    let last = tops[..d.count].partition_point(|y| *y < at + size[1]).max(first + 1);
                    let v: Vec<(usize, f32, [f32; 2])> = (first..last).map(|i| (i, tops[i], d.size(i).map(|v| v * scale))).filter(|(_, y, s)| y + s[1] > at).collect();
                    d.want(v.iter().map(|(i, _, s)| (*i, s.map(|v| (v * k).round().max(1.0) as u32))).collect());
                    // The one in the middle, or at the end the last.
                    let on = if at + size[1] >= total - 1.0 { d.count } else { tops[..d.count].partition_point(|y| *y <= at + size[1] / 2.0).max(1) };
                    dims = Some(trf!("Page {on} of {}{}", "{on} / {}{} 页", d.count, if d.count == PAGES { "+" } else { "" }));
                   
                    Show::Pages(v.into_iter().map(|(i, y, s)| (y, s, d.page(i))).collect())
                }
                (Content::Live(_), Some(Live::Film(f))) => {
                    let music = f.w == 0;
                    size = if music { [NARROW.min(room[0]), 190.0 + BAR] } else { let c = f.frame.as_ref().map_or([f.w as f32, f.h as f32], |p| [p.w as f32, p.h as f32]).map(|v| v / k); [c[0], c[1] + BAR] };
                    if !music && !f.cover { dims = Some(format!("{} × {}", f.w, f.h)); }
                    Show::Film(f.frame.clone(), Playing { paused: f.paused, sound: f.sound, at: q.drag.map_or_else(|| f.at(), |d| d.0), long: f.long, music })
                }
                (Content::Note(t), _) => { size = [240.0, 210.0]; Show::Icon((*t).into()) }
                _ => { size = [240.0, 210.0]; Show::Icon(String::new()) }
            }
        } else {
            let other = q.face.as_ref().is_some_and(|f| f.path != q.entry.path);
            let thumb = if q.entry.size < QUICK || q.entry.mime.starts_with("audio/") { None } else { self.best_thumb(&q.entry).filter(|t| t.apart.is_none() && t.w.max(t.h) >= 40) };
            // A new one may be there in a moment.
            if other && q.since.elapsed() < HOLD && thumb.is_none() { return self.settle_by(q.since + HOLD); }
            // The one that's there is of this file already, before it changed.
            if !other && q.face.as_ref().is_some_and(|f| !matches!(f.show, Show::Icon(_) | Show::Picture(_))) { return; }
            match thumb {
                Some(t) => {
                    if q.thumb.as_ref().is_none_or(|h| h.0 != t.id) { q.thumb = Some((t.id, Rc::new(Pixels::apart(self.ui.next_id(), t.w, t.h, t.data.to_vec())))); }
                    let k = (room[0] / t.w as f32).min(room[1] / t.h as f32);
                    size = [t.w as f32 * k, t.h as f32 * k];
                    Show::Picture(q.thumb.as_ref().unwrap().1.clone())
                }
                None if q.face.is_some() && !other => return,
                None => { size = [240.0, 210.0]; Show::Icon(String::new()) }
            }
        };
        // Why it isn't more than that is said below what there is instead.
        let show = match (show, self.over.poor.filter(|_| ready && !q.gone)) { (Show::Icon(t), Some(w)) if t.is_empty() => Show::Icon(w.into()), (s, _) => s };
        let size = [size[0].min(room[0]), size[1].min(room[1])];
        let panel = size[0].max(NARROW.min(room[0]));
        let e = &q.entry;
        let special = match kind(e) { 0o010000 => Some(tr("Pipe", "管道")), 0o140000 => Some(tr("Socket", "套接字")), 0o020000 | 0o060000 => Some(tr("Device", "设备")), _ => None };
        let sort = special.map(str::to_owned).or_else(|| matches!(show, Show::Icon(_)).then(|| describe(e.mime).to_owned()));
        let bytes = if e.is_dir || e.modified.is_none() || special.is_some() { None } else { Some(human_size(e.size)) };
        let count = q.among.as_ref().map(|v| format!("{}/{}", q.at + 1, v.len()));
        let poor = self.over.poor.filter(|_| ready && !matches!(show, Show::Icon(_))).map(str::to_owned);
        let join = |v: &[&Option<String>]| v.iter().filter_map(|v| v.as_deref()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  ");
        let name = p.line(&e.name, Style { size: (l.size * k * 64.0) as i32, bold: true, mono: false }).width / k;
        // The name comes first, but a long one leaves half of the line.
        let left = panel - name.min(panel * 0.5) - 14.0;
        let facts = if poor.is_some() { vec![join(&[&count, &poor, &bytes]), join(&[&poor])] } else { vec![join(&[&count, &sort, &bytes, &dims]), join(&[&count, &bytes, &dims]), join(&[&count, &dims]), join(&[&count])] };
        let facts = first_that_fits(&facts, left, |s| small(s, p));
        q.face = Some(Face { path: e.path.clone(), name: e.name.clone(), facts, show, w: size[0], h: size[1], wide: panel, total, key });
    }
    /// Looks again by then.
    fn settle_by(&self, t: Instant) { self.settle.set(Some(self.settle.get().map_or(t, |o| o.min(t)))); }
}

/// The panel. The veil behind it isn't part of this.
pub fn draw(s: &App, l: &Look) -> Option<El> {
    let f = s.large.as_ref()?.face.as_ref()?;
    let e = s.large.as_ref()?;
    let at = s.ui.scrolls.get(&f.key).copied().unwrap_or(0.0).clamp(0.0, (f.total - f.h).max(0.0));
    let (w, h) = (f.w, f.h);
    let ground = |b: El| b.w(w).fill(l.view).radius(10.0);
    let pic = |p: &Rc<Pixels>, w: f32, h: f32| picture(Some(p.clone()), 0.0, [255; 4]).size(w, h);
    // The face may still be the last file's, whose icon isn't at hand. It has none then.
    let icon = |size: f32| if f.path == e.entry.path { picture(s.file_icon(&e.entry, size), size, [255; 4]) } else { el().size(size, size) };
    let shown = s.over.shown.as_ref().filter(|s| s.entry.path == f.path).map(|s| &s.content);
    let quiet = |line: f32, t: String| row().h(line).w_full().px(EDGE).center_y().child(l.s(t));
    let body = match (&f.show, shown) {
        (Show::Picture(p), _) => pic(p, w, h),
        (Show::Icon(t), _) => { let c = col().size(w, h).gap(16.0).center().child(icon(128f32.min(h - 40.0))); if t.is_empty() { c } else { c.child(l.s(t.clone()).text_center().cut(Cut::Wrap(3))) } }
        (Show::Words(t), _) => ground(col()).h(h).center().px(20.0).child(text(t.clone(), l.size, l.dim).text_center().cut(Cut::Wrap(5))),
        (Show::Text, Some(Content::Text { text: t, rows: r, line, .. })) => ground(rows(f.key.clone(), at, h, r.len() + t.more as usize, *line, EDGE, |i| match r.get(i) {
            Some(&at) => written(l, t, at, *line),
            None => quiet(*line, tr("Truncated", "已截断").into()),
        })),
        (Show::Folder, Some(Content::Folder(d))) => ground(rows(f.key.clone(), at, h, d.entries.len() + rest(d).is_some() as usize, ROW, EDGE, |i| match d.entries.get(i) {
            Some(e) => row().h(ROW).w_full().px(EDGE).gap(9.0).center_y().child(row_picture(s, e, if d.pack.is_some() { Turn::Never } else { Turn::Later })).child(l.t(e.name.clone()).grow(1.0).cut(crate::preview::shorten(&e.name))).child(l.s(size_of(e))),
            None => quiet(ROW, rest(d).unwrap_or_default()),
        })),
        (Show::Pages(v), _) => {
            let mut c = col().key(f.key.clone()).size(w, h).radius(10.0).fill(l.field).scroll(at);
            let mut y = 0.0;
            for (top, [pw, ph], p) in v {
                let paper = row().size(*pw, *ph).fill([255; 4]).center();
                c = c.child(el().h(top - y)).child(row().w_full().center_x().child(match p { Some(Some(p)) => paper.child(pic(p, *pw, *ph)), Some(None) => paper.child(text(tr("Couldn't display", "无法显示"), l.size, [0, 0, 0, 140])), None => paper }));
                y = top + ph;
            }
            c.child(el().h((f.total - y).max(0.0)))
        }
        (Show::Film(p, t), _) => {
            let high = h - BAR;
            let film = if t.music { col().size(w, high).center().child(icon(128.0)) } else { let c = col().key("look-film").label(tr("Picture", "画面")).size(w, high).center().on_press(Act::Pause); match p { Some(p) => c.child(pic(p, w, high)), None => c } };
            let at = if t.long > 0.0 { (t.at / t.long).clamp(0.0, 1.0) as f32 } else { 0.0 };
            let wide = f.wide;
            let button = |key: &str, icon: &str, label: &str, act: Act| row().key(key).label(label).size(28.0, 28.0).center().radius(8.0).hover(l.hover).on_press(act).child(glyph(s, icon, 16.0, l.text));
            let times = if t.long > 0.0 { format!("{} / {}", clock(t.at), clock(t.long)) } else { clock(t.at) };
            // As wide as it'll ever be, so nothing moves while it counts.
            let room = 16.0 + l.small * 0.62 * if t.long > 0.0 { clock(t.long).len() * 2 + 3 } else { 6 } as f32;
            let line = wide - 28.0 - 10.0 * 2.0 - room - if t.sound { 38.0 } else { 0.0 };
            let bar = row().key("look-seek").label(tr("Position", "进度")).size(line, 28.0).center_y().on_press(Act::Seek)
                .child(el().size(line, 5.0).radius(2.5).fill(l.field).child(el().size(((line - KNOB) * at + KNOB / 2.0).max(5.0), 5.0).radius(2.5).fill(l.accent)))
                .child(el().key("look-knob").size(KNOB, KNOB).radius(KNOB / 2.0).fill(l.accent).pin(Some(((line - KNOB) * at).max(0.0)), Some(7.5), None, None));
            let bar = row().w(wide).h(BAR).pt(8.0).gap(10.0).center_y().child(button("look-pause", if t.paused { "media-playback-start-symbolic" } else { "media-playback-pause-symbolic" }, if t.paused { tr("Play", "播放") } else { tr("Pause", "暂停") }, Act::Pause)).child(bar)
                .child(l.s(times).w(room - 10.0).text_center());
            // Themes may have fewer of these.
            const ICONS: [&str; 4] = ["audio-volume-low-symbolic", "audio-volume-medium-symbolic", "audio-volume-high-symbolic", "audio-volume-muted-symbolic"];
            let level = |v: u8| s.icon(match v { 0 => &ICONS[3..], 1..34 => &ICONS[..3], 34..67 => &ICONS[1..3], _ => &ICONS[2..3] }, 16.0);
            let slider = || {
                // Those it may need while it's moved are there by then.
                for v in [0, 20, 50, 80] { level(v); }
                let long = LOUD[1].min(high + PAD - 4.0).max(EDGES * 2.0 + KNOB);
                let (line, v) = (long - EDGES * 2.0, s.loud() as f32 / 100.0);
                let down = (line - KNOB) * (1.0 - v);
                el().key("look-volume").label(tr("Volume", "音量")).size(LOUD[0], long).radius(12.0).fill(l.menu).border(l.border).shadow(16.0).on_press(Act::Volume)
                    .child(el().size(5.0, line).radius(2.5).fill(l.field).pin(Some((LOUD[0] - 5.0) / 2.0), Some(EDGES), None, None))
                    .child(el().size(5.0, line - down - KNOB / 2.0).radius(2.5).fill(l.accent).pin(Some((LOUD[0] - 5.0) / 2.0), Some(EDGES + down + KNOB / 2.0), None, None))
                    .child(el().key("look-level").size(KNOB, KNOB).radius(KNOB / 2.0).fill(l.accent).pin(Some((LOUD[0] - KNOB) / 2.0), Some(EDGES + down), None, None))
                    .pin(Some((28.0 - LOUD[0]) / 2.0), None, None, Some(28.0 + ABOVE))
            };
            let speaker = || row().key("look-sound").label(if s.prefs.sound { tr("Mute", "静音") } else { tr("Unmute", "打开声音") }).size(28.0, 28.0).center().radius(8.0).hover(l.hover).on_press(Act::Sound).child(picture(level(s.loud()), 16.0, l.text));
            let fade = &s.ui.fades.loud;
            let speaker = || el().size(28.0, 28.0).child(speaker()).children(fade.old()).children(s.ui.loud.then(|| slider().shown(fade.shown())));
            col().center_x().child(film).child(if t.sound { bar.child(speaker()) } else { bar })
        }
        _ => el().size(w, h),
    };
    let strip = (f.total > f.h).then(|| scroll_bar(l, Strip::Over.key(), Act::Bar(Strip::Over), handle(at, h, f.total), s.ui.bar_of(Strip::Over).shown()));
    let wide = f.wide;
    let foot = row().w_full().h(FOOT).gap(14.0).center_y().child(l.t(f.name.clone()).bold().grow(1.0).cut(Cut::Middle)).child(l.s(f.facts.clone()));
    Some(col().key("look").label(tr("Preview", "预览")).w(wide + PAD * 2.0).px(PAD).pt(PAD).radius(16.0).fill(l.menu).border(l.border).shadow(40.0).on_press(Act::Look)
        .child(row().w_full().center_x().child(el().size(w.max(if matches!(f.show, Show::Film(..)) { wide } else { 0.0 }), h).center_x().child(body).children(strip))).child(foot))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_film_over_the_toolbar_can_be_stopped() {
        use qingqi::el::Grip::{Covered, No};
        let (mut s, _) = crate::state::tests::app("film-over-the-bar", "a");
        s.ui.frame = Some(qingqi::bar::Bar::like(":close"));
        let path = s.tab().under_cursor().or_else(|| s.shown().next()).unwrap().path.clone();
        s.click(&path, false, false);
        assert!(s.open_quick());
        let mut p = qingqi::paint::Painter::new("sans-serif");
        // As high as the window has room for: its upper part lies over the toolbar.
        s.large.as_mut().unwrap().face = Some(Face { path, name: "a".into(), facts: String::new(), show: Show::Film(None, Playing { paused: false, sound: true, at: 0.0, long: 9.0, music: false }), w: 500.0, h: 526.0, wide: 500.0, total: 526.0, key: "look-in".into() });
        let l = look(&s);
        let whole = || col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
        let mut e = col().w_full().h_full().child(crate::view::top(&s, &l, 1000.0)).child(whole().key("shade").fill([0, 0, 0, 89])).child(whole().key("look-around").center().on_press(Act::Shut).children(draw(&s, &l)));
        e.layout(&mut p, 1.0, [0.0, 0.0, 1000.0, 600.0]);
        let r = e.find(&|e| e.key == "look-film").unwrap().rect;
        assert!(r[1] < 40.0, "{r:?}");
        // The film is stopped by a press. Its ground only covers the bar, and so does what's around it where nothing of the bar is.
        assert_eq!([(r[0] + 200.0, r[1] + 4.0), (r[0] + 200.0, r[1] - 4.0), (3.0, 4.0)].map(|(x, y)| e.grip_at(x, y, &crate::input::is_ground)), [No, if r[1] - 4.0 < 8.0 { Covered } else { No }, Covered]);
    }

    #[test]
    fn steps() {
        assert_eq!([next(3, 0, 1, false), next(3, 2, 1, false), next(3, 0, -1, false), next(9, 1, 5, false), next(9, 7, 5, false)], [1, 2, 0, 6, 8]);
        // Where the file was is the one after it now.
        assert_eq!([next(3, 1, 1, true), next(3, 1, -1, true), next(3, 3, 1, true), next(0, 0, 1, true)], [1, 0, 2, 0]);
    }

    #[test]
    fn sizes() {
        assert_eq!(fit([100.0, 50.0], [400.0, 400.0]), [100.0, 50.0]);
        assert_eq!(fit([800.0, 400.0], [400.0, 400.0]), [400.0, 200.0]);
        assert!(fit([0.0, 0.0], [400.0, 400.0]).iter().all(|v| v.is_finite()));
        assert_eq!(whole([1920, 1080], [1000, 700]), [1000, 563]);
        assert_eq!(whole([10000, 2], [500, 500]), [500, 1]);
        // In a small window a page is as wide as fits.
        assert_eq!([page_width(595.0, 400.0), page_width(100.0, 900.0), page_width(2000.0, 900.0)], [400.0, 480.0, 900.0]);
        assert_eq!(page_tops(|i| [10.0, [20.0, 30.0][i]], 2, 2.0), [0.0, 40.0 + GAP, 100.0 + GAP]);
        assert_eq!(page_tops(|_| [1.0; 2], 0, 1.0), [0.0]);
    }

    #[test]
    fn words() {
        assert_eq!([clock(0.4), clock(65.0), clock(3725.9), clock(-1.0)], ["0:00", "1:05", "1:02:05", "0:00"]);
        let v = ["long one".to_owned(), "short".into()];
        assert_eq!([9.0, 6.0, 2.0].map(|r| first_that_fits(&v, r, |s| s.len() as f32)), ["long one", "short", ""]);
    }
}
