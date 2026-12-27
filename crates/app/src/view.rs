//! What the window looks like.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;

use bowu_core::list::{Entry, SortBy};
use bowu_core::mime::describe;
use bowu_core::ops::Conflict;
use bowu_core::places::{Place, Target};
use bowu_core::theme::Rgba;
use bowu_core::{actions, archive, custom};
use bowu_ui::edit::TextEdit;
use bowu_ui::el::{Color, Cut, col, el, field, fit, picture, row, text};
use bowu_ui::font::Style;
use bowu_ui::paint::{Painter, Pixels};

use crate::columns;
use crate::input::{Act, Field, Strip};
use crate::menu::{self, Item, Menu};
use crate::prefs::{View, ZOOM};
use crate::preview;
use crate::choose::Choose;
use crate::request::{Filter, Rule};
use crate::state::{App, Dialog, Job, Loc, REPO, Turn, answers};

pub type El = bowu_ui::el::El<Act>;

const SIDE: f32 = 188.0;
pub const PAD: f32 = 8.0;
const LIST_ROW: f32 = 30.0;
const NONE: Color = [0; 4];

fn c(v: Rgba) -> Color { v.map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8) }
pub fn a(c: Color, k: f32) -> Color { [c[0], c[1], c[2], (c[3] as f32 * k).round() as u8] }

/// The user's GTK look, ready to draw with.
#[derive(Clone, Copy)]
pub struct Look { pub chrome: Color, pub view: Color, pub text: Color, pub dim: Color, pub accent: Color, accent_text: Color, menu: Color, pub border: Color, pub selected: Color, pub hover: Color, pub field: Color, pub size: f32, pub small: f32 }

pub fn look(s: &App) -> Look {
    let t = &s.theme;
    let (text, accent) = (c(t.text), c(t.accent));
    Look { chrome: c(t.chrome), view: c(t.view), text, dim: a(text, 0.6), accent, accent_text: c(t.accent_text), menu: c(t.menu), border: c(t.border), selected: c(t.selected), hover: a(text, 0.07), field: a(text, 0.1), size: t.font_size, small: t.font_size * 0.9 }
}
impl Look {
    pub fn t(&self, s: impl Into<String>) -> El { text(s, self.size, self.text) }
    pub fn s(&self, s: impl Into<String>) -> El { text(s, self.small, self.dim) }
}

/// Symbolic icons take the text's colour; an app's own icon keeps its colours.
fn glyph(s: &App, name: &str, size: f32, tint: Color) -> El {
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
    let s = &*s;
    let main = row().w_full().grow(1.0).child(sidebar(s, &l)).child(col().grow(1.0).h_full().child(tabs(s, &l)).child(row().w_full().grow(1.0).child(files(s, &l).grow(1.0).h_full()).children(pane(s, &l))).child(match &s.choose { Some(c) => footer(s, &l, c), None => status(s, &l) }));
    let mut root = col().w_full().h_full().fill(l.chrome).child(toolbar(s, &l)).child(main);
    let f = &s.ui.fades;
    root = root.children(f.jobs.old());
    if s.jobs_open && !s.jobs.is_empty() { root = root.child(jobs(s, &l).shown(f.jobs.shown())); }
    root = root.children(f.menu.old()).children(f.sub.old());
    if let Some(m) = &s.menu { root = root.child(menu_layer(s, &l, m, w, h, (f.menu.shown(), f.sub.shown()))); }
    let whole = || col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    let veil = if s.dialog.is_some() { f.veil.shown().max(f.veil.left()) } else { f.veil.left() };
    if veil > 0.0 { root = root.child(whole().key("veil").fill([0, 0, 0, (89.0 * veil) as u8])); }
    if let Some(e) = f.dialog.old() { root = root.child(whole().center().child(e)); }
    if let Some(d) = &s.dialog { root = root.child(whole().key("scrim").center().on_press(Act::Cancel).child(dialog(s, &l, d, w).shown(f.dialog.shown()))); }
    root
}

pub fn input(l: &Look, e: &TextEdit, at: Field, hint: &str) -> El { field(e, hint, l.size, l.text, l.dim, a(l.accent, 0.35)).key(format!("{at:?}")).label(hint).grow(1.0).on_press(Act::Field(at)) }

fn toolbar(s: &App, l: &Look) -> El {
    let t = s.tab();
    let up = matches!(&t.loc, Loc::Dir(p) if p.parent().is_some());
    let path = row().h(38.0).grow(1.0).px(12.0).gap(8.0).center_y().radius(12.0).fill(l.field)
        .child(if let Loc::Dir(p) = &t.loc {
            // The folder's own icon in colour, as in Thunar.
            let own = s.special.iter().find(|d| d.0 == *p).map(|d| d.1);
            picture(s.icon(&own.into_iter().chain(["folder"]).collect::<Vec<_>>(), 16.0), 16.0, l.text)
        } else { glyph(s, match &t.loc { Loc::Trash => "user-trash-symbolic", Loc::Recent => "document-open-recent-symbolic", _ => "network-workgroup-symbolic" }, 16.0, l.accent) })
        .child(input(l, &s.path, Field::Path, "位置"));
    let mut bar = row().h(54.0).w_full().px(8.0).gap(2.0).center_y()
        .child(button(s, l, "menu", "view-more-symbolic", "菜单", true, Act::MainMenu))
        .child(button(s, l, "back", "go-previous-symbolic", "后退", !t.back.is_empty(), Act::Back))
        .child(button(s, l, "forward", "go-next-symbolic", "前进", !t.forward.is_empty(), Act::Forward))
        .child(button(s, l, "up", "go-up-symbolic", "上一级", up, Act::Up))
        .child(button(s, l, "home", "go-home-symbolic", "主目录", true, Act::Home))
        .child(el().w(4.0)).child(path);
    if let Some(q) = &t.search { bar = bar.child(el().w(4.0)).child(row().h(38.0).w(240.0).px(12.0).center_y().radius(12.0).fill(l.field).child(input(l, q, Field::Search, "在这个文件夹里搜索"))); }
    bar = bar.child(button(s, l, "find", "edit-find-symbolic", "搜索", true, Act::Find));
    if s.choose.is_some() { bar = bar.child(button(s, l, "view", menu::view_icon(s.prefs.view), "视图", true, Act::View)).child(button(s, l, "new-dir", "folder-new-symbolic", "新建文件夹", s.dir().is_some(), Act::NewDir)); }
    // Greyed out where it can't be, but still lit if it comes back later.
    let can = s.prefs.view != View::Columns && s.ui.roomy;
    let e = row().key("preview-side").label("预览").size(34.0, 34.0).center().radius(10.0).fill(if s.prefs.preview { a(l.accent, 0.2) } else { NONE })
        .child(picture(s.icon(&["sidebar-show-right-symbolic", "view-right-pane-symbolic", "view-right-close-symbolic", "view-dual-symbolic"], 16.0), 16.0, if can { l.text } else { a(l.text, 0.35) }));
    bar.child(if can { e.hover(l.hover).on_press(Act::Preview) } else { e })
}

