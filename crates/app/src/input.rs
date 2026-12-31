//! What the pointer, keyboard and clipboard do, and drawing a frame.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bowu_core::actions;
use qingqi::apps;
use qingqi::bar::Control;
use bowu_core::list::SortBy;
use bowu_core::ops::Conflict;
use bowu_core::places::{self, Place, Target};
use qingqi::el::{El, Grip, el};
use qingqi::edit::TextEdit;
use qingqi::font::Fonts;
use qingqi::keys::Key;
use qingqi::paint::Painter;
use qingqi::way::Way;
use qingqi::window::{AROUND, Button, Cursor, Event, Popup, Program, Side, Take, Window};

use crate::fade::{Bar, Fade};
use crate::keys;
use crate::menu::{self, Item};
use crate::prefs::View;
use crate::state::{App, Dialog, Goes, Guests, Loc, Spots};
use crate::view::{self, Grid};

/// What pressing something does.
#[derive(Clone)]
pub enum Act {
    /** Swallows the press. */ Nothing,
    /** One of the window's own buttons. */ Window(Control), MainMenu, Back, Forward, Up, Home, Find, Side, Place(Place), Eject(Place), Tab(usize), CloseTab(usize), Jobs, CancelJob(u64),
    /** The folder's own ground beside its files. */ Around, Area, File(usize), /** In the folder above, and in the one at the right. */ Above(usize), Under(usize), Bar(Strip), Sort(SortBy), Item(bool, usize),
    OpenUrl(&'static str),
    Ok, Cancel, Pick(Conflict), Format(usize), Action(Option<usize>), MoveAction(usize, usize), RemoveAction(usize), Type(usize), App(usize), Default, Mode(u32, usize), Exec, Field(Field),
    /** For another program: the main button. */ Accept, Leave, NewDir, View, /** Shows or hides the sidebar on the right. */ Preview, Filters, /** Opens a question's options. */ Options(usize), /** Turns a yes or no question over. */ Flip(usize),
    /** Beside the large preview, and on it. */ Shut, Look, Pause, Sound, Seek, Volume,
}
/// What a scroll bar moves: the files, or in columns what's beside them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Strip { Files, Above, Under, /** In the large preview. */ Over }
impl Strip { pub fn key(self) -> &'static str { match self { Strip::Files => "bar", Strip::Above => "bar-above", Strip::Under => "bar-under", Strip::Over => "bar-over" } } }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field { Path, Search, /** In columns, what the cursor is to jump to. */ Find, /** What a file is saved as. */ Name, /** In the dialog, by its place there. */ Dialog(usize) }

#[derive(Default)]
enum Held { #[default] None, /** Pressed something that acts when let go. */ On(String), /** One of the places, on its way to another spot. */ Sort(Sort), /** A file, which may be dragged off. Bool: select it when let go. */ File(PathBuf, f32, f32, bool), Band, /** Where on its handle the scroll bar was taken. */ Bar(Strip, f32), Text(Field), /** The bar for the time, in the large preview, and how far from its middle the knob was taken. */ Seek(f32), /** The same for the volume. */ Volume(f32) }

/// A place being dragged: which one, how far below its top it was taken, where the pointer is, and before which one it would go now.
pub struct Sort { pub id: places::Id, pub place: Place, grab: f32, at: (f32, f32), pub to: Option<usize>, tick: Instant }
impl Sort { /** Where its top is drawn. */ pub fn top(&self) -> f32 { self.at.1 - self.grab } }
/// The key of a place that can be dragged, by its number.
const PLACE: &str = "place-0-";
/// How long places take to make room, in seconds.
const SLIDE: f32 = 0.1;

/// What's below a dialog or the large preview, and around them. It takes presses so that nothing under it does.
pub fn is_ground(e: &El<Act>) -> bool { matches!(e.action, Some(Act::Nothing | Act::Look | Act::Shut)) || e.key == "scrim" }

/// Everything that opens over the window. The veil darkens it behind dialogs.
#[derive(Default)]
pub struct Fades { pub dialog: Fade<Act>, pub veil: Fade<Act>, /** The large preview and what darkens the window behind it. */ pub look: Fade<Act>, pub shade: Fade<Act>, pub jobs: Fade<Act>, /** The volume in it. */ pub loud: Fade<Act> }

/// The large preview, a dialog and which kind, and a menu.
type Front = (bool, Option<std::mem::Discriminant<crate::state::Dialog>>, bool);
/// What was pressed last, and what was in front then. The window only counts presses in one place, whatever is there.
#[derive(Default)]
struct Presses { on: Option<(Front, PathBuf)>, /** The second press in a row, on the same thing as the first. */ twice: bool }
impl Presses { fn then(self, front: Front, on: PathBuf, clicks: u32) -> Self { let on = Some((front, on)); Presses { twice: clicks == 2 && self.on == on, on } } }

pub struct Ui {
    pub fades: Fades, /** The window's own buttons, where we have to draw them. */ pub frame: Option<qingqi::bar::Bar>,
    pub tree: El<Act>, /** The open menus, each on the one before, with their popup's number and where it is. */ pub menus: Vec<(u64, [f32; 4], El<Act>)>, /** The keys have moved the light in a menu, and the pointer hasn't since it was there. */ keyed: Option<(f32, f32)>, pointer: (f32, f32), pub hot: String, held: Held, presses: Presses, /** The key that's held down has opened or closed something, and does no more until it's pressed again. */ spent: bool, at: Option<(f32, f32)>, /** Where the left button went down. */ pressed: (f32, f32), /** How far places are from where they belong, and how fast they get there. */ pub slides: HashMap<places::Id, (f32, f32)>, slid: Option<Instant>,
    /// How far the files are scrolled, in points, and where the wheel wants them.
    pub scroll: f32, target: Option<f32>, speed: f32, moved: Option<Instant>, tick: Option<Instant>,
    /// The files' scroll bar.
    pub bar: Bar,
    /// Those of the folder above, of what's at the right, and of the large preview.
    pub side: [Bar; 3],
    /// Other things that scroll, by key.
    pub scrolls: HashMap<String, f32>,
    pub grid: Grid, /** What the grid was worked out for. */ pub grid_of: (u64, u64, [u32; 3], usize, View),
    /// The arrangement the rows on screen are from.
    /** Which field had the keys in the last frame. */ keys_in: Option<Field>, /** Which dialog the last frame had. */ asked: Option<std::mem::Discriminant<crate::state::Dialog>>, drawn: u64,
    /// The folders beside the files in the last frame.
    beside: [Option<PathBuf>; 2],
    pub area: [f32; 4],
    /// Where the preview is, when there is one, and whether the window has room for it.
    pub pane: Option<[f32; 4]>, pub roomy: bool,
    /// Where the folder above is, in columns with room for it.
    pub left: Option<[f32; 4]>,
    /// What's said of a search among the names.
    pub found: String,
    /// What's said of several selected files there.
    pub many: String,
    pub status: Option<String>,
    /// Whether what's held over the window comes from it.
    pub over_own: bool, pub dragged: Vec<PathBuf>,
    /// Where files are held over the window, those that come from elsewhere, and what was last found out for: the folder, and whether Ctrl is held.
    over_at: Option<(f32, f32)>, guests: Option<Arc<Guests>>, spots: Spots, over_for: Option<(Option<PathBuf>, bool)>,
    ids: Cell<u32>, family: String,
    /// Whether the volume's slider was there in the last frame, and the part of a step fingers have gone.
    pub loud: bool, turned: f32,
    /// How much of the search is there, in which tab, and what was searched for while it goes.
    pub find: Way, find_of: u64, pub said: TextEdit,
}
/// How long the search takes to come and to go.
const FIND: f32 = 0.18;
impl Default for Ui { fn default() -> Self { Ui { fades: Fades::default(), frame: None, tree: el(), menus: vec![], keyed: None, pointer: (-1.0, -1.0), hot: String::new(), held: Held::None, presses: Presses::default(), spent: false, beside: [None, None], at: None, pressed: (0.0, 0.0), slides: HashMap::new(), slid: None, scroll: 0.0, target: None, speed: 0.0, moved: None, tick: None, bar: Bar::default(), side: Default::default(), left: Some([0.0; 4]), found: String::new(), scrolls: HashMap::new(), grid: Grid::default(), grid_of: Default::default(), keys_in: None, asked: None, drawn: 0, area: [0.0; 4], pane: None, roomy: true, many: String::new(), status: None, over_own: false, dragged: vec![], over_at: None, guests: None, spots: Spots::new(), over_for: None, ids: Cell::new(0), family: String::new(), loud: false, turned: 0.0, find: Way::new(0.0, FIND), find_of: 0, said: TextEdit::default() } } }
impl Ui {
    pub fn next_id(&self) -> u32 { self.ids.set(self.ids.get().wrapping_add(1)); self.ids.get() }
    pub fn stop(&mut self) { (self.target, self.speed, self.tick) = (None, 0.0, None); }
    /// Whether the pointer is on the files' scroll bar or drags it.
    pub fn on_bar(&self) -> bool { self.on_strip(Strip::Files) }
    pub fn on_strip(&self, s: Strip) -> bool { matches!(self.held, Held::Bar(h, _) if h == s) || matches!(self.held, Held::None) && self.hot == s.key() }
    pub fn bar_of(&self, s: Strip) -> &Bar { match s { Strip::Files => &self.bar, Strip::Above => &self.side[0], Strip::Under => &self.side[1], Strip::Over => &self.side[2] } }
    pub fn sort(&self) -> Option<&Sort> { if let Held::Sort(s) = &self.held { Some(s) } else { None } }
    fn most(&self) -> f32 { (self.grid.total() - self.area[3]).max(0.0) }
    fn hit(&self, x: f32, y: f32) -> Option<&El<Act>> { self.under(x, y, &|e| e.action.is_some()) }
    /// Nothing is lit, whatever was before.
    pub fn unlight(&mut self) { self.hot.clear(); self.keyed = None; }
    /// The menu there, and where that is on it.
    fn menu_at(&self, x: f32, y: f32) -> Option<(&El<Act>, f32, f32)> { self.menus.iter().rev().find(|(_, r, _)| x >= r[0] && y >= r[1] && x < r[0] + r[2] && y < r[1] + r[3]).map(|(_, r, e)| (e, x - r[0] + AROUND, y - r[1] + AROUND)) }
    /// Nothing in the window while a menu is open.
    fn under(&self, x: f32, y: f32, want: &impl Fn(&El<Act>) -> bool) -> Option<&El<Act>> { if self.menus.is_empty() { self.tree.hit(x, y, want) } else { let (e, x, y) = self.menu_at(x, y)?; e.hit(x, y, want) } }
}

fn fields(d: &mut Dialog) -> Vec<&mut TextEdit> {
    match d {
        Dialog::Rename(_, e) | Dialog::NewDir(e) | Dialog::NewFile(e, _) | Dialog::Select(e) | Dialog::NameBookmark(_, e) | Dialog::OpenWith { filter: e, .. } | Dialog::Unlock { password: e, .. } => vec![e],
        Dialog::Batch { find: a, with: b, .. } | Dialog::Archive { name: a, password: b, .. } | Dialog::Login { user: a, password: b, .. } => vec![a, b],
        Dialog::EditAction { fields, .. } => fields.iter_mut().collect(),
        _ => vec![],
    }
}

impl App {
    fn edit(&mut self, f: Field) -> Option<&mut TextEdit> {
        match f { Field::Path => Some(&mut self.path), Field::Search => self.tab_mut().search.as_mut(), Field::Find => self.tab_mut().find.as_mut(), Field::Name => self.choose.as_mut().map(|c| &mut c.name), Field::Dialog(i) => fields(self.dialog.as_mut()?).into_iter().nth(i) }
    }
    /// The field being typed in. A dialog's come first.
    fn focused(&mut self) -> Option<Field> {
        if let Some(d) = &mut self.dialog { return fields(d).iter().position(|e| e.focused).map(Field::Dialog); }
        if self.path.focused { Some(Field::Path) } else if self.tab().search.as_ref().is_some_and(|e| e.focused) { Some(Field::Search) } else if self.tab().find.as_ref().is_some_and(|e| e.focused) { Some(Field::Find) } else { self.choose.as_ref().is_some_and(|c| c.name.focused).then_some(Field::Name) }
    }
    fn focus(&mut self, f: Option<Field>) {
        if f != Some(Field::Find) && !matches!(f, Some(Field::Dialog(_))) { self.end_find(true); }
        self.path.focused = false;
        if let Some(c) = &mut self.choose { c.name.focused = false; }
        if let Some(e) = &mut self.tab_mut().search { e.focused = false; }
        if let Some(d) = &mut self.dialog { for e in fields(d) { e.focused = false; } }
        if let Some(e) = f.and_then(|f| self.edit(f)) { e.focused = true; }
    }
    fn typed_in(&mut self, f: Field) { if f == Field::Search { self.search(); } else if f == Field::Find { self.find_typed(); } }

