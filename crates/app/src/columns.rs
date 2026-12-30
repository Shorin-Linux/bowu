//! The view with three columns: the folder above, this one, and a look at what's under the cursor.
//!
//! The cursor is always in the middle one. Marked files are a tab's `selected`, as in the other views, but only for
//! what's on screen. Those marked in other folders wait in `away`, so nothing that asks for `selected` can touch them
//! by mistake. `App::chosen` is what operations act on: every mark, or else what's under the cursor.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use qingqi::lang::tr;
use bowu_core::list::{self, Entry};
use bowu_core::peek::Folder;
use bowu_core::remote::is_remote;
use qingqi::human_size;
use qingqi::edit::TextEdit;
use qingqi::el::{col, el, row, text};
use qingqi::keys::Key;
use qingqi::window::Window;

use crate::input::{Act, Strip};
use crate::menu::{Cmd, run};
use crate::prefs::View;
use crate::preview;
use crate::state::{App, Loc, Msg, Tab, Turn, Watcher};
use crate::view::{El, Look, a, row_picture, scroll_bar};

pub const ROW: f32 = 30.0;
/// The line between two columns.
const LINE: f32 = 1.0;
/// Room above the first row, and beside all of them.
pub const EDGE: f32 = 6.0;
/// How long a "g" waits for the next one.
const CHORD: Duration = Duration::from_secs(1);
/// Listings kept of folders just left, so going back shows them at once.
const KEPT: usize = 6;
/// And no more than this many files in all of them.
const KEPT_ALL: usize = 60_000;

/// How wide the columns are, with lines between them, in a card this wide. The first to go is the left one, then the right.
pub fn widths(room: f32) -> (Option<f32>, f32, Option<f32>) {
    if room < 460.0 { return (None, room, None); }
    let left = (room >= 640.0).then(|| (room * 0.22).clamp(150.0, 280.0).round());
    let rest = room - left.map_or(0.0, |l| l + LINE) - LINE;
    let right = (rest * 0.46).min(640.0).round();
    (left, rest - right, Some(right))
}

/// Leaves out what's inside another one of them, which goes wherever that goes.
pub fn tops(v: Vec<Entry>) -> Vec<Entry> {
    // A link goes alone. What was marked through it has to be dealt with first, while it still leads there.
    let (links, all): (Vec<&Entry>, Vec<&Entry>) = v.iter().filter(|e| e.is_dir).partition(|e| e.is_link);
    let [links, all] = [links, all].map(|v| v.into_iter().map(|e| e.path.clone()).collect::<HashSet<_>>());
    let mut v: Vec<Entry> = v.into_iter().filter(|e| !e.path.ancestors().skip(1).any(|p| all.contains(p))).collect();
    if !links.is_empty() { v.sort_by_key(|e| std::cmp::Reverse(e.path.ancestors().skip(1).filter(|p| links.contains(*p)).count())); }
    v
}

/// Ignores case, unless there are capitals in what's looked for.
fn matches(q: &str, name: &str) -> bool { if q.chars().any(char::is_uppercase) { name.contains(q) } else { name.to_lowercase().contains(q) } }

/// The range being marked: where it began, and what was marked before.
pub struct Visual { from: PathBuf, base: HashSet<PathBuf> }

/// The marks and the cursor, as far as they don't need the window.
impl Tab {
    pub fn entry(&self, row: usize) -> Option<&Entry> { self.shown.get(row).map(|&i| &self.entries[i]) }
    fn row_of(&self, p: &Path) -> Option<usize> {
        // It rarely moved since the last time.
        if self.entry(self.row).is_some_and(|e| e.path == p) { return Some(self.row); }
        self.shown.iter().position(|&i| self.entries[i].path == p)
    }
    pub fn cursor_row(&self) -> Option<usize> { self.row_of(self.cursor.as_deref()?) }
    pub fn under_cursor(&self) -> Option<&Entry> { self.entry(self.cursor_row()?) }
    fn put(&mut self, row: usize) { if let Some(p) = self.entry(row).map(|e| e.path.clone()) { (self.cursor, self.row) = (Some(p), row); } }

    /// Marked files that aren't on screen. In the trash and the like, nothing can be done with them.
    pub fn elsewhere(&self) -> &[Entry] { if self.loc.real() { &self.away } else { &[] } }
    pub fn marks(&self) -> usize { self.selected.len() + self.elsewhere().len() }
    pub fn clear_marks(&mut self) { self.selected.clear(); self.away.clear(); (self.visual, self.clicked) = (None, None); }
    /// Goes back to where the cursor was, if it's waiting for the end of the folder.
    pub fn stay(&mut self) { if let Some(c) = self.end.take() { self.cursor = c; } }
    /// Drops the marks on these and on what's in them: other files may have their names now.
    pub fn forget(&mut self, v: &HashSet<PathBuf>) {
        let n = self.selected.len() + self.away.len();
        let hit = |p: &Path| p.ancestors().any(|a| v.contains(a));
        self.selected.retain(|p| !hit(p));
        self.away.retain(|e| !hit(&e.path));
        if self.selected.len() + self.away.len() != n { self.visual = None; }
    }
    /// Before a click with Ctrl: what a plain click chose just before belongs to it, as if it was marked.
    pub fn take_click(&mut self) {
        if let Some(p) = self.clicked.take() && self.marks() == 0 && self.cursor.as_ref() == Some(&p) && self.row_of(&p).is_some() { self.selected.insert(p); }
    }

    /// Puts the marks aside before something else is listed.
    pub fn stow(&mut self) {
        let sel = std::mem::take(&mut self.selected);
        if self.loc.real() { let v: Vec<Entry> = self.shown.iter().map(|&i| &self.entries[i]).filter(|e| sel.contains(&e.path)).cloned().collect(); self.away.extend(v); }
        self.visual = None;
    }
    /// Takes back those that are on screen now. Of this folder's, the rest is gone or hidden.
    pub fn take_back(&mut self) {
        if self.away.is_empty() || !self.loc.real() { return; }
        let there: HashSet<&PathBuf> = self.shown.iter().map(|&i| &self.entries[i].path).collect();
        let known = !self.loading && !self.partial && self.error.is_none() && self.search.is_none();
        let dir = if let Loc::Dir(d) = &self.loc { Some(d.as_path()).filter(|_| known) } else { None };
        let sel = &mut self.selected;
        self.away.retain(|e| if there.contains(&e.path) { sel.insert(e.path.clone()); false } else { dir.is_none() || e.path.parent() != dir });
    }

