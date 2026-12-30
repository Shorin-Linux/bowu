//! What the window looks like.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;

use qingqi::lang::{Tr, tr};
use bowu_core::list::{Entry, SortBy};
use bowu_core::mime::describe;
use bowu_core::ops::Conflict;
use bowu_core::places::{Place, Target};
use qingqi::theme::Rgba;
use bowu_core::{archive, custom};
use qingqi::edit::TextEdit;
use qingqi::el::{Color, Cut, col, el, field, fit, picture, row, text};
use qingqi::font::Style;
use qingqi::paint::{Painter, Pixels};

use crate::columns;
use crate::input::{Act, Field, Sort, Strip};
use crate::menu::{self, Item, Menu};
use crate::prefs::{View, ZOOM};
use crate::{preview, quick};
use crate::choose::Choose;
use crate::request::{Filter, Rule};
use crate::state::{App, Dialog, Job, Loc, REPO, Turn, answers};

pub type El = qingqi::el::El<Act>;

const SIDE: f32 = 188.0;
pub const PAD: f32 = 8.0;
const LIST_ROW: f32 = 30.0;
const NONE: Color = [0; 4];

fn c(v: Rgba) -> Color { v.map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8) }
pub fn a(c: Color, k: f32) -> Color { [c[0], c[1], c[2], (c[3] as f32 * k).round() as u8] }

/// The user's GTK look, ready to draw with.
#[derive(Clone, Copy)]
pub struct Look { pub chrome: Color, pub view: Color, pub text: Color, pub dim: Color, pub accent: Color, accent_text: Color, pub menu: Color, pub border: Color, pub selected: Color, pub hover: Color, pub field: Color, /** What is lit on the chrome. */ pub on: Color, /** The name of a marked file. */ pub mark: Color, pub airy: bool, pub size: f32, pub small: f32 }

pub fn look(s: &App) -> Look {
    let t = &s.theme;
    let (text, accent) = (c(t.text), c(t.accent));
    Look { chrome: c(t.chrome), view: c(t.view), text, dim: a(text, 0.6), accent, accent_text: c(t.accent_text), menu: c(t.menu), border: c(t.border), selected: c(t.selected), hover: a(text, if t.airy { 0.05 } else { 0.07 }), field: a(text, if t.airy { 0.06 } else { 0.1 }), on: a(accent, if t.airy { 0.14 } else { 0.2 }), mark: if t.airy { std::array::from_fn(|i| ((accent[i] as u32 * 3 + text[i] as u32) / 4) as u8) } else { accent }, airy: t.airy, size: t.font_size, small: t.font_size * 0.9 }
}
impl Look {
    /// A line between things. The light look's border is faint enough as it is.
    pub fn rule(&self, k: f32) -> Color { a(self.border, if self.airy { 1.0 } else { k }) }
    /// A hairline around the card, where it's nearly as light as what's around it. Over what's in the card, so nothing covers it.
    pub fn edge(&self) -> Option<El> { self.airy.then(|| el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).radius(14.0).border(self.border)) }
    pub fn t(&self, s: impl Into<String>) -> El { text(s, self.size, self.text) }
    pub fn s(&self, s: impl Into<String>) -> El { text(s, self.small, self.dim) }
}

/// Symbolic icons take the text's colour; an app's own icon keeps its colours.
pub fn glyph(s: &App, name: &str, size: f32, tint: Color) -> El {
    if name.is_empty() { return el().size(size, size); }
    picture(s.icon(&[name, name.strip_suffix("-symbolic").unwrap_or(name)], size), size, tint)
}

/// An app's icon, or the one for programs when the theme hasn't got it.
fn app_icon(s: &App, l: &Look, name: &str) -> El {
    let names = [name, "application-x-executable", "application-x-executable-symbolic"];
    picture(s.icon(if name.is_empty() { &names[1..] } else { &names }, 24.0), 24.0, l.text)
}

fn button(s: &App, l: &Look, key: impl Into<String>, icon: &str, label: &str, on: bool, act: Act) -> El {
    let e = row().key(key).label(label).size(34.0, 34.0).center().radius(10.0).child(glyph(s, icon, 16.0, if on { l.text } else { a(l.text, 0.35) }));
    if on { e.hover(l.hover).on_press(act) } else { e }
}

pub fn view(s: &mut App, p: &mut Painter, w: f32, h: f32) -> El {
    let l = look(s);
    s.no_wishes();
    lay_files(s, p, w, h);
    let on = s.ui.on_bar();
    s.ui.bar.update(s.ui.scroll, on);
    if s.ui.status.is_none() { s.ui.status = Some(match &s.choose { Some(c) => picked_text(s, c), None if s.columns() => columns::status(s), None => status_text(s) }); s.ui.many = many_text(s); s.ui.found = columns::found_text(s); }
    s.look_above();
    for which in [Strip::Above, Strip::Under] { let (at, on) = (s.strip(which).map(|r| r.0), s.ui.on_strip(which)); let b = &mut s.ui.side[(which == Strip::Under) as usize]; match at { Some(at) => b.update(at, on), None => b.off() } }
    look_at_chosen(s, p);
    s.look_over(p, w, h);
    let (at, on) = (s.quick_extent().map(|e| e.0), s.ui.on_strip(Strip::Over));
    let b = &mut s.ui.side[2];
    match at { Some(at) => b.update(at, on), None => b.off() }
    let s = &*s;
    let main = row().w_full().grow(1.0).child(sidebar(s, &l)).child(col().grow(1.0).h_full().child(tabs(s, &l)).child(row().w_full().grow(1.0).child(files(s, &l).grow(1.0).h_full()).children(pane(s, &l))).child(match &s.choose { Some(c) => footer(s, &l, c, w), None => status(s, &l, w - SIDE) }));
    let mut root = col().w_full().h_full().fill(l.chrome).child(top(s, &l, w)).child(main);
    root = root.children(s.ui.sort().map(|d| lifted(s, &l, d)));
    let f = &s.ui.fades;
    root = root.children(f.jobs.old());
    if s.jobs_open() { root = root.child(jobs(s, &l, p, w, h).shown(f.jobs.shown())); }
    let whole = || col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    // The large preview is below the dialogs, and has a veil of its own.
    let shade = if s.large.is_some() { f.shade.shown().max(f.shade.left()) } else { f.shade.left() };
    if shade > 0.0 { root = root.child(whole().key("shade").fill([0, 0, 0, (89.0 * shade) as u8])); }
    if let Some(e) = f.look.old() { root = root.child(whole().center().child(e)); }
    if s.large.is_some() { root = root.child(whole().key("look-around").center().on_press(Act::Shut).children(quick::draw(s, &l).map(|e| e.shown(f.look.shown())))); }
    let veil = if s.dialog.is_some() { f.veil.shown().max(f.veil.left()) } else { f.veil.left() };
    if veil > 0.0 { root = root.child(whole().key("veil").fill([0, 0, 0, (89.0 * veil) as u8])); }
    if let Some(e) = f.dialog.old() { root = root.child(whole().center().child(e)); }
    if let Some(d) = &s.dialog { root = root.child(whole().key("scrim").center().on_press(Act::Cancel).child(dialog(s, &l, p, d, w, h).shown(f.dialog.shown()))); }
    root
}

pub fn input(l: &Look, e: &TextEdit, at: Field, hint: &str) -> El { field(e, hint, l.size, l.text, l.dim, a(l.accent, 0.35)).key(format!("{at:?}")).label(hint).grow(1.0).on_press(Act::Field(at)) }

/// How much of the path the search takes, with what's between them.
const FIND: f32 = 248.0;
fn is_tight(s: &App, w: f32) -> bool { w < if s.choose.is_some() { 690.0 } else { 620.0 } }
/// Whether there's a search to be seen in a window as wide as that.
pub fn shows_search(s: &App, w: f32) -> bool { s.tab().search.is_some() && !(is_tight(s, w) && s.path.focused) }

/// What the sign for the search takes at the end of the path.
const SIGN: f32 = 42.0;
/// How wide the path and the search are together: what the buttons leave.
fn middle(s: &App, w: f32) -> f32 { let n = match (s.choose.is_some(), is_cramped(s, w)) { (true, false) => 8.0, (true, true) => 5.0, (false, false) => 6.0, (false, true) => 4.0 }; w - 16.0 - 34.0 * n - 8.0 - 2.0 * (n + 2.0) }

/// How much of the window's width is left beside its own buttons, where it has any.
pub fn room(s: &App, w: f32) -> f32 { let (a, b) = s.ui.frame.as_ref().map_or((0.0, 0.0), |b| b.wide()); w - a - b }
/// With those in a narrow window there isn't even room for all of ours.
fn is_cramped(s: &App, w: f32) -> bool { s.ui.frame.is_some() && w < if s.choose.is_some() { 480.0 } else { 440.0 } }
/// The toolbar, with the window's buttons beside it if we have to draw them.
pub fn top(s: &App, l: &Look, w: f32) -> El {
    let bar = toolbar(s, l, room(s, w));
    match &s.ui.frame { Some(b) => b.around(bar, l.text, l.hover, Act::Window), None => bar }
}

fn toolbar(s: &App, l: &Look, w: f32) -> El {
    let t = s.tab();
    let up = matches!(&t.loc, Loc::Dir(p) if p.parent().is_some());
    // Without room for both, only the path or the search is there.
    let (tight, cramped) = (is_tight(s, w), is_cramped(s, w));
    let (part, there) = (s.ui.find.now(), shows_search(s, w));
    let search = if there { t.search.as_ref() } else { Some(&s.ui.said).filter(|_| part > 0.0) };
    // At the end of the path, or of the search while that's there.
    let find = || el().key("find").label(tr("Search", "搜索")).size(28.0, 28.0).center().radius(8.0).hover(l.hover).on_press(Act::Find).child(glyph(s, "edit-find-symbolic", 16.0, if s.ui.hot == "find" { l.text } else { l.dim }));
    // While the search comes, the ground is cut in two beside the sign, and only then do the new ends get round.
    let cut = 12.0 * (1.0 - part * 2.0).max(0.0);
    let piece = |w: f32, from: f32| row().w(w).h(38.0).center_y().scroll(0.0).child(el().pin(Some(from), Some(0.0), None, None).size(w + cut, 38.0).radius(12.0).fill(l.field));
    let (gap, wide) = if tight { (16.0 * part * (1.0 - part), SIGN + (middle(s, w) - SIGN) * part) } else { (8.0 * part, SIGN + (FIND - 8.0 - SIGN) * part) };
    let path = if search.is_none() { row().h(38.0).grow(1.0).pr(6.0).radius(12.0).fill(l.field) } else { piece((middle(s, w) - wide - gap).max(0.0), 0.0).pr(12.0 * part) };
    // Where we draw the title bar, what's free of the path moves the window as well.
    let path = if s.ui.frame.is_some() { path.lends() } else { path }.pl(12.0).gap(8.0).center_y()
        .child(if let Loc::Dir(p) = &t.loc {
            // The folder's own icon in colour, as in Thunar.
            let own = s.special.iter().find(|d| d.0 == *p).map(|d| d.1);
            picture(s.icon(&own.into_iter().chain(["folder"]).collect::<Vec<_>>(), 16.0), 16.0, l.text)
        } else { glyph(s, match &t.loc { Loc::Trash => "user-trash-symbolic", Loc::Recent => "document-open-recent-symbolic", _ => "network-workgroup-symbolic" }, 16.0, l.accent) })
        .child(input(l, &s.path, Field::Path, tr("Location", "位置"))).children(search.is_none().then(find));
    let mut bar = row().h(54.0).w_full().px(8.0).gap(2.0).center_y()
        .child(button(s, l, "menu", "view-more-symbolic", tr("Menu", "菜单"), true, Act::MainMenu))
        .child(button(s, l, "back", "go-previous-symbolic", tr("Back", "后退"), !t.back.is_empty(), Act::Back))
        .children((!cramped).then(|| button(s, l, "forward", "go-next-symbolic", tr("Forward", "前进"), !t.forward.is_empty(), Act::Forward)))
        .child(button(s, l, "up", "go-up-symbolic", tr("Parent folder", "上一级"), up, Act::Up))
        .children((!cramped).then(|| button(s, l, "home", "go-home-symbolic", tr("Home", "主文件夹"), true, Act::Home)))
        .child(el().w(4.0));
    bar = if let Some(q) = search {
        // It comes out of the end of the path, and the sign stays where it is.
        let mut f = input(l, q, Field::Search, tr("Search", "搜索"));
        if !there { f.action = None; }
        let e = piece(wide, -cut).pl(12.0 * part).pr(SIGN).child(f).child(find().pin(None, Some(5.0), Some(6.0), None));
        bar.child(row().grow(1.0).center_y().children((!tight || part < 1.0).then_some(path)).child(el().w(gap)).child(e))
    } else { bar.child(path) };
    bar = bar.child(el().w(4.0));
    if s.choose.is_some() { bar = bar.children((!cramped).then(|| button(s, l, "view", menu::view_icon(s.prefs.view), tr("View", "视图"), true, Act::View))).child(button(s, l, "new-dir", "folder-new-symbolic", tr("New folder", "新建文件夹"), s.dir().is_some(), Act::NewDir)); }
    // Greyed out where it can't be, but still lit if it comes back later.
    let can = s.prefs.view != View::Columns && s.ui.roomy;
    let e = row().key("preview-side").label(tr("Preview", "预览")).size(34.0, 34.0).center().radius(10.0).fill(if s.prefs.preview { l.on } else { NONE })
        .child(picture(s.icon(&["sidebar-show-right-symbolic", "view-right-pane-symbolic", "view-right-close-symbolic", "view-dual-symbolic"], 16.0), 16.0, if can { l.text } else { a(l.text, 0.35) }));
    bar.child(if can { e.hover(l.hover).on_press(Act::Preview) } else { e })
}