fn sidebar(s: &App, l: &Look) -> El {
    let mut v = col().key("side").label("侧栏").w(SIDE).h_full().pb(8.0).scroll(s.ui.scrolls.get("side").copied().unwrap_or(0.0)).on_press(Act::Side);
    for (n, (label, _, places)) in s.sections().into_iter().enumerate() {
        let mut shown = places.into_iter().filter(|p| !s.prefs.hide.contains(&p.key())).peekable();
        if shown.peek().is_none() { continue; }
        v = v.child(row().h(34.0).pl(12.0).center_y().child(l.t(label).bold())).children(shown.enumerate().map(|(i, p)| place(s, l, p, format!("place-{n}-{i}"))));
    }
    v
}

fn place(s: &App, l: &Look, p: Place, key: String) -> El {
    let here = match (&p.target, &s.tab().loc) { (Target::Dir(a), Loc::Dir(b)) => a == b, (Target::Trash, Loc::Trash) | (Target::Recent, Loc::Recent) => true, (Target::Remote(a), Loc::Net(b)) => bowu_core::remote::address(a).uri == *b, _ => false };
    let drop = matches!(&p.target, Target::Dir(d) if s.drop_on.as_ref() == Some(d) && s.dir().as_ref() != Some(d));
    let mut r = row().key(key.clone()).h(34.0).grow(1.0).pl(16.0).pr(4.0).gap(9.0).center_y().radius(10.0).fill(if drop { l.selected } else if here { a(l.accent, 0.2) } else { NONE })
        .child(glyph(s, p.icon, 16.0, l.text)).child(l.t(p.label.clone()).grow(1.0).cut(Cut::End));
    if !here { r = r.hover(l.hover); }
    if let (Some(d), Target::Dir(m)) = (&p.eject, &p.target) { r = r.child(row().key(format!("eject-{key}")).label("卸载").size(26.0, 26.0).center().radius(8.0).hover(l.hover).on_press(Act::Eject(d.clone(), m.clone())).child(glyph(s, "media-eject-symbolic", 14.0, l.text))); }
    row().key(key).label(p.label.clone()).h(36.0).w_full().px(8.0).center_y().child(r).on_press(Act::Place(p))
}

fn tabs(s: &App, l: &Look) -> El {
    if s.tabs.len() < 2 { return el(); }
    row().w_full().h(42.0).pr(8.0).pb(4.0).gap(4.0).children(s.tabs.iter().enumerate().map(|(i, t)| {
        row().key(format!("tab-{}", t.id)).label(t.loc.title()).grow(1.0).h_full().pl(14.0).pr(6.0).center_y().radius(10.0).fill(if i == s.cur { l.field } else { NONE }).hover(l.field).on_press(Act::Tab(i))
            .child(l.t(t.loc.title()).grow(1.0).cut(Cut::End))
            .child(row().key(format!("close-{}", t.id)).label("关闭标签页").size(26.0, 26.0).center().radius(8.0).hover(l.hover).on_press(Act::CloseTab(i)).child(glyph(s, "window-close-symbolic", 14.0, l.dim)))
    }))
}

fn status_text(s: &App) -> String {
    let t = s.tab();
    let sel: Vec<&Entry> = if t.selected.is_empty() { vec![] } else { s.shown().filter(|e| t.selected.contains(&e.path)).collect() };
    let all: Vec<&Entry> = if sel.is_empty() { s.shown().collect() } else { sel };
    let dirs = all.iter().filter(|e| e.is_dir).count();
    let (files, size) = (all.len() - dirs, all.iter().filter(|e| !e.is_dir).map(|e| e.size).sum::<u64>());
    // Counting over the network would take ages.
    let local = t.loc.real() && !all.iter().any(|e| bowu_core::remote::is_remote(&e.path));
    let mut p = vec![];
    if let Some(n) = s.said() { p.push(n.to_owned()); }
    if let ([e], false) = (&all[..], t.selected.is_empty()) {
        p.push(format!("“{}”", e.name));
        if !e.is_dir { p.push(bowu_core::human_size(size)); }
        else if local { p.push(s.folder_size().map_or("正在计算大小…".into(), |(b, n)| format!("{}，{n} 项", bowu_core::human_size(b)))); }
        p.push(describe(e.mime).into());
    } else {
        if !t.selected.is_empty() { p.push("已选中".into()); }
        if dirs > 0 { p.push(format!("{dirs} 个文件夹")); }
        if files > 0 { p.push(format!("{files} 个文件：{}", bowu_core::human_size(size))); }
        if !t.selected.is_empty() && dirs > 0 && local { p.push(s.folder_size().map_or("正在计算大小…".into(), |(b, _)| format!("共 {}", bowu_core::human_size(b + size)))); }
        if all.is_empty() { p.push(if t.loading { "正在读取…" } else { "没有文件" }.into()); }
    }
    if let Some(n) = t.free { p.push(format!("可用空间：{}", bowu_core::human_size(n))); }
    p.join("  |  ")
}

// Choosing for another program

const FOOT: f32 = 58.0;
const ASK: f32 = 36.0;
/// How many of its questions fit beside each other.
const ASKS: usize = 3;

/// How high everything below the files is.
fn foot(s: &App) -> f32 {
    let Some(c) = &s.choose else { return 30.0 };
    FOOT + if c.saves() { 48.0 } else { 0.0 } + c.request.choices.len().div_ceil(ASKS) as f32 * ASK
}

pub fn filter_name(f: &Filter) -> String {
    if !f.name.is_empty() { return f.name.clone(); }
    f.rules.iter().map(|r| match r { Rule::Glob(s) | Rule::Mime(s) => s.as_str() }).collect::<Vec<_>>().join("、")
}

fn picked_text(s: &App, c: &Choose) -> String {
    if let Some(j) = s.jobs.first() { return format!("{}…", j.label); }
    if let Some(n) = s.said() { return n.into(); }
    let t = s.tab();
    if t.visual.is_some() { return format!("可视模式  |  已选 {} 项", t.selected.len()); }
    // The cursor may do as the choice there, and then it's named.
    if s.columns() && t.selected.is_empty() && let [e] = &s.chosen()[..] { return if e.is_dir { format!("“{}”", e.name) } else { format!("“{}”，{}", e.name, bowu_core::human_size(e.size)) }; }
    let mut picked = s.shown().filter(|e| t.selected.contains(&e.path));
    match (picked.next(), t.selected.len()) {
        (Some(e), 1) if e.is_dir => format!("“{}”", e.name),
        (Some(e), 1) => format!("“{}”，{}", e.name, bowu_core::human_size(e.size)),
        (Some(_), n) => format!("已选中 {n} 项"),
        _ if t.loading => "正在读取…".into(),
        _ if c.folders() => match &t.loc { Loc::Dir(_) => format!("当前文件夹“{}”", t.loc.title()), _ => String::new() },
        _ => { let dirs = s.shown().filter(|e| e.is_dir).count(); format!("{dirs} 个文件夹，{} 个文件", t.shown.len() - dirs) }
    }
}