    /// What operations act on: all marks, or what's under the cursor if there are none. `implicit` when that counts.
    pub fn targets(&self, implicit: bool) -> Vec<Entry> {
        if self.marks() == 0 { return self.under_cursor().filter(|_| implicit).cloned().into_iter().collect(); }
        let here = self.shown.iter().map(|&i| &self.entries[i]).filter(|e| self.selected.contains(&e.path));
        here.chain(self.elsewhere().iter().filter(|e| is_remote(&e.path) || e.path.symlink_metadata().is_ok())).cloned().collect()
    }

    /// Whether there's more of the folder to come than what's listed.
    fn waiting(&self) -> bool { self.partial || self.loading && self.shown.is_empty() }

    pub fn order(&self) -> Vec<PathBuf> { self.shown.iter().map(|&i| self.entries[i].path.clone()).collect() }
    /// Puts the cursor on something after the list changed: where it was, or the nearest that's left. `old` is the order before.
    pub fn settle_cursor(&mut self, old: &[PathBuf]) {
        if let Some(r) = self.cursor_row() { self.row = r; return; }
        if self.end.is_some() {
            if self.waiting() { return; }
            self.stay();
            if !self.shown.is_empty() { self.put(self.shown.len() - 1); if self.visual.is_some() { self.spread(); } return; }
        }
        // What it was on last time may not be among the few that are known yet.
        if self.partial && self.cursor.is_some() { return; }
        if self.shown.is_empty() { if !self.loading { self.cursor = None; } return; }
        let left = self.cursor.as_ref().and_then(|c| {
            let at = old.iter().position(|p| p == c)?;
            let there: HashMap<&PathBuf, usize> = self.shown.iter().enumerate().map(|(n, &i)| (&self.entries[i].path, n)).collect();
            old[at..].iter().chain(old[..at].iter().rev()).find_map(|p| there.get(p).copied())
        });
        self.put(left.unwrap_or(self.row).min(self.shown.len() - 1));
    }
    /// Moves on from files that are about to go.
    fn step_off(&mut self, v: &[PathBuf]) {
        let (Some(at), gone) = (self.cursor_row(), v.iter().collect::<HashSet<_>>()) else { return };
        let stays = |r: &usize| self.entry(*r).is_some_and(|e| !gone.contains(&e.path));
        if let Some(r) = (at..self.shown.len()).find(stays).or_else(|| (0..at).rev().find(stays)) { self.put(r); }
    }

    pub fn start_visual(&mut self) { if let Some(from) = self.under_cursor().map(|e| e.path.clone()) { self.visual = Some(Visual { from, base: self.selected.clone() }); self.spread(); } }
    /// Marks from where the range began to the cursor, beside what was marked before.
    fn spread(&mut self) {
        let Some(v) = &self.visual else { return };
        let (Some(a), Some(b)) = (self.row_of(&v.from), self.cursor_row()) else { self.visual = None; return };
        let range = self.shown[a.min(b)..=a.max(b)].iter().map(|&i| self.entries[i].path.clone());
        self.selected = v.base.iter().cloned().chain(range).collect();
    }

    /// The next match from a row on, going round at the end. That row itself counts with `here`.
    fn seek(&self, q: &str, from: usize, on: bool, here: bool) -> Option<usize> {
        let n = self.shown.len();
        if q.is_empty() || n == 0 { return None; }
        let first = !here as usize;
        (first..first + n).map(|i| if on { (from + i) % n } else { (from + n * 2 - i) % n }).find(|&r| self.entry(r).is_some_and(|e| matches(q, &e.name)))
    }
    /// Which match the cursor is on, and how many there are.
    pub fn found(&self, q: &str) -> (usize, usize) {
        let at = self.cursor_row().unwrap_or(0);
        let (mut n, mut all) = (0, 0);
        for (r, &i) in self.shown.iter().enumerate() { if matches(q, &self.entries[i].name) { all += 1; if r == at { n = all; } } }
        (n, all)
    }
}

/// The folder above, in the left column.
#[derive(Default)]
pub struct Above {
    /// How high the column was when the row of this folder was last brought in sight.
    high: Option<f32>,
    dir: Option<PathBuf>, entries: Vec<Entry>, shown: Vec<usize>, /** The row of the folder on screen. */ at: Option<usize>,
    /// What the rows were worked out for.
    of: Option<(PathBuf, list::SortBy, bool, bool, usize, u64)>,
    serial: u64, pub loading: bool, asked: Option<Instant>, rest: Option<Instant>, pub stale: bool, pub watch: Option<i32>,
}
impl Above {
    fn entry(&self, row: usize) -> Option<&Entry> { self.entries.get(*self.shown.get(row)?) }
    pub fn dir(&self) -> Option<&Path> { self.dir.as_deref() }
    pub fn total(&self) -> f32 { self.shown.len() as f32 * ROW + EDGE * 2.0 }
    /// When it's to be read again, if it changed.
    pub fn next(&self) -> Option<Instant> { self.rest.filter(|_| self.stale && !self.loading) }
}

type Job = (PathBuf, Option<SystemTime>);
/// How many things are in the folders on screen, without and with hidden ones.
#[derive(Default)]
pub struct Counts { known: RefCell<HashMap<PathBuf, (Option<SystemTime>, Option<(usize, usize)>)>>, /** Still to count, and whether someone does. */ queue: Arc<Mutex<(Vec<Job>, bool)>> }

impl App {
    pub fn columns(&self) -> bool { self.prefs.view == View::Columns }

    pub fn set_view(&mut self, v: View) {
        let old = self.prefs.view;
        if old != v {
            let picks = self.choose.is_some();
            for t in &mut self.tabs {
                if v == View::Columns {
                    // One selected file is just where the cursor is.
                    t.aimed = t.selected.len() == 1;
                    if t.aimed { t.cursor = t.selected.drain().next(); }
                } else if old == View::Columns {
                    t.away.clear();
                    if t.selected.is_empty() && (t.aimed || !picks) { t.selected.extend(t.under_cursor().map(|e| e.path.clone())); }
                    t.anchor = t.cursor.clone();
                    (t.visual, t.find, t.clicked) = (None, None, None);
                    t.stay();
                    t.pattern.clear();
                }
            }
        }
        self.stepped += 1;
        self.set_prefs(|p| p.view = v);
        self.turn();
        if v != View::Columns { self.kept = vec![]; }
        if old != v && (v == View::Columns || old == View::Columns) { self.want_row = self.tab().cursor_row(); }
    }