fn sidebar(s: &App, l: &Look) -> El {
    let mut v = col().key("side").label(tr("Sidebar", "侧栏")).w(SIDE).h_full().pb(8.0).scroll(s.ui.scrolls.get("side").copied().unwrap_or(0.0)).on_press(Act::Side);
    for (n, (label, _, places)) in s.sections().into_iter().enumerate() {
        let mut shown = places.into_iter().filter(|p| !s.prefs.hide.contains(&p.key())).peekable();
        if shown.peek().is_none() { continue; }
        v = v.child(row().h(34.0).pl(12.0).center_y().child(l.t(label).bold())).children(shown.enumerate().map(|(i, p)| place(s, l, p, format!("place-{n}-{i}"))));
        if n == 0 && (s.ui.sort().is_some() || !s.ui.slides.is_empty()) { v = sorting(s, v); }
    }
    v
}

/// How high a place is.
pub const PLACE_H: f32 = 36.0;

/// Places on their way while one of them is dragged. That one leaves its room empty, or is faint in it when it would go back.
fn sorting(s: &App, mut v: El) -> El {
    let ids = bowu_core::places::ids(&s.shown_places());
    let first = v.kids.len() - ids.len();
    for (id, e) in ids.into_iter().zip(&mut v.kids[first..]) {
        let one = std::mem::replace(e, el());
        let (key, up) = (one.key.clone(), s.ui.slides.get(&id).map_or(0.0, |o| o.0));
        let one = match s.ui.sort() { Some(d) if d.id == id => one.shown(if d.to.is_some() { 0.0 } else { 0.35 }), _ => one.pin(Some(0.0), Some(up), Some(0.0), None) };
        *e = col().key(key).w_full().h(PLACE_H).child(one);
    }
    v
}
/// The one that's dragged. It keeps to its column, so only the height is the pointer's.
fn lifted(s: &App, l: &Look, d: &Sort) -> El {
    // On whole pixels, so that what's in it stays put.
    let k = s.scale.get();
    row().pin(Some(8.0), Some(((d.top() + 1.0) * k).round() / k), None, None).size(SIDE - 16.0, PLACE_H - 2.0).pl(16.0).pr(4.0).gap(9.0).center_y().radius(10.0).fill(l.menu).border(l.border).shadow(14.0).shown(0.94)
        .child(glyph(s, d.place.icon, 16.0, l.text)).child(l.t(d.place.label.clone()).grow(1.0).cut(Cut::End))
}

/// Not every theme has one for each of the user's folders.
fn place_icons(icon: &str) -> Vec<&str> { vec![icon, icon.strip_suffix("-symbolic").unwrap_or(icon), "folder-symbolic"] }
fn place(s: &App, l: &Look, p: Place, key: String) -> El {
    let here = match (&p.target, &s.tab().loc) { (Target::Dir(a), Loc::Dir(b)) => a == b, (Target::Trash, Loc::Trash) | (Target::Recent, Loc::Recent) => true, (Target::Remote(a), Loc::Net(b)) => bowu_core::remote::address(a).uri == *b, _ => false };
    let drop = matches!(&p.target, Target::Dir(d) if s.drop_on.as_ref() == Some(d) && s.dir().as_ref() != Some(d));
    let mut r = row().key(key.clone()).h(34.0).grow(1.0).pl(16.0).pr(4.0).gap(9.0).center_y().radius(10.0).fill(if drop { l.selected } else if here { l.on } else { NONE })
        .child(picture(s.icon(&place_icons(p.icon), 16.0), 16.0, l.text)).child(l.t(p.label.clone()).grow(1.0).cut(Cut::End));
    if !here { r = r.hover(l.hover); }
    if p.eject.is_some() && matches!(p.target, Target::Dir(_)) && s.choose.is_none() { r = r.child(row().key(format!("eject-{key}")).label(tr("Unmount", "卸载")).size(26.0, 26.0).center().radius(8.0).hover(l.hover).on_press(Act::Eject(p.clone())).child(glyph(s, "media-eject-symbolic", 14.0, l.text))); }
    row().key(key).label(p.label.clone()).h(PLACE_H).w_full().px(8.0).center_y().child(r).on_press(Act::Place(p))
}

fn tabs(s: &App, l: &Look) -> El {
    if s.tabs.len() < 2 { return el(); }
    row().w_full().h(42.0).pr(8.0).pb(4.0).gap(4.0).children(s.tabs.iter().enumerate().map(|(i, t)| {
        row().key(format!("tab-{}", t.id)).label(t.loc.title()).grow(1.0).h_full().pl(14.0).pr(6.0).center_y().radius(10.0).fill(if i == s.cur { l.field } else { NONE }).hover(l.field).on_press(Act::Tab(i))
            .child(l.t(t.loc.title()).grow(1.0).cut(Cut::End))
            .child(row().key(format!("close-{}", t.id)).label(tr("Close tab", "关闭标签页")).size(26.0, 26.0).center().radius(8.0).hover(l.hover).on_press(Act::CloseTab(i)).child(glyph(s, "window-close-symbolic", 14.0, l.dim)))
    }))
}

fn status_text(s: &App) -> String {
    let t = s.tab();
    let sel: Vec<&Entry> = if t.selected.is_empty() { vec![] } else { s.shown().filter(|e| t.selected.contains(&e.path)).collect() };
    let (dirs, size) = (sel.iter().any(|e| e.is_dir), sel.iter().filter(|e| !e.is_dir).map(|e| e.size).sum::<u64>());
    // Counting over the network would take ages.
    let local = t.loc.real() && !sel.iter().any(|e| e.far);
    let mut p = vec![];
    if let Some(n) = s.said() { p.push(n.to_owned()); }
    if let [e] = &sel[..] {
        p.push(format!("“{}”", e.name));
        if !e.is_dir { p.push(qingqi::human_size(size)); }
        else if local { p.push(s.folder_size().map_or(tr("Calculating size…", "正在计算大小…").into(), |(b, n)| count!(n, "{}, {n} item", "{}, {n} items", "{}，{n} 项", qingqi::human_size(b)))); }
        p.push(describe(e.mime).into());
    } else if sel.is_empty() { p.extend(counts(s)); } else {
        p.push(trf!("{} selected", "已选 {} 项", sel.len()));
        if !dirs { p.push(qingqi::human_size(size)); }
        else if local { p.push(s.folder_size().map_or(tr("Calculating size…", "正在计算大小…").into(), |(b, _)| qingqi::human_size(b + size))); }
    }
    p.join("  |  ")
}
/// What's in the folder. Nothing if it's empty, as that's said in its place.
pub fn counts(s: &App) -> Vec<String> {
    let t = s.tab();
    if t.shown.is_empty() { return if t.loading { vec![tr("Loading…", "正在读取…").into()] } else { vec![] }; }
    let dirs = s.shown().filter(|e| e.is_dir).count();
    let files = t.shown.len() - dirs;
    [(dirs, count!(dirs, "{dirs} folder", "{dirs} folders", "{dirs} 个文件夹")), (files, count!(files, "{files} file, {}", "{files} files, {}", "{files} 个文件：{}", qingqi::human_size(s.shown().filter(|e| !e.is_dir).map(|e| e.size).sum())))].into_iter().filter(|c| c.0 > 0).map(|c| c.1).collect()
}

// Choosing for another program

const FOOT: f32 = 54.0;
const ASK: f32 = 36.0;
/// How many of its questions fit beside each other.
const ASKS: usize = 3;

fn asks(w: f32) -> usize { ((w / 300.0) as usize).clamp(1, ASKS) }

/// How high everything below the files is, in a window this wide.
fn foot(s: &App, w: f32) -> f32 {
    let Some(c) = &s.choose else { return 30.0 };
    FOOT + if fit_foot(s, c, w).0 { FOOT - PAD } else { 0.0 } + match c.request.choices.len() { 0 => 0.0, n => PAD + n.div_ceil(asks(w)) as f32 * ASK }
}
/// About as wide as a button with this on it is.
fn wide(s: &App, t: &str) -> f32 { (t.chars().map(|c| if c.is_ascii() { 0.6 } else { 1.0 }).sum::<f32>() * s.theme.font_size + 40.0).ceil() }
const MAIN: f32 = 180.0;
/// How wide a column of these labels is. English ones need more than the usual width.
fn names(s: &App, usual: f32, labels: &[&str]) -> f32 { labels.iter().map(|t| wide(s, t) - 40.0).fold(usual, f32::max) }
fn fit_foot(s: &App, c: &Choose, w: f32) -> (bool, f32, f32) {
    let left = w - SIDE - PAD - wide(s, tr("Cancel", "取消")) - wide(s, &c.accept()).min(MAIN) - PAD * 2.0;
    share(left, c.saves(), !c.folders() && !c.request.filters.is_empty())
}
/// Shares out what the buttons leave: whether the name needs a row of its own, how wide the type menu is, and what's left for text.
fn share(left: f32, saves: bool, types: bool) -> (bool, f32, f32) {
    let menu = if types { (left - PAD - if saves { 260.0 } else { 200.0 }).clamp(96.0, 190.0) } else { 0.0 };
    let rest = left - if types { menu + PAD } else { 0.0 };
    if saves && rest < 150.0 { (true, left.max(96.0), 0.0) } else { (false, menu, rest) }
}

pub fn filter_name(f: &Filter) -> String {
    if !f.name.is_empty() { return f.name.clone(); }
    f.rules.iter().map(|r| match r { Rule::Glob(s) | Rule::Mime(s) => s.as_str() }).collect::<Vec<_>>().join(tr(", ", "、"))
}

/// What's going on, whatever is chosen.
fn news(s: &App) -> Option<String> {
    s.jobs.first().filter(|_| !s.jobs_open()).map(|j| format!("{}…", j.label)).or_else(|| s.said().map(Into::into)).or_else(|| s.tab().loading.then(|| tr("Loading…", "正在读取…").into()))
}
/// What the main button would take.
fn picked_text(s: &App, c: &Choose) -> String {
    if c.saves() { return String::new(); }
    if let Some(n) = news(s) { return n; }
    let t = s.tab();
    let one = |e: &Entry| if e.is_dir { e.name.clone() } else { format!("{}  |  {}", e.name, qingqi::human_size(e.size)) };
    if t.visual.is_some() { return trf!("Visual  |  {} selected", "可视  |  已选 {} 项", t.selected.len()); }
    // The cursor may do as the choice there, and then it's named.
    if s.columns() && t.selected.is_empty() && let [e] = &s.chosen()[..] { return one(e); }
    let mut picked = s.shown().filter(|e| t.selected.contains(&e.path));
    match (picked.next(), t.selected.len()) {
        (Some(e), 1) => one(e),
        (Some(_), n) => trf!("{n} selected", "已选 {n} 项"),
        // The folder that's open is what it takes then.
        _ if c.folders() && matches!(t.loc, Loc::Dir(_)) => t.loc.title(),
        _ => String::new(),
    }
}