fn footer(s: &App, l: &Look, c: &Choose) -> El {
    let r = &c.request;
    let drop = |key: String, label: String, act: Act| row().key(key).label(label.clone()).h(34.0).pl(12.0).pr(8.0).gap(6.0).center_y().radius(10.0).fill(l.field).hover(l.hover).on_press(act)
        .child(l.t(label).grow(1.0).cut(Cut::End)).child(glyph(s, "pan-up-symbolic", 12.0, l.dim));
    let mut v = col().w_full().h(foot(s)).pr(PAD);
    if c.saves() {
        v = v.child(row().w_full().h(48.0).pt(8.0).pl(4.0).gap(10.0).center_y().child(l.t("名称"))
            .child(row().h(38.0).grow(1.0).px(12.0).center_y().radius(12.0).fill(l.field).border(if c.name.focused { a(l.accent, 0.5) } else { NONE }).child(input(l, &c.name, Field::Name, "文件名"))));
    }
    for (n, some) in r.choices.chunks(ASKS).enumerate() {
        v = v.child(row().w_full().h(ASK).pl(4.0).gap(16.0).center_y().children(some.iter().enumerate().map(|(i, q)| {
            let i = n * ASKS + i;
            if q.options.is_empty() { return check(s, l, format!("choice-{i}"), &q.label, q.value == "true", Act::Flip(i)); }
            let now = q.options.iter().find(|o| o.0 == q.value).map_or("", |o| &o.1);
            row().gap(8.0).center_y().child(l.t(q.label.clone())).child(drop(format!("choice-{i}"), now.into(), Act::Options(i)).h(30.0).w(150.0))
        })));
    }
    let on = s.ready();
    let label = c.accept();
    let main = row().key("accept").label(label.clone()).h(36.0).px(20.0).center().radius(10.0).fill(if on { l.accent } else { l.field }).child(text(label, l.size, if on { l.accent_text } else { a(l.text, 0.4) }));
    let mut b = row().w_full().h(FOOT).pl(4.0).gap(8.0).center_y()
        .child(col().grow(1.0).child(l.t(c.title()).bold().cut(Cut::End)).child(l.s(s.ui.status.clone().unwrap_or_default()).cut(Cut::Middle)));
    if let Some(f) = r.filters.get(r.filter).filter(|_| !c.folders()) { b = b.child(drop("filters".into(), filter_name(f), Act::Filters).h(36.0).w(190.0)); }
    v.child(b.child(row().key("leave").label("取消").h(36.0).px(20.0).center().radius(10.0).fill(l.field).hover(l.hover).on_press(Act::Leave).child(l.t("取消")))
        .child(if on { main.hover(a(l.view, 0.15)).on_press(Act::Accept) } else { main }))
}

fn status(s: &App, l: &Look) -> El {
    let mode = s.tab().visual.as_ref().map(|_| row().h(20.0).px(8.0).center().radius(6.0).fill(l.accent).child(text("可视", l.small * 0.95, l.accent_text)));
    let r = row().h(30.0).w_full().px(12.0).gap(10.0).center_y().children(mode).child(text(s.ui.status.clone().unwrap_or_default(), l.small, a(l.text, 0.7)).grow(1.0).cut(Cut::End));
    match &s.jobs[..] {
        [] => r,
        [j] => r.child(text(done(j).map_or(j.label.into(), |f| format!("{} {:.0}%", j.label, f * 100.0)), l.small, l.text)).child(bar(l, done(j).unwrap_or(0.0), 90.0)).child(stop(s, l, j)),
        all => {
            let f = all.iter().filter_map(done).sum::<f32>() / all.len() as f32;
            r.child(row().key("jobs").label("正在进行的任务").h(24.0).px(8.0).gap(8.0).center_y().radius(7.0).fill(if s.jobs_open { l.field } else { NONE }).hover(l.hover).on_press(Act::Jobs)
                .child(text(format!("{} 个任务 {:.0}%", all.len(), f * 100.0), l.small, l.text)).child(bar(l, f, 90.0)).child(glyph(s, if s.jobs_open { "go-down-symbolic" } else { "go-up-symbolic" }, 12.0, l.dim)))
        }
    }
}

/// How far a job is, once that's known.
fn done(j: &Job) -> Option<f32> {
    let (done, total) = (j.progress.done.load(Relaxed), j.progress.total.load(Relaxed));
    (total > 0).then(|| (done as f32 / total as f32).min(1.0))
}
fn bar(l: &Look, f: f32, w: f32) -> El { el().size(w, 5.0).radius(2.5).fill(l.field).child(el().size(w * f, 5.0).radius(2.5).fill(l.accent)) }
fn stop(s: &App, l: &Look, j: &Job) -> El {
    if done(j).is_none() { return el().size(22.0, 22.0); }
    row().key(format!("cancel-{}", j.id)).label("取消").size(22.0, 22.0).center().radius(7.0).hover(l.hover).on_press(Act::CancelJob(j.id)).child(glyph(s, "window-close-symbolic", 13.0, l.text))
}