    // Going places

    /// Remembers where the cursor is and what's marked, before the tab goes somewhere else.
    pub fn keep_place(&mut self) {
        if !self.columns() { return; }
        let picks = self.choose.is_some();
        let t = self.tab_mut();
        if t.search.is_none() && let Some(r) = t.cursor_row() { let p = t.cursor.clone().unwrap(); t.memory.insert(t.loc.clone(), (p, r)); }
        // A program gets files from one folder only.
        if picks { t.clear_marks(); } else { t.stow(); }
        if let Loc::Dir(d) = &t.loc && t.search.is_none() && !t.loading && t.error.is_none() { let (d, v) = (d.clone(), std::mem::take(&mut t.entries)); t.shown.clear(); self.keep(d, v); }
    }
    fn keep(&mut self, d: PathBuf, v: Vec<Entry>) {
        self.kept.retain(|k| k.0 != d);
        if v.is_empty() || v.len() > 50_000 || !self.columns() { return; }
        while self.kept.len() >= KEPT || self.kept.iter().map(|k| k.1.len()).sum::<usize>() + v.len() > KEPT_ALL { self.kept.remove(0); }
        self.kept.push((d, v));
    }
    /// Something to show until the folder is read: what it had a moment ago, or as much as the preview has of it.
    pub fn seed(&mut self) {
        let Some(d) = self.dir().filter(|_| self.columns()) else { return };
        let v = self.kept.iter().find(|k| k.0 == d).map(|k| k.1.clone()).or_else(|| self.preview.folder().filter(|f| f.0.path == d).map(|f| f.1.entries.clone()));
        let Some(v) = v.filter(|v| !v.is_empty()) else { return };
        let t = self.tab_mut();
        (t.entries, t.partial) = (v, true);
        self.arrange(self.cur);
    }

    /// Goes to a folder, with the cursor on something in it.
    fn go_onto(&mut self, dir: PathBuf, p: PathBuf) { self.tab_mut().memory.insert(Loc::Dir(dir.clone()), (p, 0)); self.go(Loc::Dir(dir)); }

    /// To the folder above, with the cursor on this one.
    pub fn climb(&mut self) {
        let Some(d) = self.dir() else { return };
        let Some(up) = d.parent().map(Path::to_owned) else { return };
        let t = self.tab();
        // What's in the middle now will be at the right.
        let seed = if t.search.is_none() && !t.loading && t.error.is_none() {
            let all = t.shown.len();
            self.above.at.and_then(|r| self.above.entry(r)).map(|e| (e.clone(), Folder { entries: self.shown().take(preview::MOST).cloned().collect(), more: all.saturating_sub(preview::MOST), pack: None }))
        } else { None };
        self.go_onto(up, d.clone());
        if let Some((e, f)) = seed.filter(|s| s.0.path == d) { self.preview.seed(e, f); }
    }

    /// Follows the folder above. To be called for every frame, and before waiting for a folder.
    pub fn look_above(&mut self) {
        let want = if self.columns() && self.ui.left.is_some() { self.dir().and_then(|d| d.parent().map(Path::to_owned)) } else { None };
        if self.above.dir != want {
            let old = std::mem::take(&mut self.above);
            self.unwatch(old.watch);
            if let Some(d) = old.dir && !old.loading { self.keep(d, old.entries); }
            self.ui.side[0].turn();
            let Some(d) = want else { return };
            self.above.entries = self.kept.iter().find(|k| k.0 == d).map(|k| k.1.clone()).unwrap_or_default();
            self.above.dir = Some(d);
            self.read_above();
        } else if self.above.stale && !self.above.loading && self.above.rest.is_none_or(|t| t <= Instant::now()) { self.read_above(); }
        self.lay_above();
    }
    fn read_above(&mut self) {
        let Some(d) = self.above.dir.clone() else { return };
        let serial = self.new_serial();
        let v = &mut self.above;
        (v.serial, v.loading, v.stale, v.asked) = (serial, true, false, Some(Instant::now()));
        // All of it elsewhere: on a drive that's gone, each of these waits for ever.
        let watch = v.watch.is_none() && !is_remote(&d);
        let (watcher, send, cur) = (self.watcher.clone(), self.sender(), self.dir());
        self.spawn(move || {
            if watch { send(Msg::Watched { wd: watcher.add(&d), path: d.clone(), by: Watcher::Above }); }
            let mut v = list::list(&d).unwrap_or_default();
            // A folder above that can't be read still has this one in it.
            if let Some(c) = cur && !v.iter().any(|e| e.path == c) { v.extend(Entry::read(c)); }
            Some(Msg::Above(serial, v))
        });
    }
    pub fn above_read(&mut self, serial: u64, v: Vec<Entry>) {
        let up = &mut self.above;
        if up.serial != serial { return; }
        // The rows were those of the old list.
        (up.entries, up.loading, up.shown, up.at) = (v, false, vec![], None);
        if let Some(o) = &mut up.of { o.5 = 0; }
        up.rest = up.asked.map(|t| Instant::now() + t.elapsed() * 9);
        self.lay_above();
    }
    fn lay_above(&mut self) {
        let (Some(cur), p) = (self.dir(), &self.prefs) else { return };
        let (by, down) = self.above.dir().map_or((p.sort, p.desc), |d| self.order_in(d));
        if self.above.entries.is_empty() { (self.above.shown, self.above.at, self.above.of) = (vec![], None, None); return; }
        let of = Some((cur, by, down, p.hidden, self.choose.as_ref().map_or(0, |c| c.request.filter), self.above.serial));
        if self.above.of == of { return self.sight_above(); }
        let cur = &of.as_ref().unwrap().0;
        let u = &mut self.above;
        list::sort(&mut u.entries, by, down);
        u.shown = (0..u.entries.len()).filter(|&i| { let e = &u.entries[i]; e.path == *cur || (p.hidden || !e.hidden()) && self.choose.as_ref().is_none_or(|c| c.shows(e)) }).collect();
        u.at = u.shown.iter().position(|&i| u.entries[i].path == *cur);
        // The same folder read again stays where it was scrolled to.
        if u.of.as_ref().is_none_or(|o| o.0 != *cur) { u.high = None; }
        u.of = of;
        self.sight_above();
    }
    /// Brings the row of this folder in sight, once for every folder and height: the first height may be none at all.
    fn sight_above(&mut self) {
        let (Some(at), Some(r)) = (self.above.at, self.ui.left) else { return };
        if self.above.high.replace(r[3]) == Some(r[3]) { return; }
        let (y, now) = (EDGE + at as f32 * ROW, self.ui.scrolls.get("above").copied().unwrap_or(0.0));
        if y < now || y + ROW > now + r[3] { self.ui.scrolls.insert("above".into(), (y - (r[3] - ROW) / 2.0).max(0.0)); self.ui.side[0].turn(); }
    }