    /// A key in a text field. Those it has no use for go on to the window's shortcuts.
    fn edit_key(&mut self, f: Field, k: &Key, w: &mut Window) -> bool {
        let m = w.key_mods();
        match k {
            Key::Escape => { match f { Field::Path => { let i = self.cur; self.switch(i); self.path.focused = false; } Field::Search => keys::stop_search(self), Field::Find => self.end_find(false), Field::Name => self.leave(), Field::Dialog(_) => self.cancel() } return true; }
            // What it opened may be held against it.
            Key::Enter if w.is_repeat() => return true,
            Key::Enter => {
                match f {
                    Field::Path => self.go_text(),
                    Field::Name => self.accept(),
                    Field::Find => self.end_find(true),
                    Field::Search => if self.tab().shown.len() == 1 { let p = self.shown().next().map(|e| e.path.clone()); if let Some(p) = p { self.click(&p, false, false); self.open_chosen(false); } },
                    Field::Dialog(_) => if !matches!(self.dialog, Some(Dialog::OpenWith { .. })) { self.confirm(); },
                }
                return true;
            }
            Key::Tab => {
                if let Field::Dialog(i) = f && let Some(d) = &mut self.dialog {
                    let n = fields(d).len();
                    let to = Field::Dialog((i + if m.shift { n - 1 } else { 1 }) % n);
                    self.focus(Some(to));
                    if let Some(e) = self.edit(to) { let n = e.text.len(); e.set_selection(0, n); }
                } else { self.focus(None); }
                return true;
            }
            Key::Command('v') => { self.paste_text(w); return true; }
            Key::Down | Key::Up if f == Field::Find => { self.focus(None); return false; }
            Key::Down if f == Field::Search => { self.focus(None); return false; }
            _ => {}
        }
        let Some(e) = self.edit(f) else { return false };
        let old = e.text.len();
        match k {
            Key::Text(t) if !m.alt && !m.logo => e.insert(t),
            Key::Left | Key::Right if !m.alt => {
                let right = *k == Key::Right;
                let to = if !m.shift && !e.range().is_empty() { if right { e.range().end } else { e.range().start } } else { e.step(right, m.ctrl) };
                e.go(to, m.shift);
                return true;
            }
            Key::Home | Key::End if !m.alt => { let to = if *k == Key::End { e.text.len() } else { 0 }; e.go(to, m.shift); return true; }
            Key::Backspace | Key::Delete => e.erase(*k == Key::Delete, m.ctrl),
            Key::Command('a') => { let n = e.text.len(); e.set_selection(0, n); return true; }
            Key::Command(c @ ('c' | 'x')) => { if !e.selected().is_empty() { w.copy_text(e.selected()); if *c == 'x' { e.insert(""); } } }
            Key::Command('z') => e.undo(!m.shift),
            Key::Command('y') => e.undo(false),
            _ => return false,
        }
        if e.text.len() != old || matches!(k, Key::Text(_)) { self.typed_in(f); }
        true
    }