/// Every running job, above the status bar.
fn jobs(s: &App, l: &Look) -> El {
    const W: f32 = 320.0;
    col().key("job-list").pin(None, None, Some(12.0), Some(36.0)).w(W).max_h(360.0).padding(6.0).scroll(s.ui.scrolls.get("job-list").copied().unwrap_or(0.0)).radius(12.0).fill(l.menu).border(l.border).shadow(24.0).on_press(Act::Nothing)
        .children(s.jobs.iter().map(|j| {
            let f = done(j);
            row().w_full().px(10.0).py(7.0).gap(10.0).center_y()
                .child(col().grow(1.0).gap(6.0)
                    .child(row().w_full().gap(8.0).child(text(format!("{} {}", j.label, j.what), l.small, l.text).grow(1.0).cut(Cut::Middle)).child(l.s(f.map_or(String::new(), |f| format!("{:.0}%", f * 100.0)))))
                    .child(bar(l, f.unwrap_or(0.0), W - 64.0)))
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
    let high = (h - up - foot(s)).max(0.0);
    let (left, mid, right) = columns::widths(w - SIDE - PAD);
    let side = if columns { right } else { side.filter(|_| s.prefs.preview) };
    s.ui.pane = side.map(|n| [w - PAD - n, up, n, high]);
    s.ui.left = left.map(|n| [SIDE, up, n, high]);
    let area = if columns { [SIDE + columns::before(left), up, mid, (high - if s.tab().find.is_some() { columns::FIND } else { 0.0 }).max(0.0)] }
        else { [SIDE, top, w - SIDE - PAD - s.ui.pane.map_or(0.0, |r| r[2] + PAD), (h - top - foot(s)).max(0.0)] };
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
    s.look_at(p, one, [r[2], r[3]]);
}

/// What the preview says of several files: how many, and how big.
fn many_text(s: &App) -> String {
    let t = s.tab();
    if s.ui.pane.is_none() || s.columns() || t.selected.len() < 2 || matches!(t.loc, Loc::Net(_)) { return String::new(); }
    let (mut size, mut dirs, mut far) = (0, false, false);
    for e in s.shown().filter(|e| t.selected.contains(&e.path)) { if e.is_dir { dirs = true; far |= bowu_core::remote::is_remote(&e.path); } else { size += e.size; } }
    // Counting over the network would take ages.
    if far { return String::new(); }
    match if dirs { s.folder_size() } else { Some((0, 0)) } { Some((b, _)) => format!("共 {}", bowu_core::human_size(b + size)), None => "正在计算大小…".into() }
}

fn pane(s: &App, l: &Look) -> Option<El> {
    let [_, _, w, h] = s.ui.pane?;
    if s.columns() { return None; }
    let n = s.tab().selected.len();
    let e = if n > 1 { preview::hint(l, [w, h], Some(&format!("已选中 {n} 项")), &s.ui.many) } else if n == 0 { preview::hint(l, [w, h], None, "选中文件后在这里预览") } else { preview::draw(s, l, [w, h]) };
    Some(row().w(w + PAD).h_full().child(e.fill(l.view).radius(14.0).on_press(Act::Around)))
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
    let mut card = col().key("files").label("文件").grow(1.0).w_full();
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
    if s.drop_on.is_some() && s.drop_on == s.dir() { let d = if s.columns() { 3.0 } else { 0.0 }; card = card.child(el().pin(Some(d), Some(d), Some(d), Some(d)).radius(14.0 - d).ring(a(l.accent, 0.6), 2.0)); }
    if let Some(e) = &t.error { card = card.child(note(l, &shut(e))); }
    else if t.shown.is_empty() && !t.loading { card = card.child(note(l, if t.search.as_ref().is_some_and(|q| !q.text.is_empty()) { "没有找到" } else if t.loc == Loc::Trash { "回收站是空的" } else if s.choose.as_ref().is_some_and(|c| t.entries.iter().any(|e| !c.shows(e))) { "没有这种类型的文件" } else if t.loc == Loc::Recent { "没有最近访问的文件" } else if matches!(&t.loc, Loc::Net(u) if u.starts_with("network:")) { "没有发现网络上的电脑。可以在路径栏输入地址，例如 smb://192.168.0.1/" } else { EMPTY })); }
    row().w_full().grow(1.0).pr(PAD).child(if s.columns() { columns::card(s, l, card) } else { card.h_full() })
}

pub const EMPTY: &str = "文件夹是空的";
pub fn shut(e: &str) -> String { format!("打不开这个文件夹：{e}") }
/// Words where the files would be, when there are none.
pub fn note(l: &Look, t: &str) -> El { row().pin(Some(20.0), Some(60.0), Some(20.0), None).center_x().child(text(t, l.size, l.dim).cut(Cut::Wrap(6))) }

/// A file's picture in a row, the same in every column and list.
pub fn row_picture(s: &App, f: &Entry, ask: Turn) -> El { file_picture(s, f, 20.0, faded(s, f), ask) }
fn faded(s: &App, f: &Entry) -> bool { s.cut.contains(&f.path) || f.hidden() || !s.usable(f) }
fn file_picture(s: &App, f: &Entry, size: f32, faded: bool, ask: Turn) -> El {
    let tint = [255, 255, 255, if faded { 128 } else { 255 }];
    let one = |p: Option<Rc<Pixels>>, size: f32| picture(p, size, tint);
    let pic = one(s.thumb(f, size, ask).or_else(|| s.file_icon(f, size)), size);
    if !f.is_link { return pic; }
    // Themes may have the badge as a PNG, and loading what reads those takes longer than all else in the first frame. It comes right after.
    if s.frame == 1 { s.settle.set(Some(std::time::Instant::now())); return pic; }
    let k = (size * 0.3).clamp(9.0, 24.0);
    pic.child(one(s.icon(&["emblem-symbolic-link"], k), k).pin(None, None, Some(0.0), Some(0.0)))
}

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
    let name = match (&v[..], files.first()) { ([_], Some(e)) => e.name.clone(), _ => format!("{} 项", v.len()) };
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
    let one = |t: &str, by: SortBy, w: Option<f32>| {
        let mark = if s.prefs.sort == by { if s.prefs.desc { " ▾" } else { " ▴" } } else { "" };
        let e = row().key(format!("sort-{t}")).label(t).h_full().px(8.0).center_y().hover(l.hover).on_press(Act::Sort(by)).child(l.s(format!("{t}{mark}")));
        match w { Some(w) => e.w(w), None => e.grow(1.0) }
    };
    let (kind, time) = columns(s);
    let mut r = row().w_full().h(LIST_ROW).pl(30.0).pr(8.0).child(one("名称", SortBy::Name, None)).child(one("大小", SortBy::Size, Some(100.0)));
    if kind { r = r.child(one("类型", SortBy::Type, Some(170.0))); }
    if time { r = r.child(one("修改时间", SortBy::Modified, Some(150.0))); }
    r
}

pub fn when(e: &Entry) -> String { e.modified.map(|t| bowu_core::local(t, " ", false)).unwrap_or_default() }

fn list_row(s: &App, l: &Look, f: &Entry, i: usize) -> El {
    let on = s.tab().selected.contains(&f.path) || s.drop_on.as_ref() == Some(&f.path);
    let small = |t: String, w| row().w(w).px(8.0).child(l.s(t).grow(1.0).cut(Cut::End));
    // A search shows where each result is.
    let name = match (&s.tab().search, &s.tab().loc) { (Some(q), Loc::Dir(d)) if !q.text.is_empty() => f.path.strip_prefix(d).unwrap_or(&f.path).display().to_string(), _ => f.name.clone() };
    let (kind, time) = columns(s);
    let mut e = row().key(format!("file-{i}")).label(f.name.clone()).h(LIST_ROW).pl(10.0).pr(8.0).center_y().fill(if on { l.selected } else { NONE }).on_press(Act::File(i))
        .child(row_picture(s, f, Turn::Now))
        .child(row().grow(1.0).px(8.0).child(text(name, l.size, if s.usable(f) { l.text } else { l.dim }).grow(1.0).cut(Cut::Middle)))
        .child(small(if f.is_dir { String::new() } else { bowu_core::human_size(f.size) }, 100.0));
    if kind { e = e.child(small(describe(f.mime).into(), 170.0)); }
    if time { e = e.child(small(when(f), 150.0)); }
    if on { e } else { e.hover(l.hover) }
}

// The context menu

const ITEM: f32 = 32.0;
const LINE: f32 = 9.0;
pub fn sub_id(menu: u64, i: usize) -> u64 { menu << 8 | i as u64 }
pub fn height(v: &[Item]) -> f32 { v.iter().map(|i| if matches!(i, Item::Line) { LINE } else { ITEM }).sum::<f32>() + 12.0 }

fn menu_layer(s: &App, l: &Look, m: &Menu, w: f32, h: f32, shown: (f32, f32)) -> El {
    const W: f32 = 270.0;
    let (x, y) = (m.x.min(w - W - 4.0).max(4.0), m.y.min(h - height(&m.items) - 4.0).max(4.0));
    let mut e = el().key("menu-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).on_press(Act::CloseMenu).child(panel(s, l, &m.items, x, y, W, h, m.sub, true, format!("menu-{}", m.id)).shown(shown.0));
    if let Some(i) = m.sub && let Some(Item::Sub { items, .. }) = m.items.get(i) {
        let top = y + height(&m.items[..i]) - 12.0;
        let sx = if x + W * 2.0 - 4.0 < w { x + W - 4.0 } else { (x - W + 4.0).max(4.0) };
        e = e.child(panel(s, l, items, sx, top.min(h - height(items) - 4.0).max(4.0), W, h, None, false, format!("sub-{}", sub_id(m.id, i))).shown(shown.1));
    }
    e
}

#[allow(clippy::too_many_arguments)]
fn panel(s: &App, l: &Look, items: &[Item], x: f32, y: f32, w: f32, h: f32, open: Option<usize>, top: bool, key: String) -> El {
    let mut v = col().key(key.clone()).pin(Some(x), Some(y), None, None).w(w).max_h(h - 8.0).padding(6.0).radius(12.0).fill(l.menu).border(l.border).shadow(24.0).on_press(Act::Nothing);
    if height(items) > h - 8.0 { v = v.scroll(s.ui.scrolls.get(&key).copied().unwrap_or(0.0)); }
    v.children(items.iter().enumerate().map(|(i, it)| {
        let base = |label: &str, icon: &str, on: bool| {
            let t = if on { l.text } else { a(l.text, 0.4) };
            let e = row().key(format!("item-{top}-{i}")).label(label).h(ITEM).w_full().px(10.0).gap(10.0).center_y().radius(8.0).child(glyph(s, icon, 16.0, t)).child(text(label, l.size, t).grow(1.0).cut(Cut::End));
            if on { e.hover(a(l.text, 0.1)).press(a(l.accent, 0.35)).on_press(Act::Item(top, i)) } else { e.on_press(Act::Nothing) }
        };
        match it {
            Item::Line => col().h(LINE).w_full().center_y().child(el().h(1.0).w_full().fill(a(l.border, 0.6))),
            Item::Do { label, icon, hint, cmd, on } => {
                let (label, icon, hint): (&str, &str, &str) = if s.shift && matches!(cmd, menu::Cmd::Trash) { ("永久删除…", "edit-delete-symbolic", if hint.is_empty() { "" } else { "Shift+Delete" }) } else { (label, icon, hint) };
                base(label, icon, *on).child(l.s(hint))
            }
            Item::Sub { label, icon, .. } => base(label, icon, true).child(glyph(s, "go-next-symbolic", 12.0, l.dim)).fill(if open == Some(i) { a(l.text, 0.1) } else { NONE }),
        }
    }))
}

// Dialogs

fn check(s: &App, l: &Look, key: String, label: &str, on: bool, act: Act) -> El {
    let mark = row().size(20.0, 20.0).center().radius(6.0).fill(if on { l.accent } else { l.field });
    row().key(key).label(label).gap(10.0).center_y().on_press(act).child(if on { mark.child(glyph(s, "object-select-symbolic", 14.0, l.accent_text)) } else { mark }).child(l.t(label))
}

fn dialog(s: &App, l: &Look, d: &Dialog, room: f32) -> El {
    let push = |key: &str, label: &str, main: bool, act: Act| row().key(key).label(label).h(36.0).px(18.0).center().radius(10.0).fill(if main { l.accent } else { l.field }).hover(if main { a(l.view, 0.15) } else { a(l.text, 0.07) }).on_press(act).child(text(label, l.size, if main { l.accent_text } else { l.text }));
    let para = |t: String| text(t, l.size, a(l.text, 0.8)).cut(Cut::Wrap(20));
    let field = |e: &TextEdit, i: usize, hint: &str| row().w_full().h(38.0).px(12.0).center_y().radius(10.0).fill(l.field).child(input(l, e, Field::Dialog(i), hint));
    let list = |key: &str, h: f32| col().key(key).w_full().max_h(h).scroll(s.ui.scrolls.get(key).copied().unwrap_or(0.0));
    // Red words on a plain button: clearly the dangerous one, without inviting the click.
    let red: Color = if l.view[1] < 80 { [0xff, 0x8a, 0x80, 255] } else { [0xb3, 0x26, 0x1e, 255] };
    let danger = |label: &str| row().key("ok").label(label).h(36.0).px(18.0).center().radius(10.0).fill(l.field).hover(a(red, 0.2)).on_press(Act::Ok).child(text(label, l.size, red));
    let cancel = || push("cancel", "取消", false, Act::Cancel);
    let ok = |t: &str| vec![cancel(), push("ok", t, true, Act::Ok)];
    let names = |v: &[PathBuf]| if let [p] = v { format!("“{}”", p.file_name().unwrap_or_default().to_string_lossy()) } else { format!("选中的 {} 项", v.len()) };
    let away = |v: &[PathBuf]| match s.away_among(v).len() { 0 => String::new(), n => format!("（{n} 项在其他目录）") };
    // Around the button the keys are on, and a little away from it so that it shows on any colour.
    let at = s.picked();
    let lit = |i: usize, e: El| if at == Some(i) { e.child(el().pin(Some(-4.0), Some(-4.0), Some(-4.0), Some(-4.0)).radius(14.0).ring(l.accent, 2.0)) } else { e };
    // Those in other folders can't be seen, so they're listed.
    let elsewhere = |v: &[PathBuf], c: Color| {
        let (far, mut b) = (s.away_among(v), vec![]);
        if far.is_empty() { return b; }
        b.push(text(if v.len() == 1 { "它在其他目录：".into() } else { format!("其中 {} 项在其他目录：", far.len()) }, l.size, c).bold());
        b.extend(far.iter().take(5).map(|p| l.s(p.display().to_string()).w_full().cut(Cut::Middle)));
        if far.len() > 5 { b.push(l.s(format!("还有 {} 项", far.len() - 5))); }
        b
    };
    // What's left of the buttons.
    let mut left = el().grow(1.0);
    let (title, body, buttons): (String, Vec<El>, Vec<El>) = match d {
        Dialog::Message(t, b) => (t.clone(), vec![para(b.clone())], vec![push("ok", "知道了", true, Act::Cancel)]),
        Dialog::Rename(p, e) => ("重命名".into(), {
            let far = !s.away_among(std::slice::from_ref(p)).is_empty();
            let at = if far { p.parent().map(|d| l.s(format!("在其他目录：{}", d.display())).w_full().cut(Cut::Middle)) } else { None };
            at.into_iter().chain([field(e, 0, "名称")]).collect()
        }, ok("重命名")),
        Dialog::NewDir(e) => ("新建文件夹".into(), vec![field(e, 0, "名称")], ok("创建")),
        Dialog::NewFile(e, None) if s.columns() => ("新建文件".into(), vec![field(e, 0, "名称"), para("名称以 / 结尾时新建的是文件夹。".into())], ok("创建")),
        Dialog::NewFile(e, _) => ("新建文件".into(), vec![field(e, 0, "名称")], ok("创建")),
        Dialog::Batch { paths, find, with } => {
            let new = crate::state::batch_names(paths, &find.text, &with.text);
            let v = list("preview", 220.0).gap(4.0).children(paths.iter().zip(&new).map(|(p, n)| {
                let old = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let same = old == *n;
                row().w_full().gap(8.0).child(l.s(old).w(196.0).cut(Cut::Middle)).child(text(n.clone(), l.small, if same { l.dim } else { l.text }).grow(1.0).cut(Cut::Middle))
            }));
            (format!("重命名 {} 项{}", paths.len(), away(paths)), vec![field(find, 0, "查找（留空则整个改名）"), field(with, 1, "替换为"), para("可以用 {n} 表示序号；查找留空时，{name} 表示原来的名称，扩展名不变。".into()), v], ok("重命名"))
        }
        Dialog::Delete(v) => (format!("永久删除{}？", names(v)), elsewhere(v, red).into_iter().chain([para("删除后无法恢复。".into())]).collect(), vec![cancel(), danger("永久删除")]),
        Dialog::Trash(v) => (format!("把{}移到回收站？", names(v)), elsewhere(v, l.text).into_iter().chain([para(if s.columns() { "之后可以按 u 或 Ctrl+Z 撤销。" } else { "之后可以按 Ctrl+Z 撤销。" }.into())]).collect(), ok("移到回收站")),
        Dialog::Overwrite(p) => (format!("替换“{}”？", p.file_name().unwrap_or_default().to_string_lossy()), vec![para("这里已经有同名的文件，保存会覆盖它原来的内容。".into())], vec![cancel(), danger("替换")]),
        Dialog::Select(e) => ("按名称选择".into(), vec![field(e, 0, "例如 *.jpg;*.png"), para("* 代表任意文字，? 代表一个字，多个条件用分号隔开。".into())], ok("选择")),
        Dialog::NameBookmark(_, e) => ("改显示名称".into(), vec![field(e, 0, "留空则用文件夹的名称"), para("只改侧栏里显示的名称，文件夹本身不变。".into())], ok("确定")),
        Dialog::Info(name, v) => (name.clone(), v.iter().map(|(k, t)| row().w_full().gap(12.0).child(text(*k, l.size, l.dim).w(60.0)).child(l.t(t.clone()).grow(1.0).cut(Cut::Wrap(9)))).collect(), vec![push("ok", "关闭", true, Act::Cancel)]),
        Dialog::Unlock { paths, password, wrong, .. } => (format!("解压{}", names(paths)), vec![para(if *wrong { "密码不对，请再试一次。" } else { "这个压缩包有密码。" }.into()), field(password, 0, "密码")], ok("解压")),
        Dialog::Archive { paths, name, format, password } => {
            let chips = row().w_full().gap(6.0).children(archive::formats().into_iter().map(|i| {
                let on = i == *format;
                let e = row().key(format!("format-{i}")).label(archive::FORMATS[i].0).h(32.0).px(13.0).center().radius(9.0).fill(if on { l.accent } else { l.field }).on_press(Act::Format(i)).child(text(archive::FORMATS[i].0, l.size, if on { l.accent_text } else { l.text }));
                if on { e } else { e.hover(l.hover) }
            }));
            let mut v = vec![field(name, 0, "名称"), chips, para(archive::FORMATS[*format].1.into())];
            if archive::FORMATS[*format].2 { v.push(field(password, 1, "密码（可以不填）")); }
            (format!("把{}打成压缩包{}", names(paths), away(paths)), v, ok("创建"))
        }
        Dialog::Actions => {
            let n = s.custom.len();
            let body = if n == 0 { col().w_full().h(140.0).center().radius(10.0).fill(a(l.text, 0.04)).child(l.s("无自定义动作")) } else { list("actions", 360.0).gap(2.0).children(s.custom.iter().enumerate().map(|(i, x)| {
                row().key(format!("action-{i}")).label(x.name.clone()).w_full().h(46.0).pl(10.0).pr(4.0).gap(4.0).center_y().radius(8.0).hover(l.hover).on_press(Act::Action(Some(i)))
                    .child(col().grow(1.0).child(l.t(x.name.clone()).w_full().cut(Cut::End)).child(l.s(x.command.clone()).w_full().cut(Cut::End)))
                    .child(button(s, l, format!("up-{i}"), "go-up-symbolic", "上移", i > 0, Act::MoveAction(i, i.saturating_sub(1))))
                    .child(button(s, l, format!("down-{i}"), "go-down-symbolic", "下移", i + 1 < n, Act::MoveAction(i, i + 1)))
                    .child(button(s, l, format!("remove-{i}"), "edit-delete-symbolic", "删除", true, Act::RemoveAction(i)))
            })) };
            left = row().grow(1.0).child(lit(0, push("add", "添加", false, Act::Action(None))));
            ("自定义动作".into(), vec![body], vec![push("cancel", "关闭", false, Act::Cancel)])
        }
        Dialog::EditAction { at, action, fields, error } => {
            const HINTS: [(&str, &str); 5] = [("名称", ""), ("命令", "gimp %F"), ("文件名", "*.jpg;*.png"), ("数量", "不限，或 2-5"), ("子菜单", "无")];
            let mut v: Vec<El> = (0..5).map(|i| row().w_full().gap(10.0).center_y().child(text(HINTS[i].0, l.size, l.dim).w(52.0)).child(field(&fields[i], i, HINTS[i].1).grow(1.0))).collect();
            // One line, lined up with the fields. Capitals stand for every selected file.
            v.insert(2, row().w_full().pl(62.0).child(l.s("%f 文件   %d 文件夹   %n 文件名   %u 网址   大写为全部")));
            v.push(text("适用类型", l.size, l.dim));
            for r in [0..3, 3..6] { v.push(row().w_full().children(r.map(|i| check(s, l, format!("type-{i}"), custom::TYPES[i].1, action.types[i], Act::Type(i)).w(138.0)))); }
            if !error.is_empty() { v.push(text(*error, l.size, red)); }
            (if at.is_some() { "编辑动作" } else { "添加动作" }.into(), v, ok("保存"))
        }
        Dialog::EmptyTrash => ("清空回收站？".into(), vec![para(if s.tab().loc == Loc::Trash { format!("里面的 {} 项会被永久删除，无法恢复。", s.trash_count()) } else { "里面的所有文件会被永久删除，无法恢复。".into() })], vec![cancel(), danger("清空")]),
        Dialog::Conflict { sources, dir, names, .. } => {
            let place = Loc::Dir(dir.clone()).title();
            let (title, mut body) = if let [n] = &names[..] { (format!("“{n}”已存在"), vec![para(format!("“{place}”里已有同名的项目。"))]) } else {
                let more = if names.len() > 5 { format!("\n还有 {} 项", names.len() - 5) } else { String::new() };
                (format!("{} 项已存在", names.len()), vec![para(format!("“{place}”里已有这些同名的项目：")), para(format!("{}{more}", names.iter().take(5).cloned().collect::<Vec<_>>().join("\n")))])
            };
            body.push(para("替换：原有的移到回收站\n都保留：自动重命名添加编号".into()));
            let mut b = vec![cancel()];
            if sources.len() > 1 { b.push(push("skip", "跳过同名的", false, Act::Pick(Conflict::Skip))); }
            b.extend([push("both", "都保留", false, Act::Pick(Conflict::KeepBoth)), push("replace", "替换", false, Act::Pick(Conflict::Replace))]);
            (title, body, b)
        }
        Dialog::Login { uri, user, password, wrong, .. } => ("需要登录".into(), vec![para(if *wrong { format!("用户名或密码不对：{uri}") } else { uri.clone() }), field(user, 0, "用户名"), field(password, 1, "密码")], ok("连接")),
        Dialog::OpenWith { mime, filter, default, .. } => {
            let q = filter.text.to_lowercase();
            // Half a row at the end shows there's more.
            let found: Vec<_> = s.apps.iter().enumerate().filter(|(_, a)| a.name.to_lowercase().contains(&q) || a.id.to_lowercase().contains(&q)).collect();
            // Finding icons and measuring names takes a while for all of them, so only rows in sight get theirs.
            let top = s.ui.scrolls.get("apps").copied().unwrap_or(0.0).clamp(0.0, (found.len() as f32 * 38.0 - 323.0).max(0.0));
            let rows: Vec<El> = found.into_iter().enumerate().map(|(n, (i, x))| {
                let e = row().key(format!("app-{i}")).label(x.name.clone()).h(38.0).w_full().px(10.0).gap(10.0).center_y().radius(8.0).hover(l.hover).on_press(Act::App(i));
                let y = n as f32 * 38.0 - top;
                if y > -38.0 && y < 323.0 { e.child(app_icon(s, l, &x.icon)).child(l.t(x.name.clone()).grow(1.0).cut(Cut::End)) } else { e }
            }).collect();
            let v = if rows.is_empty() { col().w_full().h(323.0).center().child(l.s("没有找到程序")) } else { list("apps", 323.0).h(323.0).children(rows) };
            left = check(s, l, "default".into(), &format!("以后都用它打开{}{}", if describe(mime).starts_with(|c: char| c.is_ascii()) { " " } else { "" }, describe(mime)), *default, Act::Default).grow(1.0);
            ("选择程序".into(), vec![field(filter, 0, "搜索程序"), v], vec![cancel()])
        }
        Dialog::Properties { entries, size, .. } => {
            let line = |k: &str, v: String| row().w_full().gap(12.0).child(text(k, l.size, l.dim).w(84.0)).child(l.t(v).grow(1.0).cut(Cut::Wrap(6)));
            let total = size.map_or("正在计算…".into(), |(b, n)| if n > 1 { format!("{}，共 {n} 项", bowu_core::human_size(b)) } else { format!("{}（{b} 字节）", bowu_core::human_size(b)) });
            let mut v = vec![];
            if let [e] = &entries[..] {
                v.push(row().w_full().center_x().child(file_picture(s, e, 64.0, false, Turn::Now)));
                v.extend([line("名称", e.name.clone()), line("类型", if e.is_dir { "文件夹".into() } else { format!("{}（{}）", describe(e.mime), e.mime) }), line("位置", e.path.parent().unwrap_or(&e.path).display().to_string())]);
                if e.is_link && let Ok(t) = std::fs::read_link(&e.path) { v.push(line("链接到", t.display().to_string())); }
                v.extend([line("大小", total), line("修改时间", when(e)), line("所有者", actions::owner(&e.path)), line("权限", mode(e.mode))]);
                if s.tab().loc != Loc::Trash {
                    v.push(el().h(1.0).w_full().fill(a(l.border, 0.6)));
                    for (who, shift) in [("所有者", 6), ("群组", 3), ("其他人", 0)] {
                        let now = [0, 4, 6].iter().position(|b| e.mode >> shift & 6 == *b);
                        let r = row().h(32.0).padding(3.0).gap(2.0).radius(10.0).fill(l.field).children(["不能访问", "只读", "可读写"].into_iter().enumerate().map(|(i, t)| {
                            let on = now == Some(i);
                            let e = row().key(format!("mode-{shift}-{i}")).label(format!("{who}：{t}")).w(88.0).h_full().center().radius(7.0).fill(if on { l.selected } else { NONE }).on_press(Act::Mode(shift, i)).child(text(t, l.small, if on { l.text } else { l.dim }));
                            if on { e } else { e.hover(l.hover) }
                        }));
                        v.push(row().w_full().gap(12.0).center_y().child(text(who, l.size, l.dim).w(84.0)).child(r));
                    }
                    if !e.is_dir { v.push(row().w_full().pl(96.0).child(check(s, l, "exec".into(), "可以作为程序运行", e.mode & 0o111 != 0, Act::Exec))); }
                }
            } else { v.extend([line("选中", format!("{} 项{}", entries.len(), away(&entries.iter().map(|e| e.path.clone()).collect::<Vec<_>>()))), line("大小", total)]); }
            ("属性".into(), v, vec![push("ok", "关闭", true, Act::Cancel)])
        }
        Dialog::Shortcuts => {
            let cap = |k: &str| row().h(24.0).px(7.0).center().radius(6.0).fill(l.field).border(a(l.border, 0.7)).child(text(k, l.small * 0.92, l.text));
            let keys = |parts: &[&str]| row().gap(4.0).center_y().children(parts.iter().map(|k| cap(k)));
            let item = |desc: &str, parts: &[&str]| row().w_full().h(28.0).gap(10.0).center_y()
                .child(text(desc, l.small, a(l.text, 0.88)).grow(1.0).cut(Cut::End))
                .child(keys(parts));
            let group = |title: &str, rows: Vec<El>| col().w_full()
                .child(row().w_full().pb(6.0).child(l.t(title).bold()))
                .children(rows);

            let left_col = col().grow(1.0).gap(16.0)
                .child(group("视图与导航", vec![
                    item("图标 / 列表 / 分栏视图", &["Ctrl", "1/2/3"]),
                    item("预览侧栏", &["Alt", "P"]),
                    item("显示隐藏文件", &["Ctrl", "H"]),
                    item("放大 / 缩小 / 重置", &["Ctrl", "+/-/0"]),
                    item("后退 / 前进", &["Alt", "←/→"]),
                    item("上级目录", &["Backspace"]),
                    item("主目录", &["Alt", "Home"]),
                    item("聚焦地址栏 / 搜索", &["Ctrl", "L/F"]),
                    item("刷新", &["F5"]),
                    item("快捷键教程", &["F1"]),
                ]))
                .child(group("标签页与窗口", vec![
                    item("新建标签页", &["Ctrl", "T"]),
                    item("关闭标签页", &["Ctrl", "W"]),
                    item("切换标签页", &["Ctrl", "PgUp/Dn"]),
                    item("新建窗口", &["Ctrl", "N"]),
                    item("添加书签", &["Ctrl", "D"]),
                    item("退出并记住标签页", &["Ctrl", "Q"]),
                ]));

            let right_col = col().grow(1.0).gap(16.0)
                .child(group("文件与编辑", vec![
                    item("打开 / 进入", &["Enter"]),
                    item("全选", &["Ctrl", "A"]),
                    item("反选", &["Ctrl", "Shift", "I"]),
                    item("按名称选择", &["Ctrl", "S"]),
                    item("复制 / 剪切 / 粘贴", &["Ctrl", "C/X/V"]),
                    item("粘贴为链接", &["Ctrl", "Shift", "V"]),
                    item("粘贴剪贴板图片", &["Ctrl", "Alt", "V"]),
                    item("新建文件夹", &["Ctrl", "Shift", "N"]),
                    item("重命名 / 批量改名", &["F2"]),
                    item("移入回收站", &["Del"]),
                    item("永久删除", &["Shift", "Del"]),
                    item("撤销", &["Ctrl", "Z"]),
                    item("重做", &["Ctrl", "Shift", "Z"]),
                    item("属性", &["Alt", "Enter"]),
                    item("在此打开终端", &["Alt", "T"]),
                    item("对话框里选择按钮", &["←/→"]),
                    item("对话框里回答是 / 否", &["y/n"]),
                ]));

            let grid = row().w_full().gap(28.0)
                .child(left_col)
                .child(el().w(1.0).h_full().fill(a(l.border, 0.45)))
                .child(right_col);
            let half = |rows: &[(&str, &[&str])]| col().grow(1.0).children(rows.iter().map(|(d, k)| item(d, k)));
            let grid = col().w_full().gap(16.0).child(grid).child(el().h(1.0).w_full().fill(a(l.border, 0.45)))
                .child(col().w_full().child(row().w_full().pb(6.0).gap(10.0).center_y().child(l.t("只在分栏视图里").bold()).child(l.s("大写字母要按住 Shift")))
                    .child(row().w_full().gap(28.0).child(half(&[
                        ("下移 / 上移", &["j", "k"]), ("上级目录", &["h"]), ("进入 / 打开", &["l", "o"]), ("到开头 / 到末尾", &["g g", "G"]), ("滚动右侧预览", &["J", "K"]),
                        ("标记并下移", &["空格"]), ("可视模式：连续标记", &["v"]), ("退出可视、查找，取消标记", &["Esc"]),
                    ])).child(el().w(1.0)).child(half(&[
                        ("复制 / 剪切 / 粘贴", &["y", "x", "p"]), ("移入回收站", &["d"]), ("永久删除", &["D"]), ("撤销", &["u"]), ("新建文件，以 / 结尾为文件夹", &["a"]), ("重命名 / 批量改名", &["r"]),
                        ("在当前文件夹里查找", &["/"]), ("下一个 / 上一个结果", &["n", "N"]), ("显示隐藏文件", &["."]),
                    ]))));
            // All of it, as far as the window has room beside the title and the button.
            let sc = list("shortcuts", (s.ui.area[1] + s.ui.area[3] + foot(s) - 160.0).clamp(100.0, 560.0)).child(grid);
            ("快捷键".into(), vec![sc], vec![push("ok", "关闭", true, Act::Cancel)])
        }
        Dialog::About => {
            let icon = picture(s.icon(&["bowu", "system-file-manager", "folder"], 64.0), 64.0, [255; 4]);
            let v = vec![
                col().w_full().py(6.0).gap(8.0).center_x()
                    .child(icon)
                    .child(text("博物", l.size * 1.2, l.text).bold())
                    .child(row().px(10.0).py(2.0).radius(999.0).fill(l.field).child(l.s(format!("v{}", crate::cli::VERSION))))
                    .child(text("由 Rust 原生编写的极速文件管理器。", l.size, a(l.text, 0.78)).text_center().pt(4.0)),
            ];
            left = row().grow(1.0).child(
                lit(0, row().key("about-github").label("GitHub").h(36.0).px(14.0).gap(6.0).center().radius(10.0).fill(l.field).hover(l.hover).on_press(Act::OpenUrl(REPO))
                    .child(glyph(s, "github-symbolic", 15.0, l.text))
                    .child(text("GitHub", l.size, l.text)))
            );
            ("关于博物".into(), v, vec![push("ok", "关闭", true, Act::Cancel)])
        }
    };
    let dw: f32 = match d { Dialog::Shortcuts => 680.0, Dialog::About => 360.0, _ => 460.0 };
    let (mut buttons, mut keys) = (buttons, None);
    if at.is_some() {
        // The first one may be at the left.
        let (n, all) = (buttons.len(), answers(d).len());
        buttons = buttons.into_iter().enumerate().map(|(i, e)| lit(i + all - n, e)).collect();
        let words = l.s("←→ 选择   Enter 确定   Esc 取消").grow(1.0).cut(Cut::End);
        // Beside two buttons there's room for it.
        if all == 2 && n == 2 && room >= 460.0 { left = words; } else { keys = Some(row().w_full().child(words)); }
    }
    col().key("dialog").label(title.clone()).w(dw.min(room - 16.0)).padding(22.0).gap(14.0).radius(16.0).fill(l.menu).border(l.border).shadow(40.0).on_press(Act::Nothing)
        .child(l.t(title).bold().cut(Cut::Wrap(3))).children(body).children(keys).child(row().w_full().gap(8.0).center_y().child(left).children(buttons))
}

fn mode(m: u32) -> String {
    let s: String = (0..9).map(|i| if m >> (8 - i) & 1 == 1 { ['r', 'w', 'x'][i % 3] } else { '-' }).collect();
    format!("{s}（{:03o}）", m & 0o777)
}