    /// Something in the folder above was clicked.
    pub fn press_above(&mut self, i: usize) {
        let (Some(d), Some(p)) = (self.above.dir.clone(), self.above.entry(i).map(|e| e.path.clone())) else { return };
        if Some(&p) == self.dir().as_ref() { self.climb(); } else { self.go_onto(d, p); }
        self.tab_mut().aimed = true;
    }
    /// Something in the folder at the right was clicked.
    pub fn press_under(&mut self, i: usize) {
        let Some((d, p)) = self.preview.folder().and_then(|(e, f)| Some((e.path.clone(), f.entries.get(i)?.path.clone()))) else { return };
        self.go_onto(d, p);
        self.tab_mut().aimed = true;
    }

    // The cursor and the marks

    /// A click in the middle column.
    pub fn click_column(&mut self, p: &Path, ctrl: bool, shift: bool) {
        self.stepped += 1;
        let t = self.tab_mut();
        t.stay();
        t.visual = None;
        // Clicking the same one again only marks it.
        let first = ctrl && t.marks() == 0;
        if ctrl { t.take_click(); }
        let (Some(b), from) = (t.row_of(p), t.anchor.as_deref().and_then(|a| t.row_of(a)).or_else(|| t.cursor_row())) else { return };
        if shift && let Some(a) = from {
            if !ctrl { t.selected.clear(); }
            let range: Vec<PathBuf> = t.shown[a.min(b)..=a.max(b)].iter().map(|&i| t.entries[i].path.clone()).collect();
            t.selected.extend(range);
            t.anchor = t.entry(a).map(|e| e.path.clone());
        } else {
            if !ctrl { t.clear_marks(); t.clicked = Some(p.into()); } else if first && t.selected.contains(p) {} else if !t.selected.remove(p) { t.selected.insert(p.into()); }
            t.anchor = Some(p.into());
        }
        t.put(b);
        t.aimed = true;
        self.keep_usable();
    }

    /// Moves the cursor to a row and leaves the marks alone, or marks up to there.
    fn cursor_to(&mut self, to: usize, mark: bool) {
        let many = self.choose.as_ref().is_none_or(|c| c.multiple());
        self.stepped += 1;
        let t = self.tab_mut();
        t.clicked = None;
        t.stay();
        if to == usize::MAX && t.waiting() {
            if mark { return self.note(tr("Loading…", "正在读取…")); }
            // The last one isn't known yet. Until then nothing is under the cursor, so nothing happens to a file further up.
            (t.end, t.aimed) = (Some(t.cursor.take()), true);
            self.want_row = self.tab().shown.len().checked_sub(1);
            return;
        }
        let Some(p) = t.entry(to.min(t.shown.len().saturating_sub(1))).map(|e| e.path.clone()) else { return };
        if mark && many { self.click_column(&p, false, true); }
        else {
            t.put(to.min(t.shown.len() - 1));
            (t.anchor, t.aimed) = (Some(p), true);
            if t.visual.is_some() { t.spread(); self.keep_usable(); }
            self.take_name();
        }
        self.want_row = self.tab().cursor_row();
    }
    pub fn step(&mut self, by: isize, mark: bool) {
        self.tab_mut().stay();
        // Where it is isn't known until the whole folder is read.
        let at = match self.tab().cursor_row() { Some(r) => r, None if self.tab().partial => return, None => 0 };
        self.cursor_to(at.saturating_add_signed(by), mark);
    }
    pub fn to_end(&mut self, mark: bool) { self.cursor_to(usize::MAX, mark); }
    /// Saving over a file takes its name.
    fn take_name(&mut self) {
        let n = self.tab().under_cursor().filter(|e| !e.is_dir).map(|e| e.name.clone());
        if let (Some(c), Some(n)) = (&mut self.choose, n) && c.saves() { c.name = TextEdit::new(&n); }
    }

    /// Done with the marks, once something was done with the files.
    /// Marks that have nothing to do with these stay.
    pub fn spent(&mut self, v: &[PathBuf]) { if self.columns() && (self.tab().marks() == 0 || v.first().is_some_and(|p| self.marked(p))) { self.tab_mut().clear_marks(); } }
    pub fn marked(&self, p: &Path) -> bool { let t = self.tab(); t.selected.contains(p) || t.elsewhere().iter().any(|e| e.path.as_os_str() == p.as_os_str()) }
    /// What a row beside the files stands for.
    pub fn row_beside(&self, a: &Act) -> Option<Entry> { match a { Act::Above(i) => self.above.entry(*i), Act::Under(i) => self.preview.folder()?.1.entries.get(*i), _ => None }.cloned() }
    /// The folders those rows are in.
    pub fn beside_dirs(&self) -> [Option<PathBuf>; 2] { [self.above.dir().map(Into::into), self.preview.folder().map(|f| f.0.path.clone())] }
    /// How it stands out there: marked, or because a menu is about it.
    pub fn lit_beside(&self, p: &Path) -> Lit { Lit { mark: self.marked(p), drop: self.menu.as_ref().is_some_and(|m| m.beside && m.on.iter().flatten().any(|e| e.path == p)), ..Lit::default() } }
    pub fn step_off(&mut self, v: &[PathBuf]) {
        if !self.columns() { return; }
        self.stepped += 1;
        // The open folder may be among them, or in one of them.
        if let Some(d) = self.dir() && let Some(gone) = v.iter().find(|p| d.starts_with(p)) && let Some(up) = gone.parent() { self.go_onto(up.into(), gone.clone()); }
        self.tab_mut().step_off(v);
        self.want_row = self.tab().cursor_row();
    }
    /// How many of these are marks in other folders.
    pub fn away_among(&self, v: &[PathBuf]) -> Vec<PathBuf> {
        if !self.columns() { return vec![]; }
        let away: HashSet<&PathBuf> = self.tab().elsewhere().iter().map(|e| &e.path).collect();
        v.iter().filter(|p| away.contains(p)).cloned().collect()
    }