    fn act(&mut self, a: Act, w: &mut Window) {
        match a {
            Act::Shut => self.large = None, Act::Pause => self.pause(), Act::Sound => self.sound(), Act::Look | Act::Seek | Act::Volume => {}
            Act::Nothing | Act::Around | Act::Area | Act::Side | Act::File(_) | Act::Bar(_) | Act::Field(_) => {}
            Act::Window(c) => w.control(c),
            Act::MainMenu => { let v = menu::main(self); self.menu_by("menu", Side::Below, v); }
            Act::Back => self.back(), Act::Forward => self.forward(), Act::Up => self.up(), Act::Home => self.go(Loc::Dir(qingqi::home())),
            Act::Find => if self.tab().search.is_some() { keys::stop_search(self) } else { self.focus(None); keys::start_search(self) },
            Act::Place(p) => self.open_place(&p.target, Goes::Here),
            Act::Eject(p) => self.eject(&p, false),
            Act::Tab(i) => self.switch(i), Act::CloseTab(i) => self.close_tab(i, w),
            Act::Jobs => self.flip_jobs(),
            Act::CancelJob(id) => self.cancel_job(id),
            Act::Above(i) => self.press_above(i), Act::Under(i) => self.press_under(i),
            Act::Sort(b) => self.sort_by(b),
            Act::Accept => self.accept(), Act::Leave => self.leave(), Act::NewDir => self.new_dialog(None, true), Act::View => { let v = menu::views(self); self.menu_by("view", Side::Below, v); }
            Act::Preview => self.toggle_preview(),
            Act::Filters => if let Some(c) = &self.choose { let v = c.request.filters.iter().enumerate().map(|(i, f)| menu::tick(&view::filter_name(f), i == c.request.filter, menu::Cmd::Filter(i))).collect(); self.menu_by("filters", Side::Above, v); },
            Act::Options(i) => if let Some(q) = self.choose.as_ref().and_then(|c| c.request.choices.get(i)) { let v = q.options.iter().enumerate().map(|(n, o)| menu::tick(&o.1, o.0 == q.value, menu::Cmd::Option(i, n))).collect(); self.menu_by(&format!("choice-{i}"), Side::Above, v); },
            Act::Flip(i) => if let Some(q) = self.choose.as_mut().and_then(|c| c.request.choices.get_mut(i)) { q.value = if q.value == "true" { "false" } else { "true" }.into(); },
            Act::Item(top, i) => {
                let Some(m) = &mut self.menu else { return };
                if let Some(c) = m.choice(top, i) { menu::run(self, c, w); } else if top && matches!(m.items.get(i), Some(Item::Sub { .. })) { m.sub = Some(i); }
            }
            Act::Ok | Act::Cancel | Act::Pick(_) | Act::Action(_) | Act::OpenUrl(_) => self.answer(a),
            Act::Format(i) => if let Some(Dialog::Archive { format, .. }) = &mut self.dialog { *format = i; },
            Act::MoveAction(a, b) => { self.custom.swap(a, b); self.save_actions(); }
            Act::RemoveAction(i) => { self.custom.remove(i); self.save_actions(); }
            Act::Type(i) => if let Some(Dialog::EditAction { action, .. }) = &mut self.dialog { action.types[i] = !action.types[i]; },
            Act::Default => if let Some(Dialog::OpenWith { default, .. }) = &mut self.dialog { *default = !*default; },
            Act::App(i) => if let Some(Dialog::OpenWith { paths, mime, default, .. }) = self.dialog.take() && let Some(a) = self.apps.get(i).cloned() {
                if default { let r = apps::set_default(&a, mime); self.check(qingqi::lang::tr("Couldn't set the default", "设置默认程序失败"), r); }
                self.launch(move |f| f.open_with(&a, &paths));
            },
            Act::Mode(shift, i) => { let dir = matches!(&self.dialog, Some(Dialog::Properties { entries, .. }) if entries[0].is_dir); self.set_mode(|m| actions::access(m, shift, i, dir)); }
            // Whoever may read it may then run it.
            Act::Exec => self.set_mode(|m| if m & 0o111 != 0 { m & !0o111 } else { m | ((m & 0o444) >> 2) }),
        }
    }

    /// The menu of a button, a little away from it.
    fn menu_by(&mut self, key: &str, side: Side, v: Vec<Item>) {
        let Some(r) = self.ui.tree.find(&|e| e.key == key).map(|e| e.rect) else { return };
        self.open_menu_at([r[0], r[1] - 4.0, r[2], r[3] + 8.0], side, v);
    }
    /// The menu for what's chosen, at the cursor, or for the folder.
    pub fn menu_by_key(&mut self, w: &mut Window) {
        self.key_menu(w);
        // What it opens under the pointer isn't lit until that moves.
        if self.menu.is_some() { self.ui.keyed = Some(self.ui.pointer); }
    }
    fn key_menu(&mut self, w: &mut Window) {
        let on = self.tab().cursor.clone().and_then(|p| self.shown().position(|e| e.path == p));
        let a = self.ui.area;
        let at = on.and_then(|i| self.ui.tree.find(&|e| matches!(e.action, Some(Act::File(n)) if n == i))).map(|e| e.rect).filter(|r| r[1] + r[3] > a[1] && r[1] < a[1] + a[3]);
        self.focus(None);
        let on = self.chosen();
        if on.is_empty() { return self.background_menu(a[0] + 12.0, a[1] + 12.0, w); }
        let v = menu::files(self);
        // Below its name, so that it can still be seen.
        self.open_menu_at(at.map_or([a[0] + 12.0, a[1] + 12.0, 1.0, 1.0], |r| [r[0] + (r[2] / 3.0).min(60.0), r[1], 1.0, r[3]]), Side::Below, v);
        if let Some(m) = &mut self.menu { m.on = Some(on); }
    }
    /// Arrows move the light in a menu, and Enter chooses.
    pub fn menu_key(&mut self, k: &Key, w: &mut Window) {
        let Some(m) = &mut self.menu else { return };
        let of = |s: &str, top: bool| s.strip_prefix(&format!("item-{top}-"))?.parse::<usize>().ok();
        let top = m.sub.is_none() || of(&self.ui.hot, false).is_none();
        let at = of(&self.ui.hot, top);
        let sub = at.filter(|i| top && matches!(m.items.get(*i), Some(Item::Sub { .. })));
        let to = match k {
            Key::Escape => { self.menu = None; return; }
            Key::Down => m.next(top, at, 1).map(|i| (top, i)),
            Key::Up => m.next(top, at, -1).map(|i| (top, i)),
            Key::Home => m.next(top, None, 1).map(|i| (top, i)),
            Key::End => m.next(top, None, -1).map(|i| (top, i)),
            Key::Left if !top => m.sub.take().map(|i| (true, i)),
            Key::Right | Key::Enter if sub.is_some() => { m.sub = sub; m.next(false, None, 1).map(|i| (false, i)) }
            Key::Enter if !w.is_repeat() => return if let Some(i) = at { self.act(Act::Item(top, i), w); },
            _ => return,
        };
        let Some((top, i)) = to else { return };
        if top { m.sub = None; }
        self.ui.hot = format!("item-{top}-{i}");
        self.ui.keyed = Some(self.ui.pointer);
        // In a long one it may be out of sight.
        if let Some((_, r, e)) = self.ui.menus.get(!top as usize) && let Some(s) = e.scroll {
            let end = view::height(&m.list(top)[..=i]);
            self.ui.scrolls.insert(e.key.clone(), s.min(end - 48.0).max(end - r[3]));
        }
    }

    /// What a scroll bar is for: how far that's scrolled, how much is in sight, and how high all of it is.
    pub fn strip(&self, s: Strip) -> Option<(f32, f32, f32)> {
        match s {
            Strip::Files => Some((self.ui.scroll, self.ui.area[3], self.ui.grid.total())),
            Strip::Over => self.quick_extent(),
            _ if !self.columns() => None,
            Strip::Above => { let (view, total) = (self.ui.left?[3], self.above.total()); Some((self.ui.scrolls.get("above").copied().unwrap_or(0.0).clamp(0.0, (total - view).max(0.0)), view, total)) }
            Strip::Under => { let r = self.ui.pane?; crate::preview::extent(self, [r[2], r[3]]).map(|e| (e.1, e.2, e.3)) }
        }
    }

    /// Where a scroll bar's strip begins.
    fn strip_top(&self, s: Strip) -> f32 { if s != Strip::Over { return self.ui.area[1]; } self.ui.tree.find(&|e| e.key == s.key()).map_or(0.0, |e| e.rect[1]) }