fn footer(s: &App, l: &Look, c: &Choose, w: f32) -> El {
    let r = &c.request;
    let (two, menu, room) = fit_foot(s, c, w);
    let drop = |key: String, label: String, act: Act| row().key(key).label(label.clone()).h(34.0).pl(12.0).pr(8.0).gap(6.0).center_y().radius(10.0).fill(l.field).hover(l.hover).on_press(act)
        .child(l.t(label).grow(1.0).cut(Cut::End)).child(glyph(s, "pan-up-symbolic", 12.0, l.dim));
    let mut v = col().w_full().h(foot(s, w)).pr(PAD).pt(if r.choices.is_empty() { 0.0 } else { PAD });
    let asks = asks(w);
    for (n, some) in r.choices.chunks(asks).enumerate() {
        v = v.child(row().w_full().h(ASK).pl(4.0).gap(16.0).center_y().children(some.iter().enumerate().map(|(i, q)| {
            let i = n * asks + i;
            if q.options.is_empty() { return check(s, l, format!("choice-{i}"), &q.label, q.value == "true", Act::Flip(i)); }
            let now = q.options.iter().find(|o| o.0 == q.value).map_or("", |o| &o.1);
            row().gap(8.0).center_y().child(l.t(q.label.clone())).child(drop(format!("choice-{i}"), now.into(), Act::Options(i)).h(30.0).w(150.0))
        })));
    }
    let on = s.ready();
    let label = c.accept();
    let said = text(label.clone(), l.size, if on { l.accent_text } else { a(l.text, 0.4) });
    let own = wide(s, &label);
    let main = row().key("accept").label(label).h(38.0).px(12.0).w(own.min(MAIN)).center().radius(12.0).fill(if on { l.accent } else { l.field }).child(if own > MAIN { said.grow(1.0).cut(Cut::End) } else { said });
    let name = || row().h(38.0).grow(1.0).px(12.0).center_y().radius(12.0).fill(l.field).child(input(l, &c.name, Field::Name, tr("File name", "文件名")));
    let line = || row().w_full().h(FOOT).gap(PAD).center_y();
    if two { v = v.child(line().h(FOOT - PAD).pt(PAD).child(name())); }
    let types = r.filters.get(r.filter).filter(|_| !c.folders());
    let mut b = line();
    if c.saves() && !two { b = b.child(name()); }
    else if !two || types.is_none() { b = b.child(l.s(if room < 60.0 { String::new() } else { s.ui.status.clone().unwrap_or_default() }).pl(12.0).grow(1.0).cut(Cut::Middle)); }
    if let Some(f) = types { let e = drop("filters".into(), filter_name(f), Act::Filters).h(38.0).radius(12.0); b = b.child(if two { e.grow(1.0) } else { e.w(menu) }); }
    // With no room for it in the row, it's over the files for as long as it lasts.
    if let Some(n) = news(s).filter(|_| c.saves() || room < 60.0) { v = v.child(row().key("news").pin(Some(8.0), Some(-38.0), None, None).h(30.0).px(12.0).center().radius(10.0).fill(l.menu).border(l.border).child(text(n, l.small, l.text))); }
    v.child(b.child(row().key("leave").label(tr("Cancel", "取消")).h(38.0).w(wide(s, tr("Cancel", "取消"))).center().radius(12.0).fill(l.field).hover(l.hover).on_press(Act::Leave).child(l.t(tr("Cancel", "取消"))))
        .child(if on { main.hover(a(l.view, 0.15)).on_press(Act::Accept) } else { main }))
}

fn status(s: &App, l: &Look, w: f32) -> El {
    let mode = s.tab().visual.as_ref().map(|_| row().h(20.0).px(8.0).center().radius(6.0).fill(l.accent).child(text(tr("Visual", "可视"), l.small * 0.95, l.accent_text)));
    let own = row().h(30.0).w_full().px(12.0).gap(10.0).center_y().children(mode).child(text(s.ui.status.clone().unwrap_or_default(), l.small, a(l.text, 0.7)).grow(1.0).cut(Cut::End));
    if s.jobs.is_empty() { return own; }
    let (n, f, open) = (s.jobs.len(), together(&s.jobs), s.jobs_open());
    let says = match f { Some(f) => count!(n, "{n} task {}", "{n} tasks {}", "{n} 个任务 {}", percent(f)), None => count!(n, "{n} task", "{n} tasks", "{n} 个任务") };
    own.child(row().key("jobs").label(tr("Running tasks", "正在进行的任务")).h(24.0).px(8.0).gap(8.0).center_y().radius(7.0).fill(if open { l.field } else { NONE }).hover(l.hover).on_press(Act::Jobs)
        .child(text(says, l.small, l.text)).children((w >= 240.0).then(|| bar(l, f.unwrap_or(0.0), if w < 320.0 { 40.0 } else { 90.0 }))).child(glyph(s, if open { "go-down-symbolic" } else { "go-up-symbolic" }, 12.0, l.dim)))
}

/// How far a job is, once that's known. Comparing at its end is told apart, so that it never goes back.
fn done(j: &Job) -> Option<f32> {
    let p = &j.progress;
    of(&p.done, &p.total).filter(|_| !p.blind.load(Relaxed))
}
fn of(a: &std::sync::atomic::AtomicU64, b: &std::sync::atomic::AtomicU64) -> Option<f32> { let n = b.load(Relaxed); (n > 0).then(|| (a.load(Relaxed) as f32 / n as f32).min(1.0)) }
/// How far all of them are that can tell. Those that count bytes weigh as much as they have to do, the others as much as those do on average.
fn together(v: &[Job]) -> Option<f32> {
    let known: Vec<(f32, Option<f32>)> = v.iter().filter_map(|j| Some((done(j)?, j.bytes().then(|| j.progress.total.load(Relaxed).max(1) as f32)))).collect();
    let bytes: Vec<f32> = known.iter().filter_map(|k| k.1).collect();
    let mean = if bytes.is_empty() { 1.0 } else { bytes.iter().sum::<f32>() / bytes.len() as f32 };
    let all: f32 = known.iter().map(|k| k.1.unwrap_or(mean)).sum();
    (!known.is_empty()).then(|| known.iter().map(|k| k.0 * k.1.unwrap_or(mean)).sum::<f32>() / all)
}
/// It's never all done, as then it's gone.
fn percent(f: f32) -> String { format!("{}%", ((f * 100.0) as u32).min(99)) }
fn named(j: &Job) -> String { if j.what.is_empty() { j.label.into() } else { format!("{} {}", j.label, j.what) } }
/// How far it is, how fast, and how long it still takes, or less of that.
fn says(j: &Job, less: usize) -> String {
    if let Some(f) = of(&j.progress.looked, &j.progress.to_look) { return trf!("Verifying {}", "正在核对 {}", percent(f)); }
    let Some(f) = done(j) else { return if j.progress.blind.load(Relaxed) { tr("Writing", "正在写入").into() } else { String::new() } };
    let mut v = vec![percent(f)];
    if let Some(p) = &j.pace && let Some((n, _)) = p.speed {
        if less < 1 { v.push(speed(n)); }
        if less < 2 && let Some(t) = p.left { v.push(trf!("{} left", "剩余 {}", time_left(t))); }
    }
    v.join("  |  ")
}
fn speed(n: u64) -> String {
    let s = qingqi::human_size(n);
    // Two digits are enough to follow.
    match s.split_once('.') { Some((a, b)) if a.len() > 1 => format!("{a}{}/s", &b[1..]), _ => format!("{s}/s") }
}
fn time_left(s: u64) -> String {
    match (s / 3600, s % 3600 / 60) { (0, 0) => trf!("{s} s", "{s} 秒"), (0, m) => trf!("{m} min", "{m} 分钟"), (h, 0) => trf!("{h} h", "{h} 小时"), (h, m) => trf!("{h} h {m} min", "{h} 小时 {m} 分钟") }
}
fn bar(l: &Look, f: f32, w: f32) -> El { el().size(w, 5.0).radius(2.5).fill(l.field).child(el().size(w * f, 5.0).radius(2.5).fill(l.accent)) }
fn stop(s: &App, l: &Look, j: &Job) -> El {
    if j.progress.settled.load(Relaxed) || j.progress.total.load(Relaxed) == 0 && !j.stops { return el().size(22.0, 22.0); }
    row().key(format!("cancel-{}", j.id)).label(tr("Cancel", "取消")).size(22.0, 22.0).center().radius(7.0).hover(l.hover).on_press(Act::CancelJob(j.id)).child(glyph(s, "window-close-symbolic", 13.0, l.text))
}

/// Every running job, above the status bar. As much of it as fits below the toolbar.
fn jobs(s: &App, l: &Look, p: &mut Painter, w: f32, h: f32) -> El {
    let (w, up) = ((w - 24.0).clamp(0.0, 400.0), foot(s, w) + 6.0);
    let (k, inner) = (s.scale.get(), (w - 64.0).max(0.0));
    let mut wide = |t: &str| (p.line(t, Style { size: (l.small * k * 64.0) as i32, bold: false, mono: false }).width / k).ceil() + 1.0;
    col().key("job-list").floats().pin(None, None, Some(12.0), Some(up)).w(w).max_h((h - up - 54.0 - 6.0).clamp(0.0, 360.0)).padding(6.0).scroll(s.ui.scrolls.get("job-list").copied().unwrap_or(0.0)).radius(12.0).fill(l.menu).border(l.border).shadow(24.0).on_press(Act::Nothing)
        .children(s.jobs.iter().map(|j| {
            // First the name gets shorter, then the speed goes, and then the time. In steps, so nothing shifts with every digit.
            let (name, mut end, mut n) = (named(j), String::new(), 0.0);
            let least = wide(&name).min(wide(j.label) + 50.0);
            for i in 0..3 { end = says(j, i); n = (wide(&end) / 12.0).ceil() * 12.0; if inner - 8.0 - n >= least { break; } }
            row().key(format!("job-{}", j.id)).w_full().px(10.0).py(7.0).gap(10.0).center_y()
                .child(col().grow(1.0).gap(6.0)
                    .child(row().w_full().gap(8.0).child(text(name, l.small, l.text).grow(1.0).cut(Cut::Middle)).child(row().w(n).child(el().grow(1.0)).child(l.s(end))))
                    .child(bar(l, done(j).unwrap_or(0.0), inner)))
                .child(stop(s, l, j))
        }))
}

// The file area

/// Where every row is, so the rubber band, the arrow keys and the layout agree.
#[derive(Default)]
pub struct Grid { cols: usize, cell: f32, icon: f32, line: f32, inset: f32, tops: Vec<f32> }
impl Grid {
    pub fn total(&self) -> f32 { self.tops.last().copied().unwrap_or(0.0) + 40.0 }
    pub fn touches(&self, i: usize, b: [f32; 4]) -> bool {
        let r = i / self.cols.max(1);
        let (Some(a), Some(z)) = (self.tops.get(r), self.tops.get(r + 1)) else { return false };
        let (x0, x1, y0, y1) = (b[0].min(b[2]), b[0].max(b[2]), b[1].min(b[3]), b[1].max(b[3]));
        let x = self.inset + (i % self.cols) as f32 * self.cell;
        x0 < x + self.cell - self.inset && x1 > x + self.inset && y0 < *z && y1 > *a
    }
}