    /// Opens what's under the cursor. Marks don't matter, or there'd be no way into another folder.
    pub fn enter(&mut self, launch: bool) {
        let Some(e) = self.tab().under_cursor().cloned() else { return };
        if self.choose.is_some() && !e.is_dir && !self.tab().selected.is_empty() { return self.accept(); }
        self.open(&e, launch);
    }
    /// Whether moving right goes into it. A file isn't opened by that, as one press too many is easy.
    pub fn leads(&self, e: &Entry) -> bool { e.is_dir && self.tab().loc != Loc::Trash }
    pub fn go_in(&mut self) { if self.tab().under_cursor().is_some_and(|e| self.leads(e)) { self.enter(true); } }

    // Finding

    pub fn start_find(&mut self) {
        if let Some(c) = &mut self.choose { c.name.focused = false; }
        let t = self.tab_mut();
        t.stay();
        let mut e = TextEdit::new("");
        e.focused = true;
        (t.find, t.origin) = (Some(e), t.cursor.clone());
        t.pattern.clear();
        self.want_row = self.tab().cursor_row();
    }
    /// The first match from where the cursor was, or back there.
    pub fn find_typed(&mut self) {
        let t = self.tab();
        let Some(q) = t.find.as_ref().map(|e| e.text.clone()) else { return };
        let from = t.origin.as_deref().and_then(|p| t.row_of(p)).unwrap_or(0);
        self.cursor_to(t.seek(&q, from, true, true).unwrap_or(from), false);
    }
    pub fn end_find(&mut self, keep: bool) {
        let t = self.tab_mut();
        let Some(e) = t.find.take() else { return };
        if keep { t.pattern = e.text; } else if let Some(r) = t.origin.take().and_then(|p| t.row_of(&p)) { self.cursor_to(r, false); }
    }
    fn find_next(&mut self, on: bool) {
        self.tab_mut().stay();
        let t = self.tab();
        if t.pattern.is_empty() { return; }
        match t.seek(&t.pattern, t.cursor_row().unwrap_or(0), on, false) { Some(r) => self.cursor_to(r, false), None => self.note(tr("Not found", "没有找到")) }
    }

    /// The middle column's height changes from `old`: a cursor that was in sight stays there.
    pub fn resized(&mut self, old: f32) {
        let Some(r) = self.tab().cursor_row().filter(|_| self.want_row.is_none()) else { return };
        let y = EDGE + r as f32 * ROW - self.ui.scroll;
        if y + ROW > 0.0 && y < old { self.want_row = Some(r); }
    }

    /// Moves what's at the right by rows.
    fn scroll_preview(&mut self, by: f32) {
        let Some(r) = self.ui.pane else { return };
        if let Some((key, at, view, total)) = preview::extent(self, [r[2], r[3]]) { self.ui.scrolls.insert(key, (at + by * ROW).clamp(0.0, (total - view).max(0.0))); }
    }

    /// How many things a folder has, once that's known. Asking starts counting.
    fn count(&self, e: &Entry) -> Option<usize> {
        if e.far || !self.tab().loc.real() { return None; }
        let mut known = self.counts.known.borrow_mut();
        let old = known.get(&e.path).copied();
        let pick = |n: (usize, usize)| if self.prefs.hidden { n.1 } else { n.0 };
        if let Some((m, n)) = old && m == e.modified { return n.map(pick); }
        if known.len() > 5000 { known.clear(); }
        known.insert(e.path.clone(), (e.modified, old.and_then(|o| o.1)));
        let mut q = self.counts.queue.lock().unwrap();
        q.0.push((e.path.clone(), e.modified));
        if !std::mem::replace(&mut q.1, true) {
            let queue = self.counts.queue.clone();
            let send = self.sender();
            std::thread::spawn(move || {
                let mut done = vec![];
                loop {
                    let next = { let mut q = queue.lock().unwrap(); let n = q.0.pop(); q.1 = n.is_some(); n };
                    let Some((p, m)) = next else { return send(Msg::Counts(done)) };
                    let n = std::fs::read_dir(&p).ok().map(|d| d.flatten().fold((0, 0), |n, e| { let e = e.file_name(); let b = e.as_encoded_bytes(); (n.0 + !(b.starts_with(b".") || b.ends_with(b"~")) as usize, n.1 + 1) }));
                    done.push((p, m, n));
                    if done.len() >= 40 { send(Msg::Counts(std::mem::take(&mut done))); }
                }
            });
        }
        old.and_then(|o| o.1).map(pick)
    }
    pub fn counted(&self, v: Vec<(PathBuf, Option<SystemTime>, Option<(usize, usize)>)>) { self.counts.known.borrow_mut().extend(v.into_iter().map(|(p, m, n)| (p, (m, n)))); }
}

// Keys

/// A key in this view. False for those that do here what they do everywhere.
pub fn on_key(s: &mut App, key: &Key, w: &mut Window) -> bool {
    let g = s.chord.take().is_some_and(|t| t.elapsed() < CHORD);
    let m = w.key_mods();
    if m.ctrl || m.alt || m.logo { return false; }
    let held = w.is_repeat();
    let page = ((s.ui.area[3] / ROW) as isize - 2).max(1);
    match key {
        Key::Text(t) => letter(s, t, g, held, w),
        Key::Up => s.step(-1, m.shift),
        Key::Down => s.step(1, m.shift),
        Key::PageUp => s.step(-page, m.shift),
        Key::PageDown => s.step(page, m.shift),
        Key::Home => s.cursor_to(0, m.shift),
        Key::End => s.to_end(m.shift),
        Key::Left => s.up(),
        // Holding these down would open file after file, or throw away one after another.
        Key::Right | Key::Enter | Key::Delete if held => {}
        Key::Right => s.go_in(),
        Key::Enter => s.enter(false),
        Key::Tab if !m.shift && !held => { s.open_quick(); }
        Key::Escape => {
            let t = s.tab_mut();
            if t.visual.take().is_some() {} else if !t.pattern.is_empty() { t.pattern.clear(); } else if t.marks() > 0 { t.clear_marks(); } else { return false; }
        }
        _ => return false,
    }
    true
}