    fn path_of(&self, i: usize) -> Option<PathBuf> { self.shown().nth(i).map(|e| e.path.clone()) }

    /// What's in front of the files.
    fn front(&self) -> Front { (self.large.is_some(), self.dialog.as_ref().map(std::mem::discriminant), self.menu.is_some()) }
    /// A press on what was behind something that has just opened doesn't go on.
    pub fn let_go(&mut self) { (self.ui.held, self.band, self.drop_on) = (Held::None, None, None); }

    fn down(&mut self, b: Button, x: f32, y: f32, clicks: u32, w: &mut Window) {
        // Another button in the middle of it takes it back.
        if self.ui.sort().is_some() { return self.end_sort(false); }
        if b == Button::Left { self.ui.pressed = (x, y); }
        let last = std::mem::take(&mut self.ui.presses);
        let free = self.dialog.is_none() && self.large.is_none();
        if free && b == Button::Back { return self.back(); }
        if free && b == Button::Forward { return self.forward(); }
        // Beside an open menu. The right button goes on to open another one there.
        if self.menu.is_some() && self.ui.menu_at(x, y).is_none() { self.menu = None; self.ui.menus.clear(); if b != Button::Right { return; } }
        // Where there's nothing on the toolbar it moves the window.
        let on = if self.ui.menu_at(x, y).is_some() { Grip::No } else { self.ui.tree.grip_at(x, y, &is_ground) };
        if w.grip(on, b, x, y, clicks) { return; }
        let Some((key, name, a)) = self.ui.hit(x, y).map(|e| (e.key.clone(), e.label.clone(), e.action.clone().unwrap())) else { return };
        // The files have changed since the last frame, and this row may be another one's by now.
        if matches!(a, Act::File(_)) && self.ui.drawn != self.arranged { return w.redraw(); }
        if matches!(a, Act::Above(_) | Act::Under(_)) && (self.ui.beside != self.beside_dirs() || self.row_beside(&a).is_none_or(|e| e.name != name)) { return w.redraw(); }
        let on = match &a { Act::File(i) => self.path_of(*i).unwrap_or_default(), _ => PathBuf::from(&key) };
        self.ui.presses = last.then(self.front(), on, clicks);
        let m = w.mods();
        self.ui.stop();
        match (b, &a) {
            (Button::Left, Act::Field(f)) => {
                let f = *f;
                self.focus(Some(f));
                let to = self.byte_under(f, x);
                if let Some(e) = self.edit(f) {
                    if clicks == 2 { e.go(to, false); let a = if to == 0 { 0 } else { e.step(false, true) }; let z = e.step(true, true); e.set_selection(a, z); } else if clicks > 2 { let n = e.text.len(); e.set_selection(0, n); } else { e.go(to, m.shift); }
                }
                self.ui.held = Held::Text(f);
            }
            (Button::Left, Act::File(i)) => {
                self.focus(None);
                let Some(p) = self.path_of(*i) else { return };
                // Pressing one of several keeps them all, in case they're dragged.
                let wait = self.tab().selected.contains(&p);
                if !wait { self.click(&p, m.ctrl, m.shift); }
                self.ui.held = Held::File(p, x, y, wait);
            }
            (Button::Left, Act::Area) => {
                self.focus(None);
                if self.choose.as_ref().is_some_and(|c| !c.multiple()) { let t = self.tab_mut(); t.selected.clear(); t.aimed = false; return w.redraw(); }
                if self.columns() && m.ctrl { self.tab_mut().take_click(); }
                self.band_base = if m.ctrl || m.shift { self.tab().selected.clone() } else { Default::default() };
                if self.columns() { if !m.ctrl && !m.shift { self.tab_mut().clear_marks(); } self.tab_mut().visual = None; }
                self.tab_mut().selected = self.band_base.clone();
                let c = self.in_files(x, y);
                self.band = Some([c.0, c.1, c.0, c.1]);
                self.ui.held = Held::Band;
            }
            (Button::Left, Act::Bar(s)) => if let Some((at, view, total)) = self.strip(*s) {
                let (top, h) = view::handle(at, view, total);
                let on = y - self.strip_top(*s);
                self.ui.held = Held::Bar(*s, if on >= top && on <= top + h { on - top } else { h / 2.0 });
                self.motion(x, y, w);
            },
            (Button::Left, Act::Volume) => self.ui.held = Held::Volume(self.hold_loud(y)),
            (Button::Left, Act::Seek) => self.ui.held = Held::Seek(self.hold_time(x)),
            (Button::Left, _) => self.ui.held = Held::On(key),
            (Button::Middle, Act::Place(p)) => { let t = p.target.clone(); self.open_place(&t, Goes::Tab); }
            (Button::Middle, Act::Tab(i)) => { let i = *i; self.close_tab(i, w); }
            (Button::Middle, Act::File(i)) => { let e = self.shown().nth(*i).cloned(); if let Some(e) = e && e.is_dir && matches!(self.tab().loc, Loc::Dir(_)) { let c = self.cur; self.open_tab(Loc::Dir(e.path)); self.switch(c); } }
            (Button::Right, Act::File(i)) => {
                let Some(p) = self.path_of(*i) else { return };
                self.focus(None);
                if !self.tab().selected.contains(&p) { self.click(&p, false, false); }
                if self.tab().selected.is_empty() && self.chosen().is_empty() { return self.background_menu(x, y, w); }
                let (v, on) = (menu::files(self), self.chosen());
                self.open_menu(x, y, v);
                if let Some(m) = &mut self.menu { m.on = Some(on); }
            }
            (Button::Right, Act::Above(_) | Act::Under(_)) => {
                let Some(e) = self.row_beside(&a) else { return };
                self.focus(None);
                if self.usable(&e) { self.menu_beside(x, y, e); } else { self.background_menu(x, y, w); }
            }
            (Button::Right, Act::Area | Act::Around) => { self.focus(None); self.background_menu(x, y, w); }
            (Button::Right, Act::Side) => { let v = menu::sidebar(self); self.open_menu(x, y, v); }
            (Button::Right, Act::Place(p)) => { let v = menu::place(p); self.open_menu(x, y, v); }
            _ => {}
        }
    }

    fn up_at(&mut self, x: f32, y: f32, w: &mut Window, clicks: u32) {
        // Its last way may not have been drawn yet.
        if let Held::Sort(s) = &mut self.ui.held { s.at = (x, y); self.sort_along(); return self.end_sort(true); }
        match std::mem::take(&mut self.ui.held) {
            Held::On(k) => if let Some(a) = self.ui.hit(x, y).filter(|e| e.key == k).and_then(|e| e.action.clone()) {
                // The columns have moved on after the first click of two, and something else is there now.
                if self.ui.presses.twice && matches!(a, Act::Look | Act::Pause) && k != "look-pause" { return self.open_shown(false); }
                // The second click of two would close the search again.
                if clicks < 2 || !matches!(a, Act::Above(_) | Act::Under(_) | Act::Find) { self.act(a, w); }
            },
            Held::File(p, _, _, wait) => {
                let (m, Some(e)) = (w.mods(), self.shown().find(|e| e.path == p).cloned()) else { return };
                if self.ui.presses.twice && !m.ctrl && !m.shift { self.open(&e, false); } else if wait { self.click(&e.path, m.ctrl, m.shift); }
            }
            Held::Band => self.band = None,
            Held::Seek(_) => self.drop_time(),
            Held::Volume(_) => self.drop_loud(),
            _ => {}
        }
    }

    fn byte_under(&mut self, f: Field, x: f32) -> usize {
        let tree = std::mem::replace(&mut self.ui.tree, el());
        let r = self.edit(f).and_then(|e| tree.find(&|t| t.field.is_some() && matches!(t.action, Some(Act::Field(g)) if g == f)).map(|t| t.byte_at(e, x))).unwrap_or(0);
        self.ui.tree = tree;
        r
    }
    fn in_files(&self, x: f32, y: f32) -> (f32, f32) { (x - self.ui.area[0], y - self.ui.area[1] + self.ui.scroll) }