/// Works out the grid again if anything it depends on changed, and where it's scrolled to.
fn lay_files(s: &mut App, p: &mut Painter, w: f32, h: f32) {
    let (list, k, columns) = (s.prefs.view.rows(), s.scale.get(), s.columns());
    let up = 54.0 + if s.tabs.len() > 1 { 42.0 } else { 0.0 };
    let top = up + if list && !columns { LIST_ROW } else { 0.0 };
    let side = pane_width(w);
    s.ui.roomy = side.is_some();
    let high = (h - up - foot(s, w)).max(0.0);
    let (left, mid, right) = columns::widths(w - SIDE - PAD);
    let side = if columns { right } else { side.filter(|_| s.prefs.preview) };
    s.ui.pane = side.map(|n| [w - PAD - n, up, n, high]);
    s.ui.left = left.map(|n| [SIDE, up, n, high]);
    let area = if columns { [SIDE + columns::before(left), up, mid, (high - if s.tab().find.is_some() { columns::FIND } else { 0.0 }).max(0.0)] }
        else { [SIDE, top, w - SIDE - PAD - s.ui.pane.map_or(0.0, |r| r[2] + PAD), (h - top - foot(s, w)).max(0.0)] };
    let of = (s.tab().id, s.arranged, [area[2].to_bits(), k.to_bits(), s.theme.font_size.to_bits()], s.prefs.zoom, s.prefs.view);
    let old = std::mem::replace(&mut s.ui.area, area)[3];
    if columns && old != area[3] { s.resized(old); }
    if s.ui.grid_of != of {
        s.ui.grid_of = of;
        let (icon, line, n) = (ZOOM[s.prefs.zoom], (s.theme.font_size * 1.3).round(), s.tab().shown.len());
        s.ui.grid = if columns { Grid { cols: 1, cell: area[2], icon: 20.0, line, inset: 0.0, tops: (0..=n).map(|i| columns::EDGE + i as f32 * columns::ROW).collect() } } else if list { Grid { cols: 1, cell: area[2], icon: 20.0, line, inset: 0.0, tops: (0..=n).map(|i| i as f32 * LIST_ROW).collect() } } else {
            let cell = icon + 72.0;
            let cols = (((area[2] - PAD * 2.0) / cell).floor() as usize).max(1);
            let (mut tops, mut y) = (Vec::with_capacity(n / cols + 2), PAD);
            tops.push(y);
            let st = Style { size: (s.theme.font_size * k * 64.0) as i32, bold: false, mono: false };
            let names: Vec<&Entry> = s.shown().collect();
            for r in names.chunks(cols) { y += icon + 14.0 + line * r.iter().map(|e| lines(p, &e.name, (cell - 14.0) * k, st, n < 2000)).max().unwrap_or(1) as f32; tops.push(y); }
            Grid { cols, cell, icon, line, inset: PAD, tops }
        };
        s.cols.set(s.ui.grid.cols);
    }
    let most = (s.ui.grid.total() - area[3]).max(0.0);
    if let Some(i) = s.want_row.take() && let (Some(a), Some(b)) = (s.ui.grid.tops.get(i / s.ui.grid.cols), s.ui.grid.tops.get(i / s.ui.grid.cols + 1)) {
        let (a, b) = (*a, *b);
        s.ui.stop();
        // In columns the next few rows stay in sight, and a cursor far off comes to the middle.
        let (row, view, at) = (columns::ROW, area[3], s.ui.scroll);
        if columns && (a < at - row * 3.0 || b > at + view + row * 3.0) { s.ui.scroll = (a + b - view) / 2.0; }
        else if columns { let m = (row * 2.0).min((view - row) / 2.0).max(0.0); s.ui.scroll = at.max(b + m - view).min(a - m); }
        else if a - PAD < s.ui.scroll { s.ui.scroll = a - PAD; } else if b + PAD > s.ui.scroll + area[3] { s.ui.scroll = b + PAD - area[3]; }
    }
    s.ui.scroll = s.ui.scroll.clamp(0.0, most);
}

/// How wide the preview beside the files is. None if they'd be left with too little.
fn pane_width(w: f32) -> Option<f32> {
    let n = ((w - SIDE) * 0.34).clamp(240.0, 420.0).round();
    (w - SIDE - PAD * 2.0 - n >= 300.0).then_some(n)
}

/// Has the preview follow the selection.
fn look_at_chosen(s: &mut App, p: &mut Painter) {
    let t = s.tab();
    let one = if s.columns() { s.ui.pane.and_then(|_| t.under_cursor()).cloned() } else if let (Some(_), 1, Some(path)) = (s.ui.pane, t.selected.len(), t.selected.iter().next()) {
        let at = (t.id, s.arranged);
        // Looking for it takes a while among thousands.
        match s.preview.wanted().filter(|e| e.path == *path && s.preview.at == at) { Some(e) => Some(e.clone()), None => { let e = s.shown().find(|e| e.path == *path).cloned(); s.preview.at = at; e } }
    } else { None };
    let r = s.ui.pane.unwrap_or_default();
    let one = one.filter(|e| !s.is_leaving(&e.path));
    s.look_at(p, one, [r[2], r[3]]);
}

/// What the preview says of several files: how many, and how big.
fn many_text(s: &App) -> String {
    let t = s.tab();
    if s.ui.pane.is_none() || s.columns() || t.selected.len() < 2 || matches!(t.loc, Loc::Net(_)) { return String::new(); }
    let (mut size, mut dirs, mut far) = (0, false, false);
    for e in s.shown().filter(|e| t.selected.contains(&e.path)) { if e.is_dir { dirs = true; far |= e.far; } else { size += e.size; } }
    // Counting over the network would take ages.
    if far { return String::new(); }
    match if dirs { s.folder_size() } else { Some((0, 0)) } { Some((b, _)) => trf!("{} in total", "共 {}", qingqi::human_size(b + size)), None => tr("Calculating size…", "正在计算大小…").into() }
}

fn pane(s: &App, l: &Look) -> Option<El> {
    let [_, _, w, h] = s.ui.pane?;
    if s.columns() { return None; }
    let n = s.tab().selected.len();
    let e = if n > 1 { preview::hint(l, [w, h], Some(&trf!("{n} selected", "已选 {n} 项")), &s.ui.many) } else if n == 0 { preview::hint(l, [w, h], None, "") } else { preview::draw(s, l, [w, h]) };
    Some(row().w(w + PAD).h_full().child(e.fill(l.view).radius(14.0).on_press(Act::Around).children(l.edge())))
}

/// How many lines a name takes, up to three. Folders with thousands of files get a generous guess,
/// since measuring them all would hold up the window.
fn lines(p: &mut Painter, name: &str, width: f32, st: Style, exact: bool) -> usize {
    let w: f32 = name.chars().map(|c| if c.is_ascii() { if c.is_ascii_uppercase() || "mw@%".contains(c) { 0.74 } else { 0.56 } } else { 1.0 }).sum::<f32>() * st.size as f32 / 64.0;
    if w <= width { 1 } else if exact { fit(p, name, st, width, Cut::Wrap(3)).len() } else { ((w / width * 1.12).ceil() as usize).clamp(2, 3) }
}

/// The scroll bar's handle: its top and height.
pub fn handle(at: f32, view: f32, total: f32) -> (f32, f32) {
    let h = (view * view / total).clamp(36.0, view.max(36.0));
    (at / (total - view).max(1.0) * (view - h), h)
}

/// A scroll bar over the right edge of what scrolls. The strip it's in is always there to be found by the pointer.
pub fn scroll_bar(l: &Look, key: &str, act: Act, (y, h): (f32, f32), shown: f32) -> El {
    let e = el().key(key).pin(None, Some(0.0), Some(0.0), Some(0.0)).w(12.0).on_press(act);
    if shown == 0.0 { return e; }
    e.child(el().key(key).pin(None, Some(y + 3.0), Some(3.0), None).size(5.0, h - 6.0).radius(2.5).fill(a(l.text, 0.22 * shown)).hover(a(l.text, 0.3 * shown)))
}

fn files(s: &App, l: &Look) -> El {
    let (t, g, u) = (s.tab(), &s.ui.grid, &s.ui);
    let mut card = col().key("files").label(tr("Files", "文件")).grow(1.0).w_full();
    if !s.columns() { card = card.fill(l.view).radius(14.0); }
    if s.prefs.view == View::List { card = card.child(header(s, l)); }
    // Only the rows on screen are made.
    let rows = g.tops.len().saturating_sub(1);
    let first = g.tops.partition_point(|y| *y <= u.scroll).saturating_sub(1).min(rows);
    let last = g.tops.partition_point(|y| *y < u.scroll + u.area[3]).min(rows);
    let mut area = el().key("area").grow(1.0).w_full().scroll(0.0).on_press(Act::Area);
    for r in first..last {
        let (y, h) = (g.tops[r] - u.scroll, g.tops[r + 1] - g.tops[r]);
        let items = t.shown.iter().enumerate().skip(r * g.cols).take(g.cols);
        area = if s.columns() { area.children(items.map(|(i, &e)| columns::file(s, l, &t.entries[e], i).pin(Some(0.0), Some(y), Some(0.0), None))) }
            else if s.prefs.view.rows() { area.children(items.map(|(i, &e)| list_row(s, l, &t.entries[e], i).pin(Some(0.0), Some(y), Some(0.0), None))) }
            else { area.children(items.enumerate().map(|(n, (i, &e))| cell(s, l, &t.entries[e], i, h).pin(Some(PAD + n as f32 * g.cell), Some(y), None, None))) };
    }
    if let Some([x0, y0, x1, y1]) = s.band { area = area.child(el().pin(Some(x0.min(x1)), Some(y0.min(y1) - u.scroll), None, None).size((x1 - x0).abs(), (y1 - y0).abs()).fill(a(l.accent, 0.2)).border(l.accent)); }
    if g.total() - 40.0 > u.area[3] {
        area = area.child(scroll_bar(l, "bar", Act::Bar(Strip::Files), handle(u.scroll, u.area[3], g.total()), u.bar.shown()));
    }
    card = card.child(area).children(columns::find(s, l));
    // Rows reach the card's corners, so what's outside its curve is painted over.
    if s.prefs.view == View::List { card = card.child(columns::corners(l)); }
    if !s.columns() { card = card.children(l.edge()); }
    if s.drop_on.is_some() && s.drop_on == s.dir() { let d = if s.columns() { 3.0 } else { 0.0 }; card = card.child(el().pin(Some(d), Some(d), Some(d), Some(d)).radius(14.0 - d).ring(a(l.accent, 0.6), 2.0)); }
    if let Some(e) = &t.error { card = card.child(note(l, &shut(e))); }
    else if t.shown.is_empty() && !t.loading { card = card.child(note(l, if t.search.as_ref().is_some_and(|q| !q.text.is_empty()) { tr("Not found", "没有找到") } else if t.loc == Loc::Trash { tr("Trash is empty", "回收站是空的") } else if s.choose.as_ref().is_some_and(|c| t.entries.iter().any(|e| !c.shows(e))) { tr("No files of this type", "没有这种类型的文件") } else if t.loc == Loc::Recent { tr("No recent files", "没有最近访问的文件") } else if matches!(&t.loc, Loc::Net(u) if u.starts_with("network:")) { tr("No other computers found", "没有发现其他电脑") } else { EMPTY.get() })); }
    row().w_full().grow(1.0).pr(PAD).child(if s.columns() { columns::card(s, l, card) } else { card.h_full() })
}

pub const EMPTY: Tr = Tr("The folder is empty", "文件夹是空的");
pub fn shut(e: &str) -> String { trf!("Couldn't open folder: {e}", "打不开文件夹：{e}") }
/// Words where the files would be, when there are none.
pub fn note(l: &Look, t: &str) -> El { row().pin(Some(20.0), Some(60.0), Some(20.0), None).center_x().child(text(t, l.size, l.dim).cut(Cut::Wrap(6))) }

/// A file's picture in a row, the same in every column and list.
pub fn row_picture(s: &App, f: &Entry, ask: Turn) -> El { file_picture(s, f, 20.0, faded(s, f), ask) }
fn faded(s: &App, f: &Entry) -> bool { s.cut.contains(&f.path) || f.hidden() || !s.usable(f) }
fn file_picture(s: &App, f: &Entry, size: f32, faded: bool, ask: Turn) -> El {
    let tint = [255, 255, 255, if faded { 128 } else { 255 }];
    let one = |p: Option<Rc<Pixels>>, size: f32| picture(p, size, tint);
    let thumb = s.thumb(f, size, ask);
    let edge = thumb.as_ref().and_then(|p| Some(row().size(size, size).center().child(el().size(p.w as f32 / s.scale.get(), p.h as f32 / s.scale.get()).border(paper_edge(&look(s), f)?))));
    let pic = one(thumb.or_else(|| s.file_icon(f, size)), size).children(edge);
    if !f.is_link { return pic; }
    // Themes may have the badge as a PNG, and loading what reads those takes longer than all else in the first frame. It comes right after.
    if s.frame == 1 { s.settle.set(Some(std::time::Instant::now())); return pic; }
    let k = (size * 0.3).clamp(9.0, 24.0);
    pic.child(one(s.icon(&["emblem-symbolic-link"], k), k).pin(None, None, Some(0.0), Some(0.0)))
}

/// What the edge of a page is drawn in where the ground is as white as the paper.
pub fn paper_edge(l: &Look, f: &Entry) -> Option<Color> { (crate::cover::is_page(f.mime) && l.view[..3].iter().all(|v| *v > 200)).then(|| a(l.text, 0.25)) }

fn cell(s: &App, l: &Look, f: &Entry, i: usize, h: f32) -> El {
    let g = &s.ui.grid;
    let on = s.tab().selected.contains(&f.path) || s.drop_on.as_ref() == Some(&f.path);
    let key = format!("file-{i}");
    let mut e = col().key(key.clone()).w_full().grow(1.0).pt(4.0).gap(5.0).center_x().radius(10.0).fill(if on { l.selected } else { NONE })
        .child(file_picture(s, f, g.icon, faded(s, f), Turn::Now))
        .child(text(f.name.clone(), l.size, if s.usable(f) { l.text } else { l.dim }).w(g.cell - 14.0).text_center().cut(Cut::Wrap(3)).line(g.line));
    if !on { e = e.hover(l.hover); }
    col().key(key).label(f.name.clone()).size(g.cell, h).px(4.0).py(1.0).on_press(Act::File(i)).child(e)
}