fn letter(s: &mut App, t: &str, g: bool, held: bool, w: &mut Window) {
    if held && !["j", "k", "J", "K", "h", "n", "N", " "].contains(&t) { return; }
    let many = s.choose.as_ref().is_none_or(|c| c.multiple());
    match t {
        "j" => s.step(1, false),
        "k" => s.step(-1, false),
        "h" => s.up(),
        "l" => s.go_in(),
        "o" => s.enter(true),
        "g" if g => s.cursor_to(0, false),
        "g" => s.chord = Some(Instant::now()),
        "G" => s.to_end(false),
        "J" => s.scroll_preview(3.0),
        "K" => s.scroll_preview(-3.0),
        " " if many => {
            let t = s.tab_mut();
            // The range is what it is now.
            if t.visual.take().is_none() && let Some(p) = t.under_cursor().map(|e| e.path.clone()) { if !t.selected.remove(&p) { t.selected.insert(p); } s.keep_usable(); }
            s.step(1, false);
        }
        "v" if many => { let t = s.tab_mut(); if t.visual.take().is_none() { t.start_visual(); s.keep_usable(); } }
        "y" => run(s, Cmd::Copy, w),
        "x" => run(s, Cmd::Cut, w),
        "p" => if let Some(d) = s.dir() { run(s, Cmd::Paste(d), w); },
        "d" => s.ask_trash(),
        "D" => run(s, Cmd::Delete, w),
        "u" => run(s, Cmd::Undo, w),
        "a" => { let c = Cmd::NewFile(None); let c = if s.allows(&c) { c } else { Cmd::NewDir }; run(s, c, w); }
        "r" => run(s, Cmd::Rename, w),
        "/" => s.start_find(),
        "n" => s.find_next(true),
        "N" => s.find_next(false),
        "." => run(s, Cmd::Hidden, w),
        _ => {}
    }
}

// What it looks like

/// How a row stands out.
#[derive(Clone, Copy, Default)]
pub struct Lit { pub cursor: bool, /** Whether the cursor alone makes it the one that's meant. */ pub loose: bool, pub mark: bool, /** The folder on screen, in the one above. */ pub way: bool, pub drop: bool }

/// A row in any of the columns.
pub fn line(l: &Look, key: String, act: Option<Act>, pic: El, name: String, dim: bool, side: Option<String>, lit: Lit) -> El {
    let fill = if lit.drop || lit.cursor && !lit.loose { l.selected } else if lit.mark { a(l.accent, 0.13) } else if lit.way { a(l.text, 0.11) } else { [0; 4] };
    let mut e = row().key(key.clone()).grow(1.0).h_full().pl(10.0).pr(10.0).gap(9.0).center_y().radius(8.0).fill(fill)
        .child(pic).child(text(name.clone(), l.size, if dim { l.dim } else if lit.mark { l.mark } else { l.text }).grow(1.0).cut(preview::shorten(&name))).children(side.map(|t| l.s(t)));
    if lit.cursor { e = e.child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).radius(8.0).ring(a(l.accent, 0.55), 1.0)); }
    if lit.mark { e = e.child(el().pin(Some(0.0), Some(5.0), None, Some(5.0)).w(3.0).radius(1.5).fill(l.accent)); }
    if fill[3] == 0 { e = e.hover(l.hover); }
    let r = row().key(key).label(name).h(ROW).w_full().px(EDGE).py(1.0).child(e);
    match act { Some(a) => r.on_press(a), None => r }
}

/// A row of the middle column.
pub fn file(s: &App, l: &Look, f: &Entry, i: usize) -> El {
    let t = s.tab();
    // A search shows where each result is.
    let name = match (&t.search, &t.loc) { (Some(q), Loc::Dir(d)) if !q.text.is_empty() => f.path.strip_prefix(d).unwrap_or(&f.path).display().to_string(), _ => f.name.clone() };
    let side = if s.ui.area[2] < 250.0 { None } else if f.is_dir { s.count(f).map(|n| count!(n, "{n} item", "{n} items", "{n} 项")) } else { Some(human_size(f.size)) };
    let lit = Lit { cursor: t.cursor.as_ref() == Some(&f.path), loose: s.choose.is_some() && !t.aimed, mark: t.selected.contains(&f.path), way: false, drop: s.drop_on.as_ref() == Some(&f.path) };
    line(l, format!("file-{i}"), Some(Act::File(i)), row_picture(s, f, Turn::Now), name, !s.usable(f), side, lit)
}

/// How far the middle column is from the card's edge.
pub fn before(left: Option<f32>) -> f32 { left.map_or(0.0, |n| n + LINE) }

/// Paints over what's outside a card's round corners.
pub fn corners(l: &Look) -> El { el().pin(Some(-6.0), Some(-6.0), Some(-6.0), Some(-6.0)).radius(20.0).ring(l.chrome, 6.0) }

fn strip(s: &App, l: &Look, which: Strip) -> Option<El> {
    let (at, view, total) = s.strip(which)?;
    (total > view).then(|| scroll_bar(l, which.key(), Act::Bar(which), crate::view::handle(at, view, total), s.ui.bar_of(which).shown()))
}

/// The three columns in their one card, around the middle one.
pub fn card(s: &App, l: &Look, middle: El) -> El {
    let line = || col().w(LINE).h_full().py(12.0).child(el().w(LINE).grow(1.0).fill(l.rule(0.55)));
    let mut r = row().key("card").w_full().h_full().fill(l.view).radius(14.0).on_press(Act::Around);
    // Made first, as its previews are wanted before those of the folder above.
    let right = s.ui.pane.map(|p| right(s, l, p));
    if let Some(e) = left(s, l) { r = r.child(e).child(line()); }
    r = r.child(middle.w(s.ui.area[2]).h_full());
    if let Some(e) = right { r = r.child(line()).child(e); }
    r.child(corners(l)).children(l.edge())
}