    fn motion(&mut self, x: f32, y: f32, w: &mut Window) {
        self.ui.at = Some((x, y));
        // A menu that opened under it doesn't take the light from the keys. The same place may come a little off from there.
        if self.menu.is_some() && self.ui.keyed.is_some_and(|k| (k.0 - x).abs() < 1.0 && (k.1 - y).abs() < 1.0) { return; }
        (self.ui.keyed, self.ui.pointer) = (None, (x, y));
        let (a, b) = self.ui.pressed;
        if let Held::On(k) = &self.ui.held && let Some(i) = k.strip_prefix(PLACE).and_then(|i| i.parse::<usize>().ok()) && (x - a).hypot(y - b) > 6.0 {
            let r = self.ui.tree.find(&|e| e.key == *k).map(|e| e.rect);
            let v = self.shown_places();
            if let (Some(r), Some(p)) = (r, v.get(i)) {
                self.ui.held = Held::Sort(Sort { id: places::ids(&v)[i].clone(), place: p.clone(), grab: b - r[1], at: (x, y), to: None, tick: Instant::now() });
                self.ui.hot.clear();
                return w.redraw();
            }
        }
        match self.ui.held {
            Held::Sort(ref mut s) => { s.at = (x, y); w.redraw(); }
            Held::File(ref p, a, b, _) if (x - a).hypot(y - b) > 6.0 => {
                let p = p.clone();
                self.ui.held = Held::None;
                // It went away under the pointer.
                if !self.shown().any(|e| e.path == p) { return; }
                if !self.tab().loc.real() || self.choose.is_some() { return; }
                if !self.tab().selected.contains(&p) { self.click(&p, false, false); }
                let mut v = self.chosen_paths();
                let uris: String = v.iter().map(|p| qingqi::to_uri(p) + "\r\n").collect();
                let text = v.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n");
                // The one under the pointer is on top.
                if let Some(n) = v.iter().position(|q| *q == p) { v.swap(0, n); }
                self.ui.dragged = v;
                w.drag(vec![("text/uri-list".into(), uris.into_bytes()), ("text/plain;charset=utf-8".into(), text.into_bytes())]);
                w.redraw();
            }
            Held::Band => {
                let c = self.in_files(x, y);
                if let Some(b) = &mut self.band { (b[2], b[3]) = c; }
                let Some(b) = self.band else { return };
                let mut sel = self.band_base.clone();
                sel.extend(self.shown().enumerate().filter(|(i, _)| self.ui.grid.touches(*i, b)).map(|(_, e)| e.path.clone()));
                self.tab_mut().selected = sel;
                self.keep_usable();
                self.ui.status = None;
                w.redraw();
            }
            Held::Bar(s, grab) => {
                let Some((at, view, total)) = self.strip(s) else { return };
                let (_, h) = view::handle(at, view, total);
                let to = ((y - self.strip_top(s) - grab) / (view - h).max(1.0)).clamp(0.0, 1.0) * (total - view).max(0.0);
                match s {
                    Strip::Files => self.ui.scroll = to,
                    Strip::Over => self.scroll_quick(to - at),
                    Strip::Above => { self.ui.scrolls.insert("above".into(), to); }
                    Strip::Under => if let Some(r) = self.ui.pane && let Some(e) = crate::preview::extent(self, [r[2], r[3]]) { self.ui.scrolls.insert(e.0, to); },
                }
                w.redraw();
            }
            Held::Volume(off) => { self.drag_loud(y - off); w.redraw(); }
            Held::Seek(off) => { self.drag_time(x - off, true); w.redraw(); }
            Held::Text(f) => { let to = self.byte_under(f, x); if let Some(e) = self.edit(f) { e.go(to, true); } w.redraw(); }
            _ => {
                let (key, act) = self.ui.hit(x, y).map(|e| (e.key.clone(), e.action.clone())).unwrap_or_default();
                w.set_cursor(if matches!(act, Some(Act::Field(_))) { Cursor::Text } else { Cursor::Default });
                if key == self.ui.hot { if self.loud_open() != self.ui.loud { w.redraw(); } return; }
                self.ui.hot = key;
                if let Some(Act::Item(true, i)) = act && let Some(m) = &mut self.menu { m.sub = matches!(m.items.get(i), Some(Item::Sub { .. })).then_some(i); }
                if self.menu.is_some() { w.redraw_popups(); } else { w.redraw(); }
            }
        }
    }

    fn wheel(&mut self, dy: f32, wheel: bool, end: bool, w: &mut Window) {
        let Some((x, y)) = self.ui.at else { return };
        let over = self.large.is_some() && self.dialog.is_none();
        let modal = self.menu.is_some() || self.dialog.is_some() || over;
        if over && self.menu.is_none() && self.loud_open() {
            // The wheel goes by steps, fingers as far as they go.
            self.ui.turned = if wheel { 0.0 } else { self.ui.turned - dy * 0.4 };
            let by = if wheel { -5.0 * dy.signum() * (dy != 0.0) as u8 as f32 } else { self.ui.turned.trunc() };
            self.ui.turned -= if wheel { 0.0 } else { by };
            if by != 0.0 { self.step_loud(by as i32); w.redraw(); }
            return;
        }
        let on = self.ui.under(x, y, &|e| if e.key == "area" || e.key == "files" { !modal } else { e.scroll.is_some() && (!over || e.key.starts_with("over-")) }).map(|e| (e.key.clone(), e.scroll));
        let Some((key, at)) = on else { return };
        let at = at.filter(|_| key != "area");
        if w.mods().ctrl && !modal { if wheel && dy != 0.0 { self.zoom(if dy < 0.0 { 1 } else { -1 }); w.redraw(); } return; }
        if let Some(at) = at { self.ui.scrolls.insert(key, at + dy * if wheel { 4.0 } else { 1.0 }); return w.redraw(); }
        let (now, most) = (Instant::now(), self.ui.most());
        if wheel { let from = self.ui.target.unwrap_or(self.ui.scroll); self.ui.speed = 0.0; self.ui.target = Some((from + dy * 6.0).clamp(0.0, most)); }
        else if end { if self.ui.speed.abs() < 80.0 || self.ui.moved.is_none_or(|t| t.elapsed() > Duration::from_millis(60)) { self.ui.speed = 0.0; } }
        else {
            let dt = self.ui.moved.map_or(1.0, |t| (now - t).as_secs_f32()).clamp(0.002, 1.0);
            self.ui.target = None;
            self.ui.tick = None;
            self.ui.speed = self.ui.speed * 0.6 + dy / dt * 0.4;
            self.ui.scroll = (self.ui.scroll + dy).clamp(0.0, most);
            self.ui.moved = Some(now);
            return w.redraw();
        }
        self.ui.moved = None;
        if self.ui.tick.is_none() { self.ui.tick = Some(now); }
        w.redraw();
    }