/// What follows the pointer while files are dragged, its size, and where that starts from the pointer:
/// the files as they look in the folder, below the pointer so that it hides no target.
pub fn dragged(s: &App) -> (El, [f32; 4]) {
    const W: f32 = 150.0;
    const STEP: f32 = 6.0;
    let (l, v) = (look(s), &s.ui.dragged);
    let files: Vec<&Entry> = v.iter().take(3).filter_map(|p| s.shown().find(|e| e.path == *p)).collect();
    let name = match (&v[..], files.first()) { ([_], Some(e)) => e.name.clone(), _ => count!(v.len(), "{} item", "{} items", "{} 项", v.len()) };
    let size = s.ui.grid.icon.clamp(48.0, 96.0);
    let up = STEP * files.len().saturating_sub(1) as f32;
    let left = (W - size) / 2.0;
    let icons = files.iter().enumerate().rev().map(|(i, f)| {
        // Until this size is ready, the one in the folder does.
        let own = s.ui.grid.icon;
        let pic = s.thumb(f, size, Turn::Now).or_else(|| s.file_icon(f, size)).or_else(|| s.thumb(f, own, Turn::Now)).or_else(|| s.file_icon(f, own));
        let d = STEP * i as f32;
        picture(pic, size, [255; 4]).pin(Some(left + d), Some(up - d), None, None)
    });
    // On a ground of its own, to be readable over any window.
    let label = el().radius(7.0).fill(l.view).child(el().radius(7.0).fill(l.selected).px(7.0).py(2.0).child(l.t(name).text_center().cut(Cut::Wrap(2)).line(s.ui.grid.line)));
    let h = up + size + 5.0 + s.ui.grid.line * 2.0 + 6.0;
    let e = el().size(W, h).children(icons).child(col().center_x().child(label).pin(Some(0.0), Some(up + size + 5.0), Some(0.0), None));
    (e, [W, h, 10.0 - left, 10.0 - up])
}

/// Whether the list has room for the type and the time beside the names.
fn columns(s: &App) -> (bool, bool) { (s.ui.area[2] >= 640.0, s.ui.area[2] >= 440.0) }

fn header(s: &App, l: &Look) -> El {
    let now = s.order();
    let one = |t: &str, by: SortBy, w: Option<f32>| {
        let mark = if now.0 == by { if now.1 { " ▾" } else { " ▴" } } else { "" };
        let e = row().key(format!("sort-{t}")).label(t).h_full().px(8.0).center_y().hover(l.hover).on_press(Act::Sort(by)).child(l.s(format!("{t}{mark}")));
        match w { Some(w) => e.w(w), None => e.grow(1.0) }
    };
    let (kind, time) = columns(s);
    let mut r = row().w_full().h(LIST_ROW).pl(30.0).pr(8.0).child(one(tr("Name", "名称"), SortBy::Name, None)).child(one(tr("Size", "大小"), SortBy::Size, Some(100.0)));
    if kind { r = r.child(one(tr("Type", "类型"), SortBy::Type, Some(170.0))); }
    if time { r = r.child(one(tr("Modified", "修改时间"), SortBy::Modified, Some(150.0))); }
    r
}

pub fn when(e: &Entry) -> String { e.modified.map(|t| qingqi::local(t, " ", false)).unwrap_or_default() }

fn list_row(s: &App, l: &Look, f: &Entry, i: usize) -> El {
    let on = s.tab().selected.contains(&f.path) || s.drop_on.as_ref() == Some(&f.path);
    let small = |t: String, w| row().w(w).px(8.0).child(l.s(t).grow(1.0).cut(Cut::End));
    // A search shows where each result is.
    let name = match (&s.tab().search, &s.tab().loc) { (Some(q), Loc::Dir(d)) if !q.text.is_empty() => f.path.strip_prefix(d).unwrap_or(&f.path).display().to_string(), _ => f.name.clone() };
    let (kind, time) = columns(s);
    let mut e = row().key(format!("file-{i}")).label(f.name.clone()).h(LIST_ROW).pl(10.0).pr(8.0).center_y().fill(if on { l.selected } else { NONE }).on_press(Act::File(i))
        .child(row_picture(s, f, Turn::Now))
        .child(row().grow(1.0).px(8.0).child(text(name, l.size, if s.usable(f) { l.text } else { l.dim }).grow(1.0).cut(Cut::Middle)))
        .child(small(if f.is_dir { String::new() } else { qingqi::human_size(f.size) }, 100.0));
    if kind { e = e.child(small(describe(f.mime).into(), 170.0)); }
    if time { e = e.child(small(when(f), 150.0)); }
    if on { e } else { e.hover(l.hover) }
}

// The context menu

const ITEM: f32 = 32.0;
const LINE: f32 = 9.0;
pub fn sub_id(menu: u64, i: usize) -> u64 { menu << 8 | i as u64 }
/// The menu itself. No item has this number.
pub fn menu_id(menu: u64) -> u64 { sub_id(menu, 255) }
/// The room inside its edge.
pub const MENU_PAD: f32 = 6.0;
pub const MENU_W: f32 = 270.0;
pub fn height(v: &[Item]) -> f32 { v.iter().map(|i| if matches!(i, Item::Line) { LINE } else { ITEM }).sum::<f32>() + MENU_PAD * 2.0 }
/// The corners of what's lit in a menu, which run beside its own.
fn inner(radius: f32) -> f32 { (radius - MENU_PAD).max(radius * 0.5).min(ITEM / 2.0) }

/// One menu, `h` high. `top` is the one the others open from.
pub fn menu(s: &App, m: &Menu, top: bool, h: f32) -> El {
    let l = &look(s);
    let (items, open, radius) = (m.list(top), m.sub.filter(|_| top), s.prefs.menu_radius);
    let key = if top { "menu" } else { "sub" };
    let mut v = col().key(key).padding(MENU_PAD).radius(radius).fill(l.menu).border(l.border).shadow(24.0).on_press(Act::Nothing);
    if height(items) > h { v = v.scroll(s.ui.scrolls.get(key).copied().unwrap_or(0.0)); }
    // Without any icon there's no room kept for them, but a list to tick mustn't move when nothing in it is.
    let icons = items.iter().any(|i| match i { Item::Do { icon, cmd, .. } => !icon.is_empty() || matches!(cmd, menu::Cmd::Show(_) | menu::Cmd::Filter(_) | menu::Cmd::Option(..)), Item::Sub { icon, .. } => !icon.is_empty(), Item::Line => false });
    v.children(items.iter().enumerate().map(|(i, it)| {
        let base = |label: &str, icon: &str, on: bool| {
            let t = if on { l.text } else { a(l.text, 0.4) };
            let e = row().key(format!("item-{top}-{i}")).label(label).h(ITEM).w_full().px(10.0).gap(10.0).center_y().radius(inner(radius)).children(icons.then(|| glyph(s, icon, 16.0, t))).child(text(label, l.size, t).grow(1.0).cut(Cut::End));
            if on { e.hover(a(l.text, 0.1)).press(a(l.accent, 0.35)).on_press(Act::Item(top, i)) } else { e.on_press(Act::Nothing) }
        };
        match it {
            Item::Line => col().h(LINE).w_full().center_y().child(el().h(1.0).w_full().fill(l.rule(0.6))),
            Item::Do { label, icon, hint, cmd, on } => {
                let (label, icon, hint): (&str, &str, &str) = if s.shift && matches!(cmd, menu::Cmd::Trash) { (tr("Delete permanently…", "永久删除…"), "edit-delete-symbolic", if hint.is_empty() { "" } else { "Shift+Delete" }) } else { (label, icon, hint) };
                base(label, icon, *on).child(l.s(hint))
            }
            Item::Sub { label, icon, .. } => base(label, icon, true).child(glyph(s, "go-next-symbolic", 12.0, l.dim)).fill(if open == Some(i) { a(l.text, 0.1) } else { NONE }),
        }
    }))
}

// Dialogs

fn check(s: &App, l: &Look, key: String, label: &str, on: bool, act: Act) -> El {
    let mark = row().size(20.0, 20.0).center().radius(6.0).fill(if on { l.accent } else { l.field });
    // Its ground alone is too faint on white.
    let mark = if l.airy && !on { mark.border(a(l.text, 0.3)) } else { mark };
    row().key(key).label(label).gap(10.0).center_y().on_press(act).child(if on { mark.child(glyph(s, "object-select-symbolic", 14.0, l.accent_text)) } else { mark }).child(l.t(label))
}