fn left(s: &App, l: &Look) -> Option<El> {
    let [_, _, w, h] = s.ui.left?;
    let (u, at) = (&s.above, s.ui.scrolls.get("above").copied().unwrap_or(0.0));
    let rows = preview::rows("above".into(), at, h, u.shown.len(), ROW, EDGE, |i| {
        let Some(e) = u.entry(i) else { return el() };
        line(l, format!("above-{i}"), Some(Act::Above(i)), row_picture(s, e, Turn::Later), e.name.clone(), !s.usable(e), None, Lit { way: u.at == Some(i), ..s.lit_beside(&e.path) })
    });
    Some(col().key("above-card").label(tr("Parent folder", "上一级")).size(w, h).child(rows).children(strip(s, l, Strip::Above)))
}

fn right(s: &App, l: &Look, [_, _, w, h]: [f32; 4]) -> El {
    col().size(w, h).child(preview::draw(s, l, [w, h])).children(strip(s, l, Strip::Under))
}

/// The field at the bottom of the middle column to find something with.
pub const FIND: f32 = 46.0;
pub fn find(s: &App, l: &Look) -> Option<El> {
    let q = s.tab().find.as_ref()?;
    Some(row().w_full().h(FIND).px(8.0).pb(8.0).child(row().h_full().grow(1.0).px(12.0).gap(8.0).center_y().radius(10.0).fill(l.field).border(a(l.accent, 0.5))
        .child(text("/", l.size, l.accent).bold()).child(crate::view::input(l, q, crate::input::Field::Find, tr("Find", "查找"))).child(l.s(s.ui.found.clone()))))
}
/// What's said beside that field.
pub fn found_text(s: &App) -> String {
    let t = s.tab();
    match &t.find { Some(q) if !q.text.is_empty() => match t.found(&q.text) { (_, 0) => tr("Not found", "没有找到").into(), (n, all) => format!("{n}/{all}") }, _ => String::new() }
}