    /// Where the first place is, hidden or not by what's scrolled.
    fn first_place(&self) -> Option<f32> { self.ui.tree.find(&|e| e.key.strip_prefix(PLACE) == Some("0")).map(|e| e.rect[1]) }
    /// Lets go of a place that's dragged: it stays where there's room for it now, or goes back. All of them get there from where they're seen.
    fn end_sort(&mut self, stay: bool) {
        if self.ui.sort().is_none() { return; }
        let Held::Sort(s) = std::mem::take(&mut self.ui.held) else { return };
        let Some(first) = self.first_place() else { return };
        const H: f32 = view::PLACE_H;
        let slots = |v: &[Place]| places::ids(v).into_iter().enumerate().map(|(i, id)| (id, i as f32 * H)).collect::<Vec<_>>();
        let seen: HashMap<places::Id, f32> = slots(&self.shown_places()).into_iter().map(|(id, y)| { let y = if id == s.id { s.top() - first } else { y + self.ui.slides.get(&id).map_or(0.0, |o| o.0) }; (id, y) }).collect();
        if let Some(to) = s.to.filter(|_| stay) { self.move_place(&s.id, to); }
        self.ui.slides = slots(&self.shown_places()).into_iter().filter_map(|(id, y)| { let by = seen.get(&id)? - y; (by != 0.0).then(|| (id, (by, by.abs().max(H) / SLIDE))) }).collect();
        self.ui.slid = Some(Instant::now());
    }
    /// Works out where the place being dragged would go, has the others make room, and scrolls the sidebar when it's held at its
    /// edge. True while anything moves.
    fn sort_along(&mut self) -> bool {
        if self.ui.sort().is_none() && self.ui.slides.is_empty() { return false; }
        let ids = places::ids(&self.shown_places());
        // It went away, or something is in front now.
        if self.ui.sort().is_some_and(|s| !ids.contains(&s.id)) || self.dialog.is_some() || self.menu.is_some() || self.large.is_some() { self.end_sort(false); }
        let scrolls = self.aim_sort(&ids);
        // At one speed: slowing down would end in hops of single pixels.
        let dt = self.ui.slid.replace(Instant::now()).map_or(0.0, |t| t.elapsed().as_secs_f32().min(0.025));
        let aim = self.ui.sort().and_then(|s| Some((ids.iter().position(|i| *i == s.id)?, s.to?)));
        let mut new = HashMap::new();
        for (i, id) in ids.into_iter().enumerate() {
            let to = match aim { Some((from, to)) if i > from && i < to => -view::PLACE_H, Some((from, to)) if i >= to && i < from => view::PLACE_H, _ => 0.0 };
            let (at, speed) = self.ui.slides.get(&id).copied().unwrap_or((0.0, view::PLACE_H / SLIDE));
            let at = at + (to - at).clamp(-speed * dt, speed * dt);
            if at != 0.0 || to != 0.0 { new.insert(id, (at, speed, at != to)); }
        }
        let moves = new.values().any(|v| v.2);
        self.ui.slides = new.into_iter().map(|(k, v)| (k, (v.0, v.1))).collect();
        if self.ui.slides.is_empty() { self.ui.slid = None; }
        moves || scrolls
    }
    /// Where it would go, and whether the sidebar scrolls.
    fn aim_sort(&mut self, ids: &[places::Id]) -> bool {
        let Some(s) = self.ui.sort() else { return false };
        let (Some((r, at, content)), Some(first)) = (self.ui.tree.find(&|e| e.key == "side").map(|e| (e.rect, e.scroll.unwrap_or(0.0), e.content)), self.first_place()) else { return false };
        const EDGE: f32 = 40.0;
        const H: f32 = view::PLACE_H;
        let ((x, y), dt) = (s.at, s.tick.elapsed().as_secs_f32().clamp(0.003, 0.02));
        let across = x >= r[0] && x < r[0] + r[2];
        let pull = if across { (y - (r[1] + r[3] - EDGE)).clamp(0.0, EDGE) - (r[1] + EDGE - y).clamp(0.0, EDGE) } else { 0.0 };
        // No further than the end of the section, where it can still be let go of.
        let most = (first + at + H * ids.len() as f32 + 10.0 - r[1] - r[3]).min(content - r[3]).max(at);
        let now = (at + pull * 14.0 * dt).clamp(0.0, most);
        let first = first + at - now;
        // Near the section counts too.
        let within = across && y >= r[1] && y < r[1] + r[3] && y > first - H / 2.0 && y < first + H * (ids.len() as f32 + 0.5);
        let from = ids.iter().position(|i| *i == s.id).unwrap_or(0);
        // Where most of it is. It takes a few points more to turn back, so that nothing flickers on the border.
        let before = |off: f32| { let n = ((s.top() + off - first) / H).round().clamp(0.0, ids.len() as f32 - 1.0) as usize; if n > from { n + 1 } else { n } };
        let to = within.then(|| s.to.filter(|t| [-4.0, 4.0].iter().any(|o| before(*o) == *t)).unwrap_or(before(0.0)));
        let Held::Sort(s) = &mut self.ui.held else { return false };
        (s.to, s.tick) = (to, Instant::now());
        if now != at { self.ui.scrolls.insert("side".into(), now); }
        now != at
    }

    /// The search comes and goes. That of another tab is there at once. True as long as it moves.
    fn unfold(&mut self, wide: f32) -> bool {
        let (id, on) = (self.tab().id, view::shows_search(self, view::room(self, wide)));
        if on && let Some(e) = self.tab().search.as_ref().map(TextEdit::still) { self.ui.said = e; }
        let to = on as u8 as f32;
        if std::mem::replace(&mut self.ui.find_of, id) == id { self.ui.find.go(to); } else { self.ui.find.put(to); }
        self.ui.find.moving()
    }

    /// Follows what opened and closed over the window. True while some of it is still appearing or going.
    fn fade(&mut self) -> bool {
        use std::hash::{DefaultHasher, Hash, Hasher};
        // One kind of dialog turning into another counts as a new one. Typing in it doesn't.
        let dialog = self.dialog.as_ref().map(|d| { let mut h = DefaultHasher::new(); std::mem::discriminant(d).hash(&mut h); h.finish() });
        let (veil, jobs) = (dialog.map(|_| 0), self.jobs_open().then_some(0));
        let look = self.large.as_ref().map(|_| 0);
        let loud = self.loud_open();
        if loud && !self.ui.loud && self.loud_until().is_none() { self.mark_loud(); }
        self.ui.loud = loud;
        let (f, t, hot) = (&mut self.ui.fades, &self.ui.tree, &self.ui.hot[..]);
        [f.dialog.update(dialog, |_| "dialog".into(), t, hot),
            f.veil.update(veil, |_| "veil".into(), t, hot), f.look.update(look, |_| "look".into(), t, hot), f.shade.update(look, |_| "shade".into(), t, hot), f.jobs.update(jobs, |_| "job-list".into(), t, hot), f.loud.update(loud.then_some(0), |_| "look-volume".into(), t, hot)].contains(&true)
    }

    /// Whether the volume's slider is to be there: while the pointer is on the speaker, on the slider or between them, while it's held, and for a moment after a key.
    pub fn loud_open(&self) -> bool {
        if self.large.is_none() || self.dialog.is_some() || self.menu.is_some() { return false; }
        if self.loud_until().is_some() || matches!(self.ui.held, Held::Volume(_)) { return true; }
        let (Some((x, y)), Held::None | Held::On(_)) = (self.ui.at, &self.ui.held) else { return false };
        let of = |k: &str| self.ui.tree.find(&|e| e.key == k).map(|e| e.rect);
        let Some(s) = of("look-sound") else { return false };
        let v = of("look-volume").map_or(s, |v| [v[0], v[1], v[2], s[1] - v[1]]);
        [s, v].iter().any(|r| x >= r[0] && y >= r[1] && x < r[0] + r[2] && y < r[1] + r[3])
    }

    /// Moves the files along. True while there's more to do.
    fn glide(&mut self) -> bool {
        let (Some(t), most) = (self.ui.tick, self.ui.most()) else { return false };
        // The first step comes after any pause, and shouldn't jump.
        let dt = t.elapsed().as_secs_f32().clamp(0.003, 0.02);
        self.ui.tick = Some(Instant::now());
        let u = &mut self.ui;
        let more = if let Some(to) = u.target { let to = to.min(most); u.scroll += (to - u.scroll) * (1.0 - (-dt * 18.0).exp()); if (to - u.scroll).abs() < 0.4 { u.scroll = to; false } else { true } }
            else { u.scroll += u.speed * dt; u.speed *= (-dt * 3.5).exp(); u.speed.abs() > 25.0 && u.scroll > 0.0 && u.scroll < most };
        u.scroll = u.scroll.clamp(0.0, most);
        if !more { u.stop(); }
        more
    }