/// What's between a dialog's title and its buttons.
pub const BODY: &str = "dialog-body";
fn dialog(s: &App, l: &Look, p: &mut Painter, d: &Dialog, room: f32, high: f32) -> El {
    let push = |key: &str, label: &str, main: bool, act: Act| row().key(key).label(label).h(36.0).px(18.0).center().radius(10.0).fill(if main { l.accent } else { l.field }).hover(if main { a(l.view, 0.15) } else { a(l.text, 0.07) }).on_press(act).child(text(label, l.size, if main { l.accent_text } else { l.text }));
    let para = |t: String| text(t, l.size, a(l.text, 0.8)).cut(Cut::Wrap(20));
    let field = |e: &TextEdit, i: usize, hint: &str| row().w_full().h(38.0).px(12.0).center_y().radius(10.0).fill(l.field).child(input(l, e, Field::Dialog(i), hint));
    let list = |key: &str, h: f32| col().key(key).w_full().max_h(h).scroll(s.ui.scrolls.get(key).copied().unwrap_or(0.0));
    // Red words on a plain button: clearly the dangerous one, without inviting the click.
    let red: Color = if l.view[1] < 80 { [0xff, 0x8a, 0x80, 255] } else { [0xb3, 0x26, 0x1e, 255] };
    let danger = |label: &str| row().key("ok").label(label).h(36.0).px(18.0).center().radius(10.0).fill(l.field).hover(a(red, 0.2)).on_press(Act::Ok).child(text(label, l.size, red));
    let cancel = || push("cancel", tr("Cancel", "取消"), false, Act::Cancel);
    let ok = |t: &str| vec![cancel(), push("ok", t, true, Act::Ok)];
    // The name if it's only one.
    let one = |v: &[PathBuf]| if let [p] = v { Some(p.file_name().unwrap_or_default().to_string_lossy().into_owned()) } else { None };
    let away = |v: &[PathBuf]| match s.away_among(v).len() { 0 => String::new(), n => count!(n, " ({n} in another folder)", " ({n} in other folders)", "（{n} 项在其他文件夹）") };
    // Around the button the keys are on, and a little away from it so that it shows on any colour.
    let at = s.picked();
    let lit = |i: usize, e: El| if at == Some(i) { e.child(el().pin(Some(-4.0), Some(-4.0), Some(-4.0), Some(-4.0)).radius(14.0).ring(l.accent, 2.0)) } else { e };
    // Those in other folders can't be seen, so they're listed.
    let elsewhere = |v: &[PathBuf], c: Color| {
        let (far, mut b) = (s.away_among(v), vec![]);
        if far.is_empty() { return b; }
        b.push(text(if v.len() == 1 { tr("Location:", "位置：").into() } else { count!(far.len(), "{} item in another folder:", "{} items in other folders:", "{} 项在其他文件夹：", far.len()) }, l.size, c).bold());
        b.extend(far.iter().take(5).map(|p| l.s(p.display().to_string()).w_full().cut(Cut::Middle)));
        if far.len() > 5 { b.push(l.s(trf!("{} more", "还有 {} 项", far.len() - 5))); }
        b
    };
    // What's left of the buttons.
    let mut left = el().grow(1.0);
    let (title, body, buttons): (String, Vec<El>, Vec<El>) = match d {
        Dialog::Message(t, b) => (t.clone(), vec![para(b.clone())], vec![push("ok", tr("Close", "关闭"), true, Act::Cancel)]),
        Dialog::Rename(p, e) => (tr("Rename", "重命名").into(), {
            let far = !s.away_among(std::slice::from_ref(p)).is_empty();
            let at = if far { p.parent().map(|d| l.s(trf!("Location: {}", "位置：{}", d.display())).w_full().cut(Cut::Middle)) } else { None };
            at.into_iter().chain([field(e, 0, tr("Name", "名称"))]).collect()
        }, ok(tr("Rename", "重命名"))),
        Dialog::NewDir(e) => (tr("New folder", "新建文件夹").into(), vec![field(e, 0, tr("Name", "名称"))], ok(tr("Create", "创建"))),
        Dialog::NewFile(e, _) => (tr("New file", "新建文件").into(), vec![field(e, 0, tr("Name", "名称"))], ok(tr("Create", "创建"))),
        Dialog::Batch { paths, find, with } => {
            let new = crate::state::batch_names(paths, &find.text, &with.text);
            let v = list("preview", 220.0).gap(4.0).children(paths.iter().zip(&new).map(|(p, n)| {
                let old = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let same = old == *n;
                row().w_full().gap(8.0).child(l.s(old).w(196.0).cut(Cut::Middle)).child(text(n.clone(), l.small, if same { l.dim } else { l.text }).grow(1.0).cut(Cut::Middle))
            }));
            (count!(paths.len(), "Rename {} item{}", "Rename {} items{}", "重命名 {} 项{}", paths.len(), away(paths)), vec![field(find, 0, tr("Find (empty for the whole name, extension kept)", "查找（留空为整个名称，扩展名不变）")), field(with, 1, tr("Replace with", "替换为")), para(tr("{n}: number\n{name}: original name, only if Find is empty", "{n}：序号\n{name}：原名称，仅查找留空时可用").into()), v], ok(tr("Rename", "重命名")))
        }
        Dialog::Delete(v) => (match one(v) { Some(p) => trf!("Delete “{p}” permanently?", "永久删除“{p}”？"), None => trf!("Delete the {} selected items permanently?", "永久删除选中的 {} 项？", v.len()) }, {
            let mut b = elsewhere(v, red);
            // Where the list may not fit, what matters most stays in sight.
            b.insert(if high < 480.0 { 0 } else { b.len() }, para(tr("Deleted items can't be restored", "删除后无法恢复").into()));
            b
        }, vec![cancel(), danger(tr("Delete permanently", "永久删除"))]),
        Dialog::Trash(v) => (match one(v) { Some(p) => trf!("Move “{p}” to Trash?", "把“{p}”移到回收站？"), None => trf!("Move the {} selected items to Trash?", "把选中的 {} 项移到回收站？", v.len()) }, elsewhere(v, l.text), ok(tr("Move to Trash", "移到回收站"))),
        Dialog::Quit => {
            let mut v: Vec<El> = s.at_work().take(5).map(|j| row().w_full().gap(12.0).child(text(named(j), l.size, a(l.text, 0.8)).grow(1.0).cut(Cut::Middle)).child(text(says(j, 2), l.size, a(l.text, 0.8)))).collect();
            let more = s.at_work().count().saturating_sub(5);
            if more > 0 { v.push(l.s(trf!("{more} more", "还有 {more} 项"))); }
            (tr("These tasks are still running. Quit anyway?", "以下操作仍在进行中，确认退出？").into(), v, vec![cancel(), danger(tr("Quit", "退出"))])
        }
        Dialog::Overwrite(p) => (trf!("Replace the existing “{}”?", "替换已有的“{}”？", p.file_name().unwrap_or_default().to_string_lossy()), vec![], vec![cancel(), danger(tr("Replace", "替换"))]),
        Dialog::Select(e) => (tr("Select by name", "按名称选择").into(), vec![field(e, 0, "*.jpg;*.png")], ok(tr("Select", "选择"))),
        Dialog::NameBookmark(_, e) => (tr("Change display name", "更改显示名称").into(), vec![field(e, 0, tr("Empty for the folder's name", "留空为文件夹名称"))], ok(tr("OK", "确定"))),
        Dialog::Info(name, v) => { let w = names(s, 60.0, &v.iter().map(|x| x.0).collect::<Vec<_>>()); (name.clone(), v.iter().map(|(k, t)| row().w_full().gap(12.0).child(text(*k, l.size, l.dim).w(w)).child(l.t(t.clone()).grow(1.0).cut(Cut::Wrap(9)))).collect(), vec![push("ok", tr("Close", "关闭"), true, Act::Cancel)]) }
        Dialog::Unlock { paths, password, wrong, .. } => (match one(paths) { Some(p) => trf!("Extract “{p}”", "解压“{p}”"), None => trf!("Extract {} archives", "解压选中的 {} 项", paths.len()) }, wrong.then(|| para(tr("Wrong password", "密码错误").into())).into_iter().chain([field(password, 0, tr("Password", "密码"))]).collect(), ok(tr("Extract", "解压"))),
        Dialog::Archive { paths, name, format, password } => {
            let chips = row().w_full().gap(6.0).children(archive::formats().into_iter().map(|i| {
                let on = i == *format;
                let e = row().key(format!("format-{i}")).label(archive::FORMATS[i].0).h(32.0).px(13.0).center().radius(9.0).fill(if on { l.accent } else { l.field }).on_press(Act::Format(i)).child(text(archive::FORMATS[i].0, l.size, if on { l.accent_text } else { l.text }));
                if on { e } else { e.hover(l.hover) }
            }));
            let mut v = vec![field(name, 0, tr("Name", "名称")), chips, para(archive::FORMATS[*format].1.get().into())];
            if archive::FORMATS[*format].2 { v.push(field(password, 1, tr("Password (optional)", "密码（可选）"))); }
            (match one(paths) { Some(p) => trf!("Compress “{p}”{}", "把“{p}”打成压缩包{}", away(paths)), None => trf!("Compress {} items{}", "把选中的 {} 项打成压缩包{}", paths.len(), away(paths)) }, v, ok(tr("Create", "创建")))
        }
        Dialog::Actions => {
            let n = s.custom.len();
            let body = if n == 0 { col().w_full().h(140.0).center().radius(10.0).fill(a(l.text, 0.04)).child(l.s(tr("No custom actions", "无自定义动作"))) } else { list("actions", (high - 146.0).clamp(96.0, 360.0)).gap(2.0).children(s.custom.iter().enumerate().map(|(i, x)| {
                row().key(format!("action-{i}")).label(x.name.clone()).w_full().h(46.0).pl(10.0).pr(4.0).gap(4.0).center_y().radius(8.0).hover(l.hover).on_press(Act::Action(Some(i)))
                    .child(col().grow(1.0).child(l.t(x.name.clone()).w_full().cut(Cut::End)).child(l.s(x.command.clone()).w_full().cut(Cut::End)))
                    .child(button(s, l, format!("up-{i}"), "go-up-symbolic", tr("Move up", "上移"), i > 0, Act::MoveAction(i, i.saturating_sub(1))))
                    .child(button(s, l, format!("down-{i}"), "go-down-symbolic", tr("Move down", "下移"), i + 1 < n, Act::MoveAction(i, i + 1)))
                    .child(button(s, l, format!("remove-{i}"), "edit-delete-symbolic", tr("Delete", "删除"), true, Act::RemoveAction(i)))
            })) };
            left = row().grow(1.0).child(lit(0, push("add", tr("Add", "添加"), false, Act::Action(None))));
            (tr("Custom actions", "自定义动作").into(), vec![body], vec![push("cancel", tr("Close", "关闭"), false, Act::Cancel)])
        }
        Dialog::EditAction { at, action, fields, error } => {
            let hints = [(tr("Name", "名称"), ""), (tr("Command", "命令"), "gimp %F"), (tr("File names", "文件名"), "*.jpg;*.png"), (tr("Count", "数量"), tr("Any, or 2-5", "不限，或 2-5")), (tr("Submenu", "子菜单"), tr("None", "无"))];
            let w = names(s, 52.0, &hints.map(|h| h.0));
            let mut v: Vec<El> = (0..5).map(|i| row().w_full().gap(10.0).center_y().child(text(hints[i].0, l.size, l.dim).w(w)).child(field(&fields[i], i, hints[i].1).grow(1.0))).collect();
            // One line, lined up with the fields. Capitals stand for every selected file.
            v.insert(2, row().w_full().pl(w + 10.0).child(l.s(tr("%f file  %d folder  %n name  %u URL  capital: all", "%f 文件   %d 文件夹   %n 文件名   %u 网址   大写为全部")).grow(1.0).cut(Cut::Wrap(2))));
            v.push(text(tr("Applies to", "适用类型"), l.size, l.dim));
            for r in [0..3, 3..6] { v.push(row().w_full().children(r.map(|i| check(s, l, format!("type-{i}"), custom::TYPES[i].1.get(), action.types[i], Act::Type(i)).w(138.0)))); }
            if !error.is_empty() { v.push(text(*error, l.size, red)); }
            (if at.is_some() { tr("Edit action", "编辑动作") } else { tr("Add action", "添加动作") }.into(), v, ok(tr("Save", "保存")))
        }
        Dialog::EmptyTrash => (tr("Empty Trash?", "清空回收站？").into(), vec![para(if s.tab().loc == Loc::Trash { count!(s.trash_count(), "{} item. Deleted items can't be restored", "{} items. Deleted items can't be restored", "{} 项，删除后无法恢复", s.trash_count()) } else { tr("Deleted items can't be restored", "删除后无法恢复").into() })], vec![cancel(), danger(tr("Empty", "清空"))]),
        Dialog::Conflict { sources, dir, names, .. } => {
            // Named only when it isn't the one on screen.
            let away = (s.dir().as_ref() != Some(dir)).then(|| Loc::Dir(dir.clone()).title());
            let (title, mut body) = if let [n] = &names[..] { (away.map_or_else(|| trf!("“{n}” already exists", "“{n}”已存在"), |d| trf!("“{n}” already exists in “{d}”", "“{d}”里已有“{n}”")), vec![]) } else {
                let more = if names.len() > 5 { trf!("\n{} more", "\n还有 {} 项", names.len() - 5) } else { String::new() };
                (away.map_or_else(|| trf!("{} items already exist", "{} 项已存在", names.len()), |d| trf!("{} items already exist in “{d}”", "“{d}”里已有 {} 项", names.len())), vec![para(format!("{}{more}", names.iter().take(5).cloned().collect::<Vec<_>>().join("\n")))])
            };
            body.push(para(tr("Replace: the existing items are moved to Trash\nKeep both: a number is added to the name", "替换：原有的移到回收站\n都保留：自动加编号").into()));
            let mut b = vec![cancel()];
            if sources.len() > 1 { b.push(push("skip", tr("Skip", "跳过"), false, Act::Pick(Conflict::Skip))); }
            b.extend([push("both", tr("Keep both", "都保留"), false, Act::Pick(Conflict::KeepBoth)), push("replace", tr("Replace", "替换"), false, Act::Pick(Conflict::Replace))]);
            (title, body, b)
        }
        Dialog::Login { uri, user, password, wrong, .. } => (tr("Sign in", "需要登录").into(), vec![para(if *wrong { trf!("Wrong user name or password: {uri}", "用户名或密码错误：{uri}") } else { uri.clone() }), field(user, 0, tr("User name", "用户名")), field(password, 1, tr("Password", "密码"))], ok(tr("Connect", "连接"))),
        Dialog::OpenWith { mime, filter, default, .. } => {
            let q = filter.text.to_lowercase();
            // Half a row at the end shows there's more.
            let found: Vec<_> = s.apps.iter().enumerate().filter(|(_, a)| (a.id != bowu_core::opening::OWN || *mime == "inode/directory") && (a.name.to_lowercase().contains(&q) || a.id.to_lowercase().contains(&q))).collect();
            // Finding icons and measuring names takes a while for all of them, so only rows in sight get theirs.
            let tall = (high - 198.0).clamp(95.0, 323.0);
            let top = s.ui.scrolls.get("apps").copied().unwrap_or(0.0).clamp(0.0, (found.len() as f32 * 38.0 - tall).max(0.0));
            let rows: Vec<El> = found.into_iter().enumerate().map(|(n, (i, x))| {
                let e = row().key(format!("app-{i}")).label(x.name.clone()).h(38.0).w_full().px(10.0).gap(10.0).center_y().radius(8.0).hover(l.hover).on_press(Act::App(i));
                let y = n as f32 * 38.0 - top;
                if y > -38.0 && y < tall { e.child(app_icon(s, l, &x.icon)).child(l.t(x.name.clone()).grow(1.0).cut(Cut::End)) } else { e }
            }).collect();
            let v = if rows.is_empty() { col().w_full().h(tall).center().child(l.s(tr("Not found", "没有找到"))) } else { list("apps", tall).h(tall).children(rows) };
            left = check(s, l, "default".into(), &{ let (d, wide) = (describe(mime), |c: char| !c.is_ascii()); let (a, b) = (if d.starts_with(wide) { "" } else { " " }, if d.ends_with(wide) { "" } else { " " }); trf!("Set as default for “{d}”", "设为{a}{d}{b}的默认程序") }, *default, Act::Default).grow(1.0);
            (tr("Choose application", "选择程序").into(), vec![field(filter, 0, tr("Search applications", "搜索程序")), v], vec![cancel()])
        }
        Dialog::Properties { entries, size, free, of, trash, .. } => {
            let wide = names(s, 84.0, &[tr("Free space", "可用空间"), tr("Permissions", "权限")]);
            let line = |k: &str, v: String| row().w_full().gap(12.0).child(text(k, l.size, l.dim).w(wide)).child(l.t(v).grow(1.0).cut(Cut::Wrap(6)));
            let total = size.map_or(tr("Calculating…", "正在计算…").into(), |(b, n)| if n > 1 { trf!("{}, {n} items", "{}，共 {n} 项", qingqi::human_size(b)) } else { count!(b, "{} ({b} byte)", "{} ({b} bytes)", "{}（{b} 字节）", qingqi::human_size(b)) });
            let mut v = vec![];
            if let [e] = &entries[..] {
                v.push(row().w_full().center_x().child(file_picture(s, e, 64.0, false, Turn::Now)));
                v.extend([line(tr("Name", "名称"), e.name.clone()), line(tr("Type", "类型"), if e.is_dir { tr("Folder", "文件夹").into() } else { trf!("{} ({})", "{}（{}）", describe(e.mime), e.mime) }), line(tr("Location", "位置"), e.path.parent().unwrap_or(&e.path).display().to_string())]);
                if e.is_link { v.push(line(tr("Link to", "链接到"), of.1.clone())); }
                v.push(line(tr("Size", "大小"), total));
                if let Some(n) = free { v.push(line(tr("Free space", "可用空间"), n.map_or(String::new(), |(n, of)| [Some(n), of].into_iter().flatten().map(qingqi::human_size).collect::<Vec<_>>().join(" / ")))); }
                v.extend([line(tr("Modified", "修改时间"), when(e)), line(tr("Owner", "所有者"), of.0.clone()), line(tr("Permissions", "权限"), mode(e.mode))]);
                if !trash {
                    v.push(el().h(1.0).w_full().fill(l.rule(0.6)));
                    for (who, shift) in [(tr("Owner", "所有者"), 6), (tr("Group", "群组"), 3), (tr("Others", "其他人"), 0)] {
                        let now = [0, 4, 6].iter().position(|b| e.mode >> shift & 6 == *b);
                        let r = row().h(32.0).padding(3.0).gap(2.0).radius(10.0).fill(l.field).children([tr("No access", "不能访问"), tr("Read only", "只读"), tr("Read/write", "可读写")].into_iter().enumerate().map(|(i, t)| {
                            let on = now == Some(i);
                            let e = row().key(format!("mode-{shift}-{i}")).label(trf!("{who}: {t}", "{who}：{t}")).w(88.0).h_full().center().radius(7.0).fill(if on { l.selected } else { NONE }).on_press(Act::Mode(shift, i)).child(text(t, l.small, if on { l.text } else { l.dim }));
                            if on { e } else { e.hover(l.hover) }
                        }));
                        v.push(row().w_full().gap(12.0).center_y().child(text(who, l.size, l.dim).w(wide)).child(r));
                    }
                    if !e.is_dir { v.push(row().w_full().pl(wide + 12.0).child(check(s, l, "exec".into(), tr("Can be run as a program", "可作为程序运行"), e.mode & 0o111 != 0, Act::Exec))); }
                }
            } else { v.extend([line(tr("Selected", "选中"), count!(entries.len(), "{} item{}", "{} items{}", "{} 项{}", entries.len(), away(&entries.iter().map(|e| e.path.clone()).collect::<Vec<_>>()))), line(tr("Size", "大小"), total)]); }
            (tr("Properties", "属性").into(), v, vec![push("ok", tr("Close", "关闭"), true, Act::Cancel)])
        }
        Dialog::Shortcuts => {
            let cap = |k: &str| row().h(24.0).px(7.0).center().radius(6.0).fill(l.field).border(l.rule(0.7)).child(text(k, l.small * 0.92, l.text));
            let keys = |parts: &[&str]| row().gap(4.0).center_y().children(parts.iter().map(|k| cap(k)));
            let item = |desc: &str, parts: &[&str]| row().w_full().h(28.0).gap(10.0).center_y()
                .child(text(desc, l.small, a(l.text, 0.88)).grow(1.0).cut(Cut::End))
                .child(keys(parts));
            let group = |title: &str, rows: Vec<El>| col().w_full()
                .child(row().w_full().pb(6.0).child(l.t(title).bold()))
                .children(rows);

            let left_col = col().grow(1.0).gap(16.0)
                .child(group(tr("View and navigation", "视图与导航"), vec![
                    item(tr("Icon / list / column view", "图标 / 列表 / 分栏视图"), &["Ctrl", "1/2/3"]),
                    item(tr("Preview pane", "预览侧栏"), &["Alt", "P"]),
                    item(tr("Show hidden files", "显示隐藏文件"), &["Ctrl", "H"]),
                    item(tr("Zoom in / out / reset", "放大 / 缩小 / 重置"), &["Ctrl", "+/-/0"]),
                    item(tr("Back / forward", "后退 / 前进"), &["Alt", "←/→"]),
                    item(tr("Parent folder", "上一级"), &["Backspace"]),
                    item(tr("Home", "主文件夹"), &["Alt", "Home"]),
                    item(tr("Location / search", "路径栏 / 搜索"), &["Ctrl", "L/F"]),
                    item(tr("Refresh", "刷新"), &["F5"]),
                    item(tr("Keyboard shortcuts", "快捷键"), &["F1"]),
                ]))
                .child(group(tr("Tabs and windows", "标签页与窗口"), vec![
                    item(tr("New tab", "新建标签页"), &["Ctrl", "T"]),
                    item(tr("Close tab", "关闭标签页"), &["Ctrl", "W"]),
                    item(tr("Switch tabs", "切换标签页"), &["Ctrl", "PgUp/Dn"]),
                    item(tr("New window", "新建窗口"), &["Ctrl", "N"]),
                    item(tr("Add to sidebar", "添加到侧栏"), &["Ctrl", "D"]),
                    item(tr("Open menu", "打开菜单"), &["Shift", "F10"]),
                    item(tr("Quit", "退出"), &["Ctrl", "Q"]),
                ]));

            let right_col = col().grow(1.0).gap(16.0)
                .child(group(tr("Files and editing", "文件与编辑"), vec![
                    item(tr("Open", "打开"), &["Enter"]),
                    item(tr("Select all", "全选"), &["Ctrl", "A"]),
                    item(tr("Invert selection", "反选"), &["Ctrl", "Shift", "I"]),
                    item(tr("Select by name", "按名称选择"), &["Ctrl", "S"]),
                    item(tr("Copy / cut / paste", "复制 / 剪切 / 粘贴"), &["Ctrl", "C/X/V"]),
                    item(tr("Paste as link", "粘贴为链接"), &["Ctrl", "Shift", "V"]),
                    item(tr("Paste as image", "粘贴为图片"), &["Ctrl", "Alt", "V"]),
                    item(tr("New folder", "新建文件夹"), &["Ctrl", "Shift", "N"]),
                    item(tr("Rename", "重命名"), &["F2"]),
                    item(tr("Move to Trash", "移到回收站"), &["Del"]),
                    item(tr("Delete permanently", "永久删除"), &["Shift", "Del"]),
                    item(tr("Undo", "撤销"), &["Ctrl", "Z"]),
                    item(tr("Redo", "重做"), &["Ctrl", "Shift", "Z"]),
                    item(tr("Properties", "属性"), &["Alt", "Enter"]),
                    item(tr("Open terminal here", "在此处打开终端"), &["Alt", "T"]),
                    item(tr("Dialogs: OK / Cancel", "对话框：确定 / 取消"), &["y/n"]),
                ]))
                .child(group(tr("Quick preview", "快速预览"), vec![
                    item(tr("Open / close", "打开 / 关闭"), &[tr("Space", "空格")]),
                    item(tr("Pause", "暂停"), &["P"]),
                    item(tr("Mute", "静音"), &["M"]),
                    item(tr("Volume", "音量"), &["Ctrl", "↑/↓"]),
                    item(tr("Skip back / forward", "快退 / 快进"), &["Ctrl", "←/→"]),
                ]));

            let grid = row().w_full().gap(28.0)
                .child(left_col)
                .child(el().w(1.0).h_full().fill(l.rule(0.45)))
                .child(right_col);
            let half = |rows: &[(&str, &[&str])]| col().grow(1.0).children(rows.iter().map(|(d, k)| item(d, k)));
            let grid = col().w_full().gap(16.0).child(grid).child(el().h(1.0).w_full().fill(l.rule(0.45)))
                .child(col().w_full().child(row().w_full().pb(6.0).gap(10.0).center_y().child(l.t(tr("Column view", "分栏视图")).bold()))
                    .child(row().w_full().gap(28.0).child(half(&[
                        (tr("Move down / up", "下移 / 上移"), &["j", "k"]), (tr("Parent folder / enter folder", "上一级 / 进入文件夹"), &["h", "l"]), (tr("Open", "打开"), &["o"]), (tr("Go to start / end", "到开头 / 到末尾"), &["g g", "G"]), (tr("Scroll preview", "滚动预览"), &["J", "K"]),
                        (tr("Quick preview", "快速预览"), &["Tab"]), (tr("Select and move down", "选中并下移"), &[tr("Space", "空格")]), (tr("Visual mode", "可视模式"), &["v"]), (tr("Clear selection", "取消选中"), &["Esc"]),
                    ])).child(el().w(1.0)).child(half(&[
                        (tr("Copy / cut / paste", "复制 / 剪切 / 粘贴"), &["y", "x", "p"]), (tr("Move to Trash", "移到回收站"), &["d"]), (tr("Delete permanently", "永久删除"), &["D"]), (tr("Undo", "撤销"), &["u"]), (tr("New file (folder with / at end)", "新建文件（以 / 结尾为文件夹）"), &["a"]), (tr("Rename", "重命名"), &["r"]),
                        (tr("Find", "查找"), &["/"]), (tr("Next / previous result", "下一个 / 上一个结果"), &["n", "N"]), (tr("Show hidden files", "显示隐藏文件"), &["."]),
                    ]))));
            // All of it, as far as the window has room beside the title and the button.
            let sc = list("shortcuts", (s.ui.area[1] + s.ui.area[3] + foot(s, room) - 160.0).clamp(100.0, 560.0)).child(grid);
            (tr("Keyboard shortcuts", "快捷键").into(), vec![sc], vec![push("ok", tr("Close", "关闭"), true, Act::Cancel)])
        }
        Dialog::About => {
            let icon = picture(s.icon(&["bowu", "system-file-manager", "folder"], 64.0), 64.0, [255; 4]);
            let v = vec![
                col().w_full().py(6.0).gap(8.0).center_x()
                    .child(icon)
                    .child(text(tr("bowu", "博物"), l.size * 1.2, l.text).bold())
                    .child(row().px(10.0).py(2.0).radius(999.0).fill(l.field).child(l.s(format!("v{}", crate::cli::VERSION))))
                    .child(text(tr("A fast, native file manager written in Rust", "由 Rust 原生编写的极速文件管理器"), l.size, a(l.text, 0.78)).text_center().pt(4.0)),
            ];
            left = row().grow(1.0).child(
                lit(0, row().key("about-github").label("GitHub").h(36.0).px(14.0).gap(6.0).center().radius(10.0).fill(l.field).hover(l.hover).on_press(Act::OpenUrl(REPO))
                    .child(glyph(s, "github-symbolic", 15.0, l.text))
                    .child(text("GitHub", l.size, l.text)))
            );
            (tr("About bowu", "关于博物").into(), v, vec![push("ok", tr("Close", "关闭"), true, Act::Cancel)])
        }
    };
    let dw: f32 = match d { Dialog::Shortcuts => 680.0, Dialog::About => 360.0, _ => 460.0 };
    let mut buttons = buttons;
    if at.is_some() {
        // The first one may be at the left.
        let (n, all) = (buttons.len(), answers(d).len());
        buttons = buttons.into_iter().enumerate().map(|(i, e)| lit(i + all - n, e)).collect();
    }
    let (dw, k, none) = (dw.min(room - 16.0), s.scale.get(), body.is_empty());
    let (head, foot) = (l.t(title.clone()).bold().cut(Cut::Wrap(3)), row().w_full().gap(8.0).center_y().child(left).children(buttons));
    // In a low window what's between the title and the buttons scrolls.
    let mut body = col().key(BODY).w_full().gap(14.0).children(body);
    let most = (high - 16.0 - 44.0 - 28.0 - head.high(p, k, dw - 44.0) - foot.high(p, k, dw - 44.0)).max(40.0);
    if body.high(p, k, dw - 44.0) > most { body = body.max_h(most).scroll(s.ui.scrolls.get(BODY).copied().unwrap_or(0.0)); }
    col().key("dialog").label(title).w(dw).padding(22.0).gap(if none { 20.0 } else { 14.0 }).radius(16.0).fill(l.menu).border(l.border).shadow(40.0).on_press(Act::Nothing)
        .child(head).children((!none).then_some(body)).child(foot)
}