/// What the status bar says.
pub fn status(s: &App) -> String {
    let t = s.tab();
    let mut p = vec![];
    if let Some(n) = s.said() { p.push(n.to_owned()); }
    let marked: Vec<&Entry> = s.shown().filter(|e| t.selected.contains(&e.path)).chain(t.elsewhere()).collect();
    let n = marked.len();
    if n > 0 { p.push(match t.elsewhere().len() { 0 => trf!("{n} selected", "已选 {n} 项"), 1 if n == 1 => tr("1 selected, in another folder", "已选 1 项，在其他文件夹").into(), a if a == n => trf!("{n} selected, all in other folders", "已选 {n} 项，都在其他文件夹"), a => count!(a, "{n} selected, {a} in another folder", "{n} selected, {a} in other folders", "已选 {n} 项，{a} 项在其他文件夹") }); }
    // What folders hold isn't counted here, so with one among them there's no telling.
    if n > 0 { if marked.iter().all(|e| !e.is_dir) { p.push(human_size(marked.iter().map(|e| e.size).sum())); } } else { p.extend(crate::view::counts(s)); }
    if !t.pattern.is_empty() { let (n, all) = t.found(&t.pattern); p.push(trf!("Find “{}”: {}", "查找“{}”：{}", t.pattern, if all == 0 { tr("no results", "无结果").into() } else { format!("{n}/{all}") })); }
    if let Some(r) = t.cursor_row() { p.push(format!("{}/{}", r + 1, t.shown.len())); }
    p.join("  |  ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(p: &str) -> Entry { let p = PathBuf::from(p); Entry { name: p.file_name().unwrap().to_string_lossy().into_owned(), is_dir: p.extension().is_none(), path: p, is_link: false, far: false, size: 1, modified: None, mode: 0, mime: "" } }
    /// A tab showing these names in a folder.
    fn list(t: &mut Tab, dir: &str, names: &str) {
        t.loc = Loc::Dir(dir.into());
        t.entries = names.split_whitespace().map(|n| entry(&format!("{dir}/{n}"))).collect();
        t.shown = (0..t.entries.len()).collect();
    }
    fn tab(dir: &str, names: &str) -> Tab { let mut t = Tab::new(1, Loc::Trash); list(&mut t, dir, names); t.put(0); t }
    fn mark(t: &mut Tab, names: &str) { let Loc::Dir(d) = &t.loc else { panic!() }; for n in names.split_whitespace() { t.selected.insert(d.join(n)); } }
    fn names(v: Vec<Entry>) -> String { v.into_iter().map(|e| e.name).collect::<Vec<_>>().join(" ") }
    fn marked(t: &Tab) -> String { let v: Vec<Entry> = t.shown.iter().map(|&i| t.entries[i].clone()).filter(|e| t.selected.contains(&e.path)).collect(); names(v) }
    fn at(t: &Tab) -> String { t.under_cursor().map(|e| e.name.clone()).unwrap_or_default() }

    #[test]
    fn marks_follow_from_folder_to_folder() {
        let d = std::env::temp_dir().join(format!("bowu-marks-{}", std::process::id()));
        for n in ["a", "b"] { std::fs::create_dir_all(d.join(n)).unwrap(); for f in ["1.t", "2.t", "3.t"] { std::fs::write(d.join(n).join(f), "").unwrap(); } }
        let (a, b) = (d.join("a").display().to_string(), d.join("b").display().to_string());
        let mut t = tab(&a, "1.t 2.t 3.t");
        // Without marks it's what's under the cursor, if that counts at all.
        assert_eq!((names(t.targets(true)), names(t.targets(false))), ("1.t".into(), "".into()));
        mark(&mut t, "1.t 2.t");
        t.stow();
        list(&mut t, &b, "1.t 2.t 3.t");
        t.take_back();
        assert_eq!((t.marks(), t.elsewhere().len(), marked(&t)), (2, 2, "".into()));
        mark(&mut t, "3.t");
        let paths = |t: &Tab| t.targets(true).into_iter().map(|e| e.path.strip_prefix(&d).unwrap().display().to_string()).collect::<Vec<_>>();
        assert_eq!(paths(&t), ["b/3.t", "a/1.t", "a/2.t"]);
        // One that's gone isn't handed out.
        std::fs::remove_file(d.join("a/2.t")).unwrap();
        assert_eq!(paths(&t), ["b/3.t", "a/1.t"]);
        // Back again, with the one missing, and no mark counts twice.
        t.stow();
        list(&mut t, &a, "1.t 3.t");
        t.take_back();
        assert_eq!((t.marks(), t.elsewhere().len(), marked(&t)), (2, 1, "1.t".into()));
        // When the only marks are gone, the cursor isn't put in their place.
        t.clear_marks();
        t.away = vec![entry(&format!("{b}/none.t"))];
        assert_eq!((t.marks(), t.targets(true).len()), (1, 0));
        // In the trash marks from folders are out of reach, and its own aren't taken along.
        t.away = vec![entry(&format!("{b}/1.t"))];
        t.loc = Loc::Trash;
        t.selected.insert(t.entries[0].path.clone());
        assert_eq!((names(t.targets(true)), t.marks()), ("1.t".into(), 1));
        t.stow();
        assert_eq!((t.away.len(), t.selected.len()), (1, 0));
        std::fs::remove_dir_all(&d).unwrap();
    }
    #[test]
    fn marks_wait_while_a_folder_is_read() {
        let mut t = tab("/a", "1.t 2.t");
        t.away = vec![entry("/a/2.t"), entry("/a/3.t"), entry("/b/1.t")];
        (t.loading, t.partial) = (true, true);
        t.take_back();
        assert_eq!((marked(&t), t.away.len()), ("2.t".into(), 2));
        (t.loading, t.partial) = (false, false);
        t.take_back();
        assert_eq!((marked(&t), names(t.away.clone())), ("2.t".into(), "1.t".into()));
    }
    #[test]
    fn what_is_inside_a_marked_folder_goes_with_it() {
        let v = ["/a/dir", "/a/dir/x.t", "/a/dir/sub/y.t", "/a/dirt.t", "/b/z.t"].map(entry);
        assert_eq!(names(tops(v.into())), "dir dirt.t z.t");
        // A link doesn't take along what's behind it. That comes first, before the link is gone.
        let mut v = ["/a/z.t", "/a/dir", "/a/dir/x.t"].map(entry);
        v[1].is_link = true;
        assert_eq!(names(tops(v.into())), "x.t z.t dir");
    }
    #[test]
    fn the_cursor_goes_to_a_neighbour() {
        let change = |from: &str, on: usize, to: &str| { let mut t = tab("/d", from); t.put(on); let old = t.order(); list(&mut t, "/d", to); t.settle_cursor(&old); at(&t) };
        assert_eq!(change("1.t 2.t 3.t 4.t", 1, "1.t 3.t 4.t"), "3.t");
        assert_eq!(change("1.t 2.t 3.t 4.t", 1, "1.t 4.t"), "4.t");
        assert_eq!(change("1.t 2.t 3.t 4.t", 3, "1.t 2.t"), "2.t");
        // It stays on its file wherever that is now.
        assert_eq!(change("1.t 2.t 3.t", 1, "0.t 1.t 1b.t 2.t"), "2.t");
        assert_eq!(change("1.t 2.t", 1, ""), "");
        // Nothing known of the order before: about the same row.
        let mut t = tab("/d", "1.t 2.t 3.t");
        (t.cursor, t.row) = (Some("/d/gone.t".into()), 1);
        t.settle_cursor(&[]);
        assert_eq!(at(&t), "2.t");
        t.put(0);
        t.step_off(&["/d/1.t".into(), "/d/2.t".into()]);
        assert_eq!(at(&t), "3.t");
        t.step_off(&["/d/3.t".into()]);
        assert_eq!(at(&t), "2.t");
    }
    #[test]
    fn the_cursor_waits_for_the_whole_folder() {
        let mut t = tab("/d", "1.t 2.t");
        (t.cursor, t.row, t.partial, t.loading) = (Some("/d/9.t".into()), 8, true, true);
        t.settle_cursor(&[]);
        // Nothing is under it yet, so nothing happens to another file.
        assert!(t.targets(true).is_empty() && t.under_cursor().is_none());
        (t.partial, t.loading) = (false, false);
        let old = t.order();
        list(&mut t, "/d", "1.t 2.t 3.t 9.t");
        t.settle_cursor(&old);
        assert_eq!(at(&t), "9.t");
    }
    #[test]
    fn a_range_grows_and_shrinks_beside_older_marks() {
        let mut t = tab("/d", "1.t 2.t 3.t 4.t 5.t 6.t");
        mark(&mut t, "1.t 4.t");
        t.put(2);
        t.start_visual();
        let mut to = |r: usize| { t.put(r); t.spread(); marked(&t) };
        assert_eq!([to(2), to(4), to(3), to(2), to(1), to(5)], ["1.t 3.t 4.t", "1.t 3.t 4.t 5.t", "1.t 3.t 4.t", "1.t 3.t 4.t", "1.t 2.t 3.t 4.t", "1.t 3.t 4.t 5.t 6.t"]);
        // Where it began is gone.
        list(&mut t, "/d", "1.t 2.t");
        t.spread();
        assert!(t.visual.is_none());
    }
    #[test]
    fn finding_goes_round_and_minds_capitals() {
        let t = tab("/d", "报告.t Abc.t xabc.t zzz.t ABC.t");
        let f = |q: &str, from, on, here| t.seek(q, from, on, here);
        assert_eq!((f("abc", 0, true, true), f("abc", 1, true, true), f("abc", 1, true, false), f("abc", 4, true, false)), (Some(1), Some(1), Some(2), Some(1)));
        assert_eq!((f("abc", 1, false, false), f("Ab", 2, true, false), f("告", 3, true, true)), (Some(4), Some(1), Some(0)));
        assert_eq!((f("nothing", 0, true, true), f("", 0, true, true)), (None, None));
        // The only match is found again.
        assert_eq!((f("zzz", 3, true, false), f("zzz", 3, false, false)), (Some(3), Some(3)));
        assert_eq!((t.found("abc"), t.found("报")), ((0, 3), (1, 1)));
    }
    #[test]
    fn columns_go_when_there_is_no_room() {
        for room in 284..2600 {
            let (l, m, r) = widths(room as f32);
            assert_eq!(l.map_or(0.0, |w| w + LINE) + m + r.map_or(0.0, |w| w + LINE), room as f32);
            assert!(r.is_none_or(|r| r <= m && r >= 200.0) && l.is_none_or(|l| l <= m && l >= 150.0 && r.is_some()) && m >= 230.0, "{room}");
        }
        assert_eq!([300.0, 500.0, 804.0].map(|w| { let c = widths(w); (c.0.is_some(), c.2.is_some()) }), [(false, false), (false, true), (true, true)]);
    }
}