    fn over(&mut self, x: f32, y: f32, w: &mut Window) {
        self.ui.over_own = w.is_dragging();
        self.ui.over_at = Some((x, y));
        // As with a press: that row may be another folder's by now.
        if self.ui.drawn != self.arranged { self.ui.over_for = None; w.wake_after(Duration::from_millis(20)); return w.redraw(); }
        let own = self.ui.over_own;
        let held = if own { &self.ui.dragged[..] } else { self.ui.guests.as_ref().map_or(&[][..], |g| &g.files) };
        let on = match self.ui.hit(x, y).and_then(|e| e.action.clone()) {
            Some(Act::File(i)) => match self.shown().nth(i) { Some(e) if e.is_dir && !held.contains(&e.path) => Some(e.path.clone()), _ => self.dir() },
            Some(Act::Area) => self.dir(),
            Some(Act::Place(Place { target: Target::Dir(d), .. })) => Some(d),
            _ => None,
        };
        let on = on.filter(|_| self.dialog.is_none() && self.menu.is_none() && self.large.is_none());
        let now = (on, w.mods().ctrl);
        if self.ui.over_for.as_ref() == Some(&now) { return; }
        let (on, ctrl) = now.clone();
        self.ui.over_for = Some(now);
        let guests = self.ui.guests.clone();
        let take = on.as_ref().and_then(|d| match &guests {
            _ if own => Some((if !ctrl && crate::state::same_disk(&self.ui.dragged, d) { Take::Move } else { Take::Copy }, false)),
            Some(g) if self.choose.is_none() => self.take(g, d, ctrl),
            _ => Some((Take::Copy, false)),
        });
        w.take_drop(take.map(|t| t.0), take.is_some_and(|t| t.1));
        let on = on.filter(|_| take.is_some());
        if on == self.drop_on { return; }
        self.drop_on = on;
        w.redraw();
    }
    /// Something else than the place has changed.
    fn over_again(&mut self, w: &mut Window) { if let Some((x, y)) = self.ui.over_at { self.over(x, y, w); } }
    fn over_ends(&mut self) { self.ui.guests_go(); (self.ui.over_at, self.ui.over_for) = (None, None); }
}

/// The files in a list of URIs, and whether it has nothing else.
fn listed(uris: &str) -> (Vec<PathBuf>, bool) {
    let (mut v, mut whole, mut seen) = (vec![], true, HashSet::new());
    for l in uris.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        match qingqi::from_uri(l) { Some(p) => if seen.insert(p.clone()) { v.push(p); }, None => whole = false }
    }
    (v, whole)
}

impl Ui {
    /// What was said of where files are held may be different by now.
    pub fn over_anew(&mut self) { self.over_for = None; }
    pub fn guests_are(&mut self, g: Arc<Guests>) { self.guests = Some(g); self.over_anew(); }
    /// They're gone, and what was known of them.
    pub fn guests_go(&mut self) -> (Option<Arc<Guests>>, Spots) { (self.guests.take(), std::mem::take(&mut self.spots)) }
    pub fn spots(&mut self) -> &mut Spots { &mut self.spots }
}

/// Remembers how far things are scrolled.
/// How far a dialog has to be scrolled to have the field `key` in sight. None if it's there.
fn reach(e: &El<Act>, key: &str) -> Option<f32> {
    fn find<'a>(e: &'a El<Act>, key: &str) -> Option<&'a El<Act>> { if e.key == key { Some(e) } else { e.kids.iter().find_map(|c| find(c, key)) } }
    let body = find(e, view::BODY)?;
    let (at, r, f) = (body.scroll?, body.rect, find(body, key)?.rect);
    // With the box around it.
    let to = at + if f[1] - 12.0 < r[1] { f[1] - 12.0 - r[1] } else { (f[1] + f[3] + 12.0 - r[1] - r[3]).max(0.0) };
    (to != at).then_some(to)
}
fn keep(e: &El<Act>, out: &mut HashMap<String, f32>) { if let Some(s) = e.scroll { out.insert(e.key.clone(), s); } for c in &e.kids { keep(c, out); } }

impl Program for App {
    fn bars(&self) -> bool { true }
    fn event(&mut self, e: Event, w: &mut Window) {
        if !matches!(e, Event::Motion(..) | Event::Scroll { .. } | Event::DragOver(..)) { self.ui.status = None; }
        if matches!(e, Event::Down { .. } | Event::Up { .. } | Event::Key(_)) { self.focus = w.focus(); }
        match e {
            // As if its close button was pressed.
            Event::Wake if self.choose.is_none() && crate::cli::asked() => return self.event(Event::Close, w),
            Event::Wake | Event::Timer => { self.gone |= crate::cli::ended(); if self.poll(w) { w.redraw(); } if self.ui.over_for.is_none() { self.over_again(w); } return; }
            Event::Motion(x, y) => return self.motion(x, y, w),
            Event::Scroll { dy, wheel, end, .. } => return self.wheel(dy, wheel, end, w),
            Event::DragOver(x, y) => return self.over(x, y, w),
            Event::Leave => { self.end_sort(false); self.ui.at = None; if self.ui.keyed.is_none() { self.ui.hot.clear(); } w.set_cursor(Cursor::Default); }
            Event::Mods(m) => { self.shift = m.shift; self.over_again(w); }
            Event::Released => { if self.put_off.take() { w.redraw(); } return; }
            Event::Focus(_) => {}
            Event::Down { button, x, y, clicks } => { self.ui.at = Some((x, y)); self.down(button, x, y, clicks, w); }
            Event::Up { button: Button::Left, x, y } => { let n = w.clicks(); self.up_at(x, y, w, n); }
            Event::Up { .. } => return,
            Event::Key(k) => {
                if !w.is_repeat() { self.ui.spent = false; } else if self.ui.spent || k == Key::Escape { return; }
                if self.ui.sort().is_some() && k == Key::Escape { self.end_sort(false); return w.redraw(); }
                let front = self.front();
                if self.menu.is_some() || self.focused().is_none_or(|f| !self.edit_key(f, &k, w)) { keys::on_key(self, &k, w); }
                if self.front() != front { self.ui.spent = true; self.let_go(); }
            }
            Event::Preedit(t) => if let Some(e) = self.focused().and_then(|f| self.edit(f)) { if e.preedit == t { return; } e.preedit = t; },
            Event::Commit(t) => match self.focused() { Some(f) => { if let Some(e) = self.edit(f) { e.insert(&t); } self.typed_in(f); } None => if self.dialog.is_none() && self.menu.is_none() && self.large.is_none() && !self.columns() { self.type_ahead(&t); } },
            Event::Erase(a, b) => if let Some(f) = self.focused() { if let Some(e) = self.edit(f) { let c = e.sel.1; e.set_selection(c.saturating_sub(a), c + b); e.insert(""); } self.typed_in(f); },
            Event::Data(id, d) => if let Some(t) = self.pasted(id, d) && let Some(f) = self.focused() { if let Some(e) = self.edit(f) { e.insert(t.trim_end_matches('\n')); } self.typed_in(f); },
            Event::DragLeave => { self.drop_on = None; self.over_ends(); }
            Event::DragFiles => {
                // It may have left meanwhile.
                let Some((v, whole)) = w.drag_files().map(|u| listed(&u)) else { return };
                if self.ui.over_at.is_none() || !w.drag_moves() || v.is_empty() { return; }
                self.guests_come(v, whole);
                return self.over_again(w);
            }
            Event::Dropped { uris, land, .. } => {
                let (v, whole) = listed(&uris);
                // It goes to what was lit last.
                if let Some(d) = self.drop_on.take() && !v.is_empty() && !v.contains(&d) { self.dropped(v, whole, d, land, w); }
                self.over_ends();
            }
            Event::DragEnd => {}
            // Whoever took them may have moved them, and not every folder tells.
            Event::DragDone => self.reload_all(),
            Event::Dismissed(id) => if let Some(m) = &mut self.menu { if id == view::menu_id(m.id) { self.menu = None; } else if m.sub.is_some_and(|i| id == view::sub_id(m.id, i)) { m.sub = None; self.ui.unlight(); } },
            Event::Close if self.choose.is_some() => self.leave(),
            Event::Close => self.ask_to_close(w),
        }
        if let Some(a) = self.choose.as_mut().and_then(|c| c.answer.take()) {
            use std::io::Write;
            let mut out = std::io::stdout().lock();
            out.write_all(a.write().as_bytes()).and_then(|()| out.flush()).ok();
            return w.close();
        }
        // Whatever was started may already be done, or want a timer.
        self.poll(w);
        w.redraw();
    }