fn mode(m: u32) -> String {
    let s: String = (0..9).map(|i| if m >> (8 - i) & 1 == 1 { ['r', 'w', 'x'][i % 3] } else { '-' }).collect();
    trf!("{s} ({:03o})", "{s}（{:03o}）", m & 0o777)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_go_round_in_a_menu() {
        let item = |on| Item::Do { label: String::new(), icon: String::new(), hint: "", cmd: menu::Cmd::Rename, on };
        let sub = Item::Sub { label: String::new(), icon: String::new(), items: vec![item(false), item(true)] };
        let mut m = Menu::new([0.0; 4], qingqi::window::Side::Below, vec![item(false), item(true), Item::Line, item(false), sub]);
        assert_eq!([(None, 1), (Some(1), 1), (Some(4), 1), (Some(1), -1), (None, -1)].map(|(from, by)| m.next(true, from, by)), [Some(1), Some(4), Some(1), Some(4), Some(4)]);
        assert_eq!(m.next(false, None, 1), None);
        // A greyed out one does nothing, whatever pressed it.
        assert_eq!([0, 1, 2, 4, 9].map(|i| m.choice(true, i).is_some()), [false, true, false, false, false]);
        m.sub = Some(4);
        assert_eq!([0, 1].map(|i| m.choice(false, i).is_some()), [false, true]);
        assert_eq!((m.next(false, None, 1), m.next(false, Some(1), 1)), (Some(1), Some(1)));
        m.items = vec![item(false), Item::Line];
        assert_eq!((m.next(true, None, 1), m.next(true, None, -1)), (None, None));
    }

    #[test]
    fn what_is_lit_follows_the_corners() {
        assert_eq!([0.0, 6.0, 12.0, 16.0, 32.0].map(inner), [0.0, 3.0, 6.0, 10.0, 16.0]);
    }

    #[test]
    fn jobs_count_by_what_there_is_to_do() {
        let (mut s, _) = crate::state::tests::app("weighed", "a");
        assert!(together(&s.jobs).is_none());
        s.start_for_test(&[("复制", 90, 900), ("移动", 10, 100), ("正在卸载", 0, 0)]);
        assert_eq!(together(&s.jobs), Some(0.1));
        s.start_for_test(&[("正在转换", 1000, 2000)]);
        assert!((together(&s.jobs).unwrap() - (100.0 + 250.0) / 1500.0).abs() < 1e-5);
        s.jobs.truncate(3);
        s.jobs.drain(..2);
        assert_eq!((together(&s.jobs), says(&s.jobs[0], 0)), (None, String::new()));
        s.start_for_test(&[("移动", 100, 100)]);
        let j = &s.jobs[1];
        assert_eq!(says(j, 0), "99%");
        j.progress.to_look.store(50, Relaxed); j.progress.looked.store(20, Relaxed);
        assert_eq!((says(j, 0).as_str(), done(j)), ("正在核对 40%", Some(1.0)));
    }

    #[test]
    fn english_has_its_plurals() {
        if !qingqi::lang::in_english("view::tests::english_has_its_plurals") { return; }
        let (mut s, _) = crate::state::tests::app("english", "one/x one/in/y two/a two/b two/c/z two/d/z");
        let d = s.dir().unwrap();
        let mut at = |n: &str| { s.go(Loc::Dir(d.join(n))); crate::state::tests::wait(&mut s); status_text(&s).split(',').next().unwrap().to_owned() };
        assert_eq!(["one", "two"].map(&mut at), ["1 folder  |  1 file", "2 folders  |  2 files"]);
        assert_eq!([5, 60, 3600, 3720].map(time_left), ["5 s", "1 min", "1 h", "1 h 2 min"]);
        let of = |v: &[&str]| crate::state::brief(v.iter().map(|s| s.to_string()).collect());
        assert_eq!(of(&["/a: No", "b"]), "/a: No\nb");
        assert_eq!(of(&["/a: No", "/b: No", "/c: No", "/d: No"]), "/a and 3 more: No");
    }

    #[test]
    fn the_status_is_about_the_folder() {
        for (n, view) in [View::Icons, View::Columns].into_iter().enumerate() {
            let (mut s, _) = crate::state::tests::app(&format!("status-{n}"), "full/in/x full/a full/b");
            s.prefs.view = view;
            let says = |s: &App| if s.columns() { columns::status(s) } else { status_text(s) };
            let d = s.dir().unwrap();
            let mut at = |n: &str| { s.go(Loc::Dir(d.join(n))); crate::state::tests::wait(&mut s); says(&s) };
            std::fs::create_dir(d.join("empty")).unwrap();
            assert_eq!(at("empty"), "");
            let size = qingqi::human_size(["a", "b"].map(|n| d.join("full").join(n).metadata().unwrap().len()).iter().sum());
            assert_eq!(at("full"), format!("1 个文件夹  |  2 个文件：{size}{}", if view == View::Columns { "  |  1/3" } else { "" }));
        }
    }

    #[test]
    fn one_magnifier() {
        let (mut s, _) = crate::state::tests::app("magnifier", "a");
        let l = look(&s);
        let has = |s: &mut App, w: f32| {
            s.ui.find.put(shows_search(s, w) as u8 as f32);
            let t = toolbar(s, &l, w);
            fn count(e: &El, k: &str) -> usize { (e.key == k) as usize + e.kids.iter().map(|e| count(e, k)).sum::<usize>() }
            ["Path", "Search", "find"].map(|k| count(&t, k))
        };
        assert_eq!([has(&mut s, 900.0), has(&mut s, 480.0)], [[1, 0, 1]; 2]);
        crate::keys::start_search(&mut s);
        assert_eq!([has(&mut s, 900.0), has(&mut s, 480.0)], [[1, 1, 1], [0, 1, 1]]);
        // The path can still be typed in a narrow window.
        s.path.focused = true;
        assert_eq!([has(&mut s, 900.0), has(&mut s, 480.0)], [[1, 1, 1], [1, 0, 1]]);
    }

    #[test]
    fn the_windows_own_buttons_take_from_the_path() {
        let (mut s, _) = crate::state::tests::app("own-buttons", "a");
        s.path = TextEdit::new("/a");
        let (l, mut p) = (look(&s), Painter::new("sans-serif"));
        let mut see = |s: &App, w: f32| {
            let mut t = top(s, &l, w);
            t.layout(&mut p, 1.0, [0.0, 0.0, w, 54.0]);
            let at = ["menu", "Path", "find", "preview-side", "bar-minimize", "bar-close"].map(|k| t.find(&|e| e.key == k).map_or([0.0; 4], |e| e.rect));
            let grip = [(4.0, 5.0), (w - 4.0, 50.0), (at[1][0] + 5.0, 27.0), (at[0][0] + 5.0, 27.0), (at[3][0] + 5.0, 27.0), (at[1][0] - 20.0, 27.0), (at[1][0] + at[1][2] - 3.0, 27.0)].map(|(x, y)| t.grip_at(x, y, &crate::input::is_ground));
            (at, grip)
        };
        use qingqi::el::Grip::*;
        // Without any there's nothing to hold either.
        assert_eq!(see(&s, 900.0).1, [No; 7]);
        let all = |s: &str| qingqi::bar::Bar::like(s);
        for chooses in [false, true] {
            if chooses { s.choose = Some(crate::choose::Choose::new(crate::request::Request::default())); }
            for (layout, w) in [("close,minimize:", 1000.0), (":minimize,maximize,close", 1000.0), (":minimize,maximize,close", 480.0), (":minimize,maximize,close", 552.0), (":minimize,maximize,close", 553.0)] {
                s.ui.frame = Some(all(layout));
                for open in [false, true] {
                    s.tab_mut().search = open.then(TextEdit::default);
                    s.ui.find.put(open as u8 as f32);
                    let ([menu, path, find, side, min, close], grip) = see(&s, w);
                    let right = if layout.starts_with(':') { min[0] } else { w };
                    assert!(menu[0] >= 8.0 && (find[2], side[2], min[2], close[2]) == (28.0, 34.0, 32.0, 32.0) && find[0] + 28.0 < side[0] && side[0] + 34.0 <= right - 8.0, "{layout} {w} {open}: {find:?} {side:?} {min:?}");
                    if !open { assert!(path[2] > 60.0, "{path:?}"); assert_eq!(grip[..6], [Free, Free, No, No, No, Lent]); if w == 1000.0 { assert_eq!(grip[6], Lent); } }
                }
            }
        }
    }

    #[test]
    fn a_dialog_keeps_its_buttons_in_a_low_window() {
        let (s, d) = crate::state::tests::app("low", "a");
        let (l, mut p) = (look(&s), Painter::new("sans-serif"));
        fn at<'a>(e: &'a El, k: &str) -> Option<&'a El> { if e.key == k { Some(e) } else { e.kids.iter().find_map(|e| at(e, k)) } }
        let mut see = |s: &App, d: &Dialog, h: f32| { let mut e = dialog(s, &l, &mut p, d, 600.0, h); let high = e.high(&mut p, 1.0, 460.0); e.layout(&mut p, 1.0, [0.0, 0.0, 460.0, high]); let ok = at(&e, "ok").or(at(&e, "cancel")).unwrap().rect; (high, ok[1] + ok[3] <= high && ok[3] == 36.0, at(&e, BODY).unwrap().scroll) };
        s.scale.set(1.0);
        let e = Entry::read(d.join("a")).unwrap();
        let v = [Dialog::Properties { entries: vec![e], size: None, free: None, of: Default::default(), trash: false, stop: Default::default() }, Dialog::EditAction { at: None, action: Default::default(), fields: Default::default(), error: "" }, Dialog::Shortcuts];
        for d in &v {
            let (high, ..) = see(&s, d, 2000.0);
            for h in [2000.0, high + 16.0, high, 320.0] {
                let (now, whole, scrolls) = see(&s, d, h);
                assert!(whole && now <= h - 15.9, "{h}: {now}");
                // Only as low as it has to be.
                if h >= high + 16.0 { assert!(now == high && scrolls.is_none()); }
            }
        }
    }

    #[test]
    fn the_search_comes_out_of_the_path() {
        let (mut s, _) = crate::state::tests::app("comes-out", "a");
        let (l, mut p) = (look(&s), Painter::new("sans-serif"));
        fn at(e: &El, k: &str) -> Option<[f32; 4]> { if e.key == k { Some(e.rect) } else { e.kids.iter().find_map(|e| at(e, k)) } }
        let mut see = |s: &App, w: f32| {
            let mut t = toolbar(s, &l, w);
            t.layout(&mut p, 1.0, [0.0, 0.0, w, 54.0]);
            ["Path", "Search", "find"].map(|k| at(&t, k))
        };
        for w in [900.0, 480.0] {
            s.ui.find.put(0.0);
            s.tab_mut().search = None;
            let shut = see(&s, w);
            crate::keys::start_search(&mut s);
            s.ui.said = TextEdit::new("abc");
            for part in [0.001, 0.2, 0.5, 0.9, 0.999, 1.0] {
                s.ui.find.put(part);
                let come = see(&s, w);
                let q = s.tab_mut().search.take();
                // It goes the way it came, and the sign stays where it is.
                assert_eq!(see(&s, w), come);
                s.tab_mut().search = q;
                assert!(come[2].unwrap().iter().zip(shut[2].unwrap()).all(|(a, b)| (a - b).abs() < 0.01), "{w} {part}");
                let (path, find) = (come[0], come[1].unwrap());
                if part < 0.01 { assert!(find[2] < 1.0 && (path.unwrap()[2] - shut[0].unwrap()[2]).abs() < 1.0, "{come:?} {shut:?}"); }
                assert!(path.is_none_or(|r| r[2] < 1.0 || r[0] + r[2] <= find[0] + 1.0), "{come:?}");
                // The seam between them never passes under the sign.
                assert!(find[0] + find[2] <= come[2].unwrap()[0] && path.is_none_or(|r| r[2] < 1.0 || r[0] + r[2] <= come[2].unwrap()[0]), "{come:?}");
                assert_eq!(path.is_none(), w < 500.0 && part == 1.0);
            }
        }
    }

    #[test]
    fn the_name_keeps_room_beside_the_buttons() {
        // The menu gives way first, then the name gets a row of its own.
        assert_eq!([600.0, 400.0, 260.0, 240.0].map(|w| share(w, true, true)), [(false, 190.0, 402.0), (false, 132.0, 260.0), (false, 96.0, 156.0), (true, 240.0, 0.0)]);
        assert_eq!((share(120.0, false, true), share(120.0, false, false)), ((false, 96.0, 16.0), (false, 0.0, 120.0)));
    }
}