    fn draw(&mut self, p: &mut Painter, w: &mut Window, size: (f32, f32), k: f32) {
        self.scale.set(k);
        self.ui.frame = w.bar();
        self.frame += 1;
        self.held = w.is_held();
        if self.ui.family != self.theme.font { if !self.ui.family.is_empty() { p.fonts = Fonts::new(&self.theme.font); p.forget(); } self.ui.family = self.theme.font.clone(); }
        if self.glide() { w.redraw(); }
        if self.sort_along() { w.redraw_briefly(); }
        if self.fade() { w.redraw_briefly(); }
        let (pw, ph) = (size.0 / k, size.1 / k);
        self.bare.get_mut().clear();
        if self.unfold(pw) { w.redraw(); }
        // One dialog right after another starts at its top.
        let asked = self.dialog.as_ref().map(std::mem::discriminant);
        if std::mem::replace(&mut self.ui.asked, asked) != asked { self.ui.scrolls.remove(view::BODY); }
        let mut tree = view::view(self, p, pw, ph);
        // The icons of what just opened would otherwise pop up in it a moment later.
        let f = &self.ui.fades;
        let opened = f.dialog.fresh() || f.jobs.fresh() || f.look.fresh() || f.loud.fresh();
        if std::mem::take(&mut self.new_icons) || opened {
            // The first frame and a dialog are in more of a hurry than a frame that replaces another.
            // Some may be a menu's.
            if self.await_icons(Duration::from_millis(if self.frame == 1 || opened { 40 } else { 250 })) { w.redraw_popups(); }
            tree = view::view(self, p, pw, ph);
        }
        if std::mem::take(&mut self.turned) && self.turning().is_none() {
            // Most are ready before anyone could see the ones that stand in for them.
            self.await_icons(Duration::from_millis(40));
            self.await_thumbs();
            tree = view::view(self, p, pw, ph);
        }
        self.ask_finer();
        // Asking about devices runs other programs, which would only slow the first frame down.
        if self.frame == 1 { self.setup(); }
        tree.layout(p, k, [0.0, 0.0, pw, ph]);
        // The keys may have gone to a field of a dialog that's out of sight.
        let field = self.focused().filter(|f| matches!(f, Field::Dialog(_)));
        if std::mem::replace(&mut self.ui.keys_in, field) != field && let Some(f) = field && let Some(to) = reach(&tree, &format!("{f:?}")) { self.ui.scrolls.insert(view::BODY.into(), to); tree = view::view(self, p, pw, ph); tree.layout(p, k, [0.0, 0.0, pw, ph]); }
        self.ui.scrolls.retain(|k, _| ["menu", "sub"].contains(&&**k) && self.menu.is_some());
        keep(&tree, &mut self.ui.scrolls);
        // Things may have moved under a pointer that didn't.
        if let Some((x, y)) = self.ui.at && matches!(self.ui.held, Held::None) && self.ui.menus.is_empty() { self.ui.hot = tree.hit(x, y, &|e| e.action.is_some()).map(|e| e.key.clone()).unwrap_or_default(); }
        for s in [Strip::Files, Strip::Above, Strip::Under, Strip::Over] { let b = self.ui.bar_of(s); if b.moving() { w.redraw_briefly(); } else if self.ui.on_strip(s) != b.held() && self.strip(s).is_some() { w.redraw(); } }
        tree.paint(p, k, if self.menu.is_some() { "" } else { &self.ui.hot }, matches!(self.ui.held, Held::On(_)));
        w.set_ime(tree.find(&|e| e.field.as_ref().is_some_and(|f| f.focused && !f.secret)).and_then(|e| e.field.as_ref()).map(|f| f.caret));
        (self.ui.tree, self.ui.drawn, self.ui.beside) = (tree, self.arranged, self.beside_dirs());
        for t in [self.preview.next(), self.over.next(), self.ui.side[2].next(), self.ui.bar.next(), self.above.next(), self.ui.side[0].next(), self.ui.side[1].next(), self.previews.until()].into_iter().flatten() { w.wake_after(t.saturating_duration_since(Instant::now())); }
        if let Some(t) = self.settle.get() { w.wake_after(t.saturating_duration_since(Instant::now())); }
        self.grant_wishes();
        // A menu's icons are used without a frame of the window.
        if self.menu.is_none() { self.trim_pictures(12 << 20); }
    }

    fn popups(&mut self) -> Vec<Popup> {
        let mut out = vec![];
        if self.menu.is_none() { self.ui.keyed = None; }
        if let Some(m) = &self.menu {
            let one = |id, at, side, v: &[Item]| Popup { id, at, side, size: (view::MENU_W, view::height(v)) };
            out.push(one(view::menu_id(m.id), m.at, m.side, &m.items));
            // Its first item is level with the one it opens from, and it covers the edge a little on either side.
            if let Some(i) = m.sub && let Some((_, r, e)) = self.ui.menus.first().filter(|n| n.0 == out[0].id) && let Some(e) = e.find(&|e| e.key == format!("item-true-{i}")) {
                out.push(one(view::sub_id(m.id, i), [4.0, e.rect[1] - AROUND - view::MENU_PAD, r[2] - 8.0, e.rect[3] + view::MENU_PAD * 2.0], Side::Beside, m.list(false)));
            }
        }
        self.ui.menus.retain(|n| out.iter().any(|p| p.id == n.0));
        // Another one begins at its top.
        for k in ["menu", "sub"] { if !self.ui.menus.iter().any(|m| m.2.key == k) { self.ui.scrolls.remove(k); } }
        out
    }

    fn draw_popup(&mut self, id: u64, p: &mut Painter, w: &mut Window, place: [f32; 4], k: f32) {
        let at = self.ui.menus.iter().position(|n| n.0 == id);
        let whole = self.scale.replace(k);
        let make = |s: &Self| s.menu.as_ref().map_or_else(el, |m| view::menu(s, m, id == view::menu_id(m.id), place[3]));
        let mut e = make(self);
        // It comes with its icons, not a moment before them.
        if self.await_icons(Duration::from_millis(40)) { e = make(self); w.redraw(); }
        e.layout(p, k, [AROUND, AROUND, place[2], place[3]]);
        keep(&e, &mut self.ui.scrolls);
        match at { Some(i) => (self.ui.menus[i].1, self.ui.menus[i].2) = (place, e), None => self.ui.menus.push((id, place, e)) }
        if let Some((x, y)) = self.ui.at && self.ui.keyed.is_none() && matches!(self.ui.held, Held::None) { self.ui.hot = self.ui.hit(x, y).map(|e| e.key.clone()).unwrap_or_default(); }
        if let Some((_, _, e)) = self.ui.menus.iter().find(|n| n.0 == id) { e.paint(p, k, &self.ui.hot, matches!(self.ui.held, Held::On(_))); }
        self.scale.set(whole);
    }

    fn drag_image(&mut self, p: &mut Painter, k: f32) -> [f32; 4] {
        let (mut e, r) = view::dragged(self);
        e.layout(p, k, [0.0, 0.0, r[0], r[1]]);
        e.paint(p, k, "", false);
        r
    }

    fn idle(&mut self) { self.previews.rest(self.large.is_some()); if self.menu.is_none() { self.trim_pictures(0); } qingqi::memory::release(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Dialog;

    #[test]
    fn double_clicks() {
        let clear: Front = (false, None, false);
        let twice = |v: &[(Front, &str)]| v.iter().enumerate().fold(Presses::default(), |p, (i, (f, on))| p.then(*f, on.into(), i as u32 + 1)).twice;
        assert!(twice(&[(clear, "a"), (clear, "a")]) && !twice(&[(clear, "a")]) && !twice(&[(clear, "a"), (clear, "b")]));
        // The first one closed something, or opened it.
        for front in [(true, None, false), (false, Some(std::mem::discriminant(&Dialog::About)), false), (false, None, true)] {
            assert!(!twice(&[(front, "a"), (clear, "a")]) && !twice(&[(clear, "a"), (front, "a")]) && twice(&[(front, "a"), (front, "a")]));
            // Nor does a third make up for it.
            assert!(!twice(&[(front, "a"), (clear, "a"), (clear, "a")]));
        }
    }

    #[test]
    fn lists_of_files() {
        let v = |s| { let (v, whole) = listed(s); (v.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(" "), whole) };
        assert_eq!(v("# from there\r\nfile:///a%20b\r\nfile:///c\r\nfile:///c\r\n"), ("/a b /c".into(), true));
        assert_eq!((v("https://example.org/x.png\r\nfile:///c"), v("")), (("/c".into(), false), (String::new(), true)));
    }
}
