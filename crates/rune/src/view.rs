use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

use mifm_core::actions;
use mifm_core::apps;
use mifm_core::archive;
use mifm_core::custom;
use mifm_core::mime::describe;
use mifm_core::list::{Entry, SortBy};
use mifm_core::ops::Conflict;
use mifm_core::places::{Place, Target};
use mifm_core::theme::Rgba;
use rune::{Align, Anim, Color, Cx, DragItem, El, Family, GrowthSpec, Image, Phase, PointerButton, PointerPress, ScrollSpec, SurfaceFit, TextEdit, TextStyle, Transition, Tx, col, el, row, spacer, text, text_input};

use crate::keys;
use crate::menu::{self, Item, Menu};
use crate::prefs::ZOOM;
use crate::state::{App, Dialog, Job, Loc};

const SIDE: f32 = 188.0;
const PAD: f32 = 8.0;
const LIST_ROW: f32 = 30.0;

fn c(v: Rgba) -> Color { let b = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8; Color::srgba_u8(b(v[0]), b(v[1]), b(v[2]), b(v[3])) }

/// The user's GTK look, ready to draw with.
#[derive(Clone, Copy)]
struct Look { chrome: Color, view: Color, text: Color, dim: Color, accent: Color, accent_text: Color, menu: Color, border: Color, selected: Color, hover: Color, field: Color, font: TextStyle, bold: TextStyle, small: TextStyle }

fn look(s: &App) -> Look {
    let t = &s.theme;
    let (text, accent) = (c(t.text), c(t.accent));
    let family = Family::intern(&format!("{}", t.font));
    let f = |k: f32, w| TextStyle::new(t.font_size * k, w).family(family);
    Look { chrome: c(t.chrome), view: c(t.view), text, dim: text.alpha(0.6), accent, accent_text: c(t.accent_text), menu: c(t.menu), border: c(t.border), selected: c(t.selected), hover: text.alpha(0.07), field: text.alpha(0.1), font: f(1.0, 400.0), bold: f(1.0, 700.0), small: f(0.9, 400.0) }
}

fn picture(i: &Image, size: f32) -> El { el().size(size, size).pixels_fit(i.pixels(), SurfaceFit::Fit) }
/// Symbolic icons take the text's colour; an app's own icon keeps its colours.
fn glyph(s: &App, name: &str, size: f32, tint: Color) -> El {
    if name.is_empty() { return el().size(size, size); }
    if name.starts_with('/') { return picture(&s.images.file_scaled(name, size, s.scale.get()), size); }
    let plain = name.strip_suffix("-symbolic");
    let i = s.icon(&[name, plain.unwrap_or(name)], size);
    let e = picture(&i, size);
    if plain.is_some() { e.pixels_tint(tint) } else { e }
}

fn button(s: &App, l: &Look, key: &'static str, icon: &str, label: &str, on: bool, f: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    let e = row().key(key).label(label).size(34.0, 34.0).center().radius(10.0).child(glyph(s, icon, 16.0, if on { l.text } else { l.text.alpha(0.35) }));
    if on { e.hover(l.hover).on_press(f) } else { e }
}

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    s.scale.set(cx.env().scale.max(1.0));
    let l = look(s);
    let (w, h) = cx.window_size();
    let main = row().w_full().grow(1.0).min_h(0.0).child(sidebar(s, &l)).child(
        col().grow(1.0).min_w(0.0).h_full().child(tabs(s, &l)).child(files(s, &l, w - SIDE)).child(status(s, &l)));
    let mut root = col().key("root").w_full().h_full().fill(l.chrome)
        .on_any_press(|s: &mut App, b, _, _| if s.dialog.is_none() { match b { PointerButton::Back => s.back(), PointerButton::Forward => s.forward(), _ => {} } })
        .child(toolbar(s, &l)).child(main);
    if s.jobs_open { root = root.child(jobs(s, &l)); }
    if let Some(m) = &s.menu { root = root.child(menu_layer(s, &l, m, w, h)); }
    if let Some(d) = &s.dialog { root = root.child(dialog(s, &l, d)); }
    root
}

fn toolbar(s: &App, l: &Look) -> El {
    let t = s.tab();
    let up = matches!(&t.loc, Loc::Dir(p) if p.parent().is_some());
    let path = row().h(38.0).grow(1.0).min_w(0.0).px(12.0).gap(8.0).center_y().radius(12.0).fill(l.field)
        .child(if let Loc::Dir(p) = &t.loc {
            // The folder's own icon in colour, as in Thunar.
            let own = s.special.iter().find(|d| d.0 == *p).map(|d| d.1);
            picture(&s.icon(&own.into_iter().chain(["folder"]).collect::<Vec<_>>(), 16.0), 16.0)
        } else { glyph(s, match &t.loc { Loc::Trash => "user-trash-symbolic", Loc::Recent => "document-open-recent-symbolic", Loc::Net(_) => "network-workgroup-symbolic", Loc::Dir(_) => "folder-symbolic" }, 16.0, l.accent) })
        .child(text_input(&s.path, l.font).key("path").label("位置").single_line().grow(1.0).color(l.text)
            .on_edit(|s: &mut App| &mut s.path).on_submit(|s: &mut App, _| s.go_text())
            .on_input_key(|s: &mut App, ev, _| { if ev.key == rune::Key::Escape { let i = s.cur; s.switch(i); s.path.focused = false; true } else { false } }));
    let mut bar = row().h(54.0).w_full().px(8.0).gap(2.0).center_y()
        .child(button(s, l, "menu", "view-more-symbolic", "菜单", true, |s, _| s.menu = Some(Menu::new(8.0, 48.0, menu::main(s)))))
        .child(button(s, l, "back", "go-previous-symbolic", "后退", !t.back.is_empty(), |s, _| s.back()))
        .child(button(s, l, "forward", "go-next-symbolic", "前进", !t.forward.is_empty(), |s, _| s.forward()))
        .child(button(s, l, "up", "go-up-symbolic", "上一级", up, |s, _| s.up()))
        .child(button(s, l, "home", "go-home-symbolic", "主目录", true, |s, _| s.go(Loc::Dir(mifm_core::home()))))
        .child(el().w(4.0)).child(path);
    if let Some(q) = &t.search {
        bar = bar.child(el().w(4.0)).child(row().h(38.0).w(240.0).px(12.0).center_y().radius(12.0).fill(l.field).border(1.0, l.accent.alpha(0.5))
            .child(text_input(q, l.font).key("search").label("搜索").single_line().grow(1.0).color(l.text).placeholder("在这个文件夹里搜索", l.dim)
                .on_edit_opt(|s: &mut App| s.tab_mut().search.as_mut()).on_input_change(|s: &mut App, _| s.search())
                .on_submit(|s: &mut App, _| if s.tab().shown.len() == 1 { s.select_all(); s.open_chosen(false); })
                .on_input_key(|s: &mut App, ev, _| if ev.key == rune::Key::Escape { keys::stop_search(s); true } else { false })));
    }
    bar.child(button(s, l, "find", "edit-find-symbolic", "搜索", true, |s, _| if s.tab().search.is_some() { keys::stop_search(s) } else { keys::start_search(s) }))
}

fn heading(l: &Look, t: &str) -> El { row().h(34.0).pl(12.0).center_y().child(text(t).font(l.bold).color(l.text)) }

fn sidebar(s: &App, l: &Look) -> El {
    let mut v = col().w_full().pb(8.0);
    for (label, _, places) in s.sections() {
        let shown: Vec<&Place> = places.iter().filter(|p| !s.prefs.hide.contains(&p.key())).collect();
        if shown.is_empty() { continue; }
        v = v.child(heading(l, label)).children(shown.into_iter().map(|p| place(s, l, p)));
    }
    col().key("side").label("侧栏").w(SIDE).h_full().scroll(ScrollSpec::default()).child(v)
        .on_secondary_press(|s: &mut App, p: PointerPress, _| s.menu = Some(Menu::new(p.x, p.y, menu::sidebar(s))))
}

fn place(s: &App, l: &Look, p: &Place) -> El {
    let here = match (&p.target, &s.tab().loc) { (Target::Dir(a), Loc::Dir(b)) => a == b, (Target::Trash, Loc::Trash) | (Target::Recent, Loc::Recent) => true, (Target::Remote(a), Loc::Net(b)) => a == b, _ => false };
    let (t, t2, pm) = (p.target.clone(), p.target.clone(), p.clone());
    let mut e = row().key(format!("place-{:?}", p.target)).label(p.label.clone()).h(36.0).w_full().px(8.0).center_y().child(
        row().h(34.0).grow(1.0).min_w(0.0).pl(16.0).pr(4.0).gap(9.0).center_y().radius(10.0).fill(if here { l.accent.alpha(0.2) } else { Color::TRANSPARENT }).hover(if here { l.accent.alpha(0.2) } else { l.hover })
            .child(glyph(s, p.icon, 16.0, l.text))
            .child(text(p.label.clone()).font(l.font).color(l.text).grow(1.0).truncate())
            .child(match (&p.eject, &p.target) {
                (Some(d), Target::Dir(m)) => { let (d, m) = (d.clone(), m.clone()); row().key("eject").label("卸载").size(26.0, 26.0).center().radius(8.0).hover(l.hover).on_press(move |s: &mut App| s.eject(d.clone(), &m)).child(glyph(s, "media-eject-symbolic", 14.0, l.text)) }
                _ => el(),
            }))
        .on_press(move |s: &mut App| s.open_place(&t, false))
        .on_middle_press(move |s: &mut App| s.open_place(&t2, true))
        .on_secondary_press(move |s: &mut App, p: PointerPress, _| s.menu = Some(Menu::new(p.x, p.y, menu::place(&pm))));
    if let Target::Dir(d) = &p.target { let d = d.clone(); e = e.on_drop_files(move |s: &mut App, f, tx| s.dropped(f, d.clone(), tx)); }
    e
}

fn tabs(s: &App, l: &Look) -> El {
    if s.tabs.len() < 2 { return el(); }
    let mut r = row().w_full().h(42.0).pr(8.0).pb(4.0).gap(4.0);
    for (i, t) in s.tabs.iter().enumerate() {
        let on = i == s.cur;
        r = r.child(row().key(format!("tab-{}", t.id)).role("tab").label(t.loc.title()).grow(1.0).min_w(0.0).h_full().pl(14.0).pr(6.0).center_y().radius(10.0)
            .fill(if on { l.field } else { Color::TRANSPARENT }).hover(l.field)
            .on_press(move |s: &mut App| s.switch(i)).on_middle_press(move |s: &mut App, tx: &mut Tx| s.close_tab(i, tx))
            .child(text(t.loc.title()).font(l.font).color(l.text).grow(1.0).truncate())
            .child(row().key(format!("close-{}", t.id)).label("关闭标签页").size(26.0, 26.0).center().radius(8.0).hover(l.hover).on_press(move |s: &mut App, tx: &mut Tx| s.close_tab(i, tx)).child(glyph(s, "window-close-symbolic", 14.0, l.dim))));
    }
    r
}

fn status(s: &App, l: &Look) -> El {
    let t = s.tab();
    let sel: Vec<&Entry> = s.shown().filter(|e| t.selected.contains(&e.path)).collect();
    let all: Vec<&Entry> = if sel.is_empty() { s.shown().collect() } else { sel };
    let dirs = all.iter().filter(|e| e.is_dir).count();
    let (files, size) = (all.len() - dirs, all.iter().filter(|e| !e.is_dir).map(|e| e.size).sum::<u64>());
    // Counting over the network would take ages.
    let local = t.loc.real() && !all.iter().any(|e| mifm_core::remote::is_remote(&e.path));
    let mut p = vec![];
    if let Some(n) = s.said() { p.push(n.to_owned()); }
    if let ([e], false) = (&all[..], t.selected.is_empty()) { p.push(format!("“{}”", e.name)); 
        if !e.is_dir { p.push(mifm_core::human_size(size)); }
        else if local { p.push(s.folder_size().map_or("正在计算大小…".into(), |(b, n)| format!("{}，{n} 项", mifm_core::human_size(b)))); }
        p.push(describe(e.mime).into());
    }
    else {
        if !t.selected.is_empty() { p.push("已选中".into()); }
        if dirs > 0 { p.push(format!("{dirs} 个文件夹")); }
        if files > 0 { p.push(format!("{files} 个文件：{}", mifm_core::human_size(size))); }
        if !t.selected.is_empty() && dirs > 0 && local { p.push(s.folder_size().map_or("正在计算大小…".into(), |(b, _)| format!("共 {}", mifm_core::human_size(b + size)))); }
        if all.is_empty() { p.push(if t.loading { "正在读取…" } else { "没有文件" }.into()); }
    }
    if let Some(n) = t.free { p.push(format!("可用空间：{}", mifm_core::human_size(n))); }
    let mut r = row().h(30.0).w_full().pl(12.0).pr(12.0).gap(10.0).center_y().child(text(p.join("  |  ")).font(l.small).color(l.text.alpha(0.7)).grow(1.0).truncate());
    match &s.jobs[..] {
        [] => {}
        [j] => { r = r.child(text(done(j).map_or(j.label.into(), |f| format!("{} {:.0}%", j.label, f * 100.0))).font(l.small).color(l.text)).child(bar(l, done(j).unwrap_or(0.0), 90.0)).child(stop(s, l, j)); }
        all => {
            let f = all.iter().filter_map(done).sum::<f32>() / all.len() as f32;
            r = r.child(row().key("jobs").label("正在进行的任务").h(24.0).px(8.0).gap(8.0).center_y().radius(7.0).fill(if s.jobs_open { l.field } else { Color::TRANSPARENT }).hover(l.hover).on_press(|s: &mut App| s.jobs_open = !s.jobs_open)
                .child(text(format!("{} 个任务 {:.0}%", all.len(), f * 100.0)).font(l.small).color(l.text)).child(bar(l, f, 90.0)).child(glyph(s, if s.jobs_open { "go-down-symbolic" } else { "go-up-symbolic" }, 12.0, l.dim)));
        }
    }
    r
}

/// How far a job is, once that's known.
fn done(j: &Job) -> Option<f32> {
    let (done, total) = (j.progress.done.load(Relaxed), j.progress.total.load(Relaxed));
    (total > 0).then(|| (done as f32 / total as f32).min(1.0))
}

fn bar(l: &Look, f: f32, w: f32) -> El { el().size(w, 5.0).radius(2.5).fill(l.field).child(el().size(w * f, 5.0).radius(2.5).fill(l.accent)) }

fn stop(s: &App, l: &Look, j: &Job) -> El {
    if done(j).is_none() { return el().size(22.0, 22.0); }
    let p = j.progress.clone();
    row().key(format!("cancel-{}", j.id)).label("取消").size(22.0, 22.0).center().radius(7.0).hover(l.hover).on_press(move |_: &mut App| p.cancel.store(true, Relaxed)).child(glyph(s, "window-close-symbolic", 13.0, l.text))
}

/// Every running job, above the status bar.
fn jobs(s: &App, l: &Look) -> El {
    const W: f32 = 320.0;
    let mut v = col().w_full().padding(6.0);
    for j in &s.jobs {
        let f = done(j);
        v = v.child(row().key(format!("job-{}", j.id)).w_full().px(10.0).py(7.0).gap(10.0).center_y()
            .child(col().grow(1.0).min_w(0.0).gap(6.0)
                .child(row().w_full().gap(8.0).child(text(format!("{} {}", j.label, j.what)).font(l.small).color(l.text).grow(1.0).min_w(0.0).truncate_middle()).child(text(f.map_or(String::new(), |f| format!("{:.0}%", f * 100.0))).font(l.small).color(l.dim)))
                .child(bar(l, f.unwrap_or(0.0), W - 64.0)))
            .child(stop(s, l, j)));
    }
    col().key("job-list").transition(Transition::none()).instant_changes().pin(None, None, Some(12.0), Some(36.0)).w(W).max_h(360.0).scroll(ScrollSpec::default()).radius(12.0).fill(l.menu).border(1.0, l.border).shadow(6.0, 24.0, Color::BLACK.alpha(0.4)).on_background_press(|_: &mut App| {}).child(v)
}

// The file area

/// Where every row is, so the rubber band and the layout agree.
pub struct Grid { cols: usize, cell: f32, icon: f32, line: f32, tops: Vec<f32> }

fn grid(s: &App, width: f32) -> Grid {
    let (icon, line) = (ZOOM[s.prefs.zoom], (s.theme.font_size * 1.3).round());
    let n = s.tab().shown.len();
    if s.prefs.list { return Grid { cols: 1, cell: width, icon: 20.0, line, tops: (0..=n).map(|i| i as f32 * LIST_ROW).collect() }; }
    let (cell, font) = (icon + 72.0, look(s).font.lh(line));
    let cols = (((width - PAD * 2.0) / cell).floor() as usize).max(1);
    let (mut tops, mut y) = (vec![PAD], PAD);
    let names: Vec<&Entry> = s.shown().collect();
    for r in names.chunks(cols) { y += icon + 14.0 + line * r.iter().map(|e| lines(&e.name, cell - 14.0, font, n < 2000)).max().unwrap_or(1) as f32; tops.push(y); }
    Grid { cols, cell, icon, line, tops }
}

/// How many lines a name takes, up to three. Folders with thousands of files get a generous guess,
/// since measuring them all would hold up the window.
fn lines(name: &str, width: f32, font: TextStyle, exact: bool) -> usize {
    let w: f32 = name.chars().map(|c| if c.is_ascii() { if c.is_ascii_uppercase() || "mw@%".contains(c) { 0.74 } else { 0.56 } } else { 1.0 }).sum::<f32>() * font.size;
    if w <= width { 1 }
    else if exact { rune::text::measure_lines_with(name, font, Some(width), rune::text::RichLayoutOptions::default().wrap_anywhere()).len().clamp(1, 3) }
    else { ((w / width * 1.12).ceil() as usize).clamp(2, 3) }
}

fn files(s: &App, l: &Look, width: f32) -> El {
    let g = grid(s, width - PAD);
    s.cols.set(g.cols);
    let t = s.tab();
    let (rows, total) = (g.tops.len() - 1, *g.tops.last().unwrap());
    let scroll = s.scroll.clone();
    let (cols, cell, icon, line, tops) = (g.cols, g.cell, g.icon, g.line, std::rc::Rc::new(g.tops));
    let (look, tp) = (*l, tops.clone());
    let list = s.prefs.list;
    let content = col().key("rows").w_full().growth(GrowthSpec::default()).virtual_rows(rows, if list { LIST_ROW } else { icon + 14.0 + line },
        |_: &App, i| format!("row-{i}").into(),
        move |s: &App, r| {
            if list { return s.shown().nth(r).map_or_else(el, |e| list_row(s, &look, e)); }
            let h = tp.get(r + 1).zip(tp.get(r)).map_or(0.0, |(b, a)| b - a);
            let t = s.tab();
            row().h(h).w_full().px(PAD).children(t.shown.iter().skip(r * cols).take(cols).map(|&i| cell_of(s, &look, &t.entries[i], cell, h, icon, line)))
        });
    let mut body = col().w_full().min_h(total + 40.0).pt(if list { 0.0 } else { PAD }).child(content);
    if let Some([x0, y0, x1, y1]) = s.band {
        body = body.child(el().absolute(x0.min(x1), y0.min(y1)).size((x1 - x0).abs(), (y1 - y0).abs()).fill(l.accent.alpha(0.2)).border(1.0, l.accent));
    }
    let area = col().key(format!("scroll-{}-{}", t.id, t.loc.text())).scroll(ScrollSpec::default()).grow(1.0).min_h(0.0).w_full().on_scroll_offset(move |p| scroll.set(p.offset[1])).child(body);
    let mut card = col().key("files").label("文件").grow(1.0).min_h(0.0).w_full().radius(14.0).clip_rounded(14.0).fill(l.view);
    if list { card = card.child(header(s, l)); }
    let head = if list { LIST_ROW } else { 0.0 };
    let over = s.drop_on.is_some() && s.drop_on == s.dir();
    card = card.child(area)
        .on_drag(move |s: &mut App, d, tx| {
            if tx.button() != PointerButton::Primary { return; }
            let off = s.scroll.get() - head;
            match d.phase {
                Phase::Down => { s.path.focused = false; s.band_base = if tx.mods().ctrl || tx.mods().shift { s.tab().selected.clone() } else { Default::default() }; s.tab_mut().selected = s.band_base.clone(); s.band = Some([d.x, d.y + off, d.x, d.y + off]); }
                Phase::Move => if let Some(b) = &mut s.band {
                    (b[2], b[3]) = (d.x, d.y + off);
                    let (x0, x1, y0, y1) = (b[0].min(b[2]), b[0].max(b[2]), b[1].min(b[3]), b[1].max(b[3]));
                    let hit = |i: usize| {
                        let r = i / cols;
                        let (Some(a), Some(z)) = (tops.get(r), tops.get(r + 1)) else { return false };
                        let x = if list { 0.0 } else { PAD + (i % cols) as f32 * cell };
                        let inset = if list { 0.0 } else { 8.0 };
                        x0 < x + cell - inset && x1 > x + inset && y0 < *z && y1 > *a
                    };
                    let mut sel = s.band_base.clone();
                    sel.extend(s.shown().enumerate().filter(|(i, _)| hit(*i)).map(|(_, e)| e.path.clone()));
                    s.tab_mut().selected = sel;
                },
                Phase::Up => s.band = None,
            }
        })
        .on_secondary_press(|s: &mut App, p: PointerPress, tx| s.background_menu(p.x, p.y, tx))
        .on_drop_files(|s: &mut App, f, tx| if let Some(d) = s.dir() { s.dropped(f, d, tx); })
        .on_drop_hover(|s: &mut App, on, _| s.drop_on = if on { s.dir() } else { None });
    if over { card = card.border(2.0, l.accent.alpha(0.6)); }
    if let Some(e) = &t.error { card = card.child(notice(l, &format!("打不开这个文件夹：{e}"))); }
    else if t.shown.is_empty() && !t.loading { card = card.child(notice(l, if t.search.as_ref().is_some_and(|q| !q.text.is_empty()) { "没有找到" } else if t.loc == Loc::Trash { "回收站是空的" } else if t.loc == Loc::Recent { "没有最近访问的文件" } else if matches!(&t.loc, Loc::Net(u) if u.starts_with("network:")) { "没有发现网络上的电脑。可以在路径栏输入地址，例如 smb://192.168.0.1/" } else { "文件夹是空的" })); }
    row().w_full().grow(1.0).min_h(0.0).pr(8.0).child(card)
}

fn notice(l: &Look, t: &str) -> El { row().pin(Some(20.0), Some(60.0), Some(20.0), None).justify_center().child(text(t.to_owned()).font(l.font).color(l.dim).wrap()) }

fn drag_item(s: &App, p: &Path) -> Option<DragItem> {
    if !s.tab().loc.real() { return None; }
    let v = if s.tab().selected.contains(p) { s.chosen_paths() } else { vec![p.to_owned()] };
    Some(v.into_iter().fold(DragItem::new(), |d, p| d.file(p)).allow_move().within_app())
}

/// What every file does, however it's drawn.
fn wire(e: El, f: &Entry) -> El {
    let p: [PathBuf; 7] = std::array::from_fn(|_| f.path.clone());
    let [a, b, d, m, g, k, h] = p;
    let (open, dir) = (f.clone(), f.is_dir);
    let mut e = e.role("option").label(f.name.clone())
        .on_press(move |s: &mut App, tx: &mut Tx| { s.path.focused = false; let m = tx.mods(); s.click(&a, m.ctrl, m.shift) })
        .on_double_press(move |s: &mut App, tx: &mut Tx| if !tx.mods().ctrl && !tx.mods().shift { s.open(&open, false) })
        .on_middle_press(move |s: &mut App| if dir && matches!(s.tab().loc, Loc::Dir(_)) { let c = s.cur; s.open_tab(Loc::Dir(b.clone())); s.switch(c); })
        .on_secondary_press(move |s: &mut App, p: PointerPress, _| { if !s.tab().selected.contains(&d) { s.click(&d, false, false); } s.menu = Some(Menu::new(p.x, p.y, menu::files(s))); })
        .drag_out(move |s: &App| drag_item(s, &m))
        .on_drag_start(move |s: &mut App, _: &mut Tx| { s.dragging = true; if !s.tab().selected.contains(&g) { s.click(&g, false, false); } })
        .on_drag_end(|s: &mut App, _, _| s.dragging = false);
    if dir {
        e = e.on_drop_files(move |s: &mut App, f, tx| if !f.contains(&k) { s.dropped(f, k.clone(), tx) })
            .on_drop_hover(move |s: &mut App, on, _| s.drop_on = on.then(|| h.clone()));
    }
    e
}

fn file_picture(s: &App, f: &Entry, size: f32) -> El {
    let pic = match s.thumb(f) { Some(t) => picture(&t, size), None => picture(&s.file_icon(f, size), size) };
    if !f.is_link { return pic; }
    let k = (size * 0.3).clamp(9.0, 24.0);
    el().size(size, size).child(pic).child(picture(&s.icon(&["emblem-symbolic-link"], k), k).pin(None, None, Some(0.0), Some(0.0)))
}

fn cell_of(s: &App, l: &Look, f: &Entry, w: f32, h: f32, icon: f32, line: f32) -> El {
    let on = s.tab().selected.contains(&f.path);
    let drop = s.drop_on.as_ref() == Some(&f.path);
    let faded = s.cut.contains(&f.path) || f.hidden();
    let e = col().key(format!("file-{}", f.path.display())).w(w).h(h).px(4.0).py(1.0).child(
        col().w_full().grow(1.0).pt(4.0).gap(5.0).items_center().radius(10.0).fill(if on || drop { l.selected } else { Color::TRANSPARENT }).hover(if on { l.selected } else { l.hover })
            .child(file_picture(s, f, icon).opacity(if faded { 0.5 } else { 1.0 }))
            .child(text(f.name.clone()).font(l.font.lh(line)).color(l.text).w(w - 14.0).align(Align::Center).wrap_anywhere().max_lines(3)));
    wire(e, f)
}

fn when(t: Option<std::time::SystemTime>) -> String {
    t.and_then(|t| jiff::Timestamp::try_from(t).ok()).map(|t| t.to_zoned_datetime(jiff::tz::TimeZone::system()).strftime("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

fn header(s: &App, l: &Look) -> El {
    let cell = |t: &str, by: SortBy, w: Option<f32>| {
        let mark = if s.prefs.sort == by { if s.prefs.desc { " ▾" } else { " ▴" } } else { "" };
        let e = row().key(format!("sort-{t}")).h_full().px(8.0).center_y().hover(l.hover).on_press(move |s: &mut App| s.sort_by(by)).child(text(format!("{t}{mark}")).font(l.small).color(l.dim));
        match w { Some(w) => e.w(w), None => e.grow(1.0).min_w(0.0) }
    };
    row().w_full().h(LIST_ROW).pl(30.0).pr(8.0).child(cell("名称", SortBy::Name, None)).child(cell("大小", SortBy::Size, Some(100.0))).child(cell("类型", SortBy::Type, Some(170.0))).child(cell("修改时间", SortBy::Modified, Some(150.0)))
}

fn list_row(s: &App, l: &Look, f: &Entry) -> El {
    let on = s.tab().selected.contains(&f.path) || s.drop_on.as_ref() == Some(&f.path);
    let small = |t: String, w| row().w(w).px(8.0).child(text(t).font(l.small).color(l.dim).grow(1.0).truncate());
    // A search shows where each result is.
    let name = match (&s.tab().search, &s.tab().loc) { (Some(q), Loc::Dir(d)) if !q.text.is_empty() => f.path.strip_prefix(d).unwrap_or(&f.path).display().to_string(), _ => f.name.clone() };
    let e = row().key(format!("file-{}", f.path.display())).w_full().h(LIST_ROW).pl(10.0).pr(8.0).center_y().fill(if on { l.selected } else { Color::TRANSPARENT }).hover(if on { l.selected } else { l.hover })
        .child(file_picture(s, f, 20.0).opacity(if s.cut.contains(&f.path) || f.hidden() { 0.5 } else { 1.0 }))
        .child(row().grow(1.0).min_w(0.0).px(8.0).child(text(name).font(l.font).color(l.text).grow(1.0).truncate_middle()))
        .child(small(if f.is_dir { String::new() } else { mifm_core::human_size(f.size) }, 100.0)).child(small(describe(f.mime).into(), 170.0)).child(small(when(f.modified), 150.0));
    wire(e, f)
}

// The context menu

const ITEM: f32 = 32.0;
const LINE: f32 = 9.0;
fn height(v: &[Item]) -> f32 { v.iter().map(|i| if matches!(i, Item::Line) { LINE } else { ITEM }).sum::<f32>() + 12.0 }

fn menu_layer(s: &App, l: &Look, m: &Menu, w: f32, h: f32) -> El {
    const W: f32 = 270.0;
    let (x, y) = (m.x.min(w - W - 4.0).max(4.0), m.y.min(h - height(&m.items) - 4.0).max(4.0));
    let mut e = el().key(format!("menu-layer-{}", m.id)).transition(Transition::none()).mount_whole().hover_motion_within(Anim::INSTANT, Anim::INSTANT).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_background_press(|s: &mut App| s.menu = None).on_secondary_press(|s: &mut App, _: PointerPress, _| s.menu = None)
        .child(panel(s, l, &m.items, x, y, W, h, m.sub, true, format!("menu-{}", m.id)));
    if let Some(i) = m.sub && let Some(Item::Sub { items, .. }) = m.items.get(i) {
        let top = y + height(&m.items[..i]) - 12.0;
        let sx = if x + W * 2.0 - 4.0 < w { x + W - 4.0 } else { (x - W + 4.0).max(4.0) };
        e = e.child(panel(s, l, items, sx, top.min(h - height(items) - 4.0).max(4.0), W, h, None, false, format!("sub-{}-{i}", m.id)));
    }
    e
}

#[allow(clippy::too_many_arguments)]
fn panel(s: &App, l: &Look, items: &[Item], x: f32, y: f32, w: f32, h: f32, open: Option<usize>, top: bool, key: String) -> El {
    let mut v = col().w_full().padding(6.0);
    for (i, it) in items.iter().enumerate() {
        let base = |label: &str, icon: &str, on: bool| row().key(format!("item-{top}-{i}")).role("menuitem").label(label.to_owned()).h(ITEM).w_full().px(10.0).gap(10.0).center_y().radius(8.0)
            .child(glyph(s, icon, 16.0, if on { l.text } else { l.text.alpha(0.4) })).child(text(label.to_owned()).font(l.font).color(if on { l.text } else { l.text.alpha(0.4) }).grow(1.0).truncate());
        v = v.child(match it {
            Item::Line => col().h(LINE).w_full().justify_center().child(el().h(1.0).w_full().fill(l.border.alpha(0.6))),
            Item::Do { label, icon, hint, cmd, on } => {
                let (label, icon, hint): (&str, &str, &str) = if s.shift && matches!(cmd, menu::Cmd::Trash) { ("永久删除…", "edit-delete-symbolic", "Shift+Delete") } else { (label, icon, hint) };
                let e = base(label, icon, *on).child(text(hint.to_owned()).font(l.small).color(l.dim)).on_hover(move |s: &mut App| if top && let Some(m) = &mut s.menu { m.sub = None; });
                let cmd = cmd.clone();
                if *on { e.hover(l.text.alpha(0.1)).press(l.accent.alpha(0.35)).press_motion(Anim::INSTANT, Anim::INSTANT).on_press(move |s: &mut App, tx: &mut Tx| menu::run(s, cmd.clone(), tx)) } else { e.on_background_press(|_: &mut App| {}) }
            }
            Item::Sub { label, icon, .. } => base(label, icon, true).child(glyph(s, "go-next-symbolic", 12.0, l.dim)).fill(if open == Some(i) { l.text.alpha(0.1) } else { Color::TRANSPARENT }).hover(l.text.alpha(0.1))
                .on_hover(move |s: &mut App| if let Some(m) = &mut s.menu { m.sub = Some(i); }).on_press(move |s: &mut App| if let Some(m) = &mut s.menu { m.sub = Some(i); }),
        });
    }
    let e = col().key(key).transition(Transition::none()).mount_whole().instant_changes().role("menu").absolute(x, y).w(w).radius(12.0).fill(l.menu).border(1.0, l.border).shadow(6.0, 24.0, Color::BLACK.alpha(0.4)).on_background_press(|_: &mut App| {});
    if height(items) > h - 8.0 { e.h(h - 8.0).child(col().grow(1.0).min_h(0.0).w_full().scroll(ScrollSpec::default()).child(v)) } else { e.child(v) }
}

// Dialogs

fn dialog(s: &App, l: &Look, d: &Dialog) -> El {
    let push = |key: &'static str, label: &str, main: bool, f: fn(&mut App)| row().key(key).label(label.to_owned()).h(36.0).px(18.0).center().radius(10.0).fill(if main { l.accent } else { l.field }).hover(if main { l.accent.alpha(0.85) } else { l.text.alpha(0.16) })
        .on_press(f).child(text(label.to_owned()).font(l.font).color(if main { l.accent_text } else { l.text }));
    let para = |t: String| text(t).font(l.font).color(l.text.alpha(0.8)).wrap_anywhere();
    let field = |e: &TextEdit, hint: &str| row().w_full().h(38.0).px(12.0).center_y().radius(10.0).fill(l.field).child(text_input(e, l.font).key("dialog-field").label("名称").single_line().grow(1.0).color(l.text).placeholder(hint.to_owned(), l.dim)
        .on_edit_opt(|s: &mut App| match &mut s.dialog { Some(Dialog::Rename(_, e) | Dialog::NewDir(e) | Dialog::NewFile(e, _) | Dialog::OpenWith { filter: e, .. }) => Some(e), _ => None })
        .on_submit(|s: &mut App, _| if !matches!(s.dialog, Some(Dialog::OpenWith { .. })) { s.confirm(); })
        .on_input_key(|s: &mut App, ev, _| if ev.key == rune::Key::Escape { s.cancel(); true } else { false }));
    // Red words on a plain button: clearly the dangerous one, without inviting the click.
    let red = if l.view.luminance() < 0.3 { Color::srgb(0xff8a80) } else { Color::srgb(0xb3261e) };
    let danger = |label: &str| row().key("ok").label(label.to_owned()).h(36.0).px(18.0).center().radius(10.0).fill(l.field).hover(red.alpha(0.2)).on_press(App::confirm).child(text(label.to_owned()).font(l.font).color(red));
    let cancel = || push("cancel", "取消", false, App::cancel);
    let names = |v: &[PathBuf]| if let [p] = v { format!("“{}”", p.file_name().unwrap_or_default().to_string_lossy()) } else { format!("选中的 {} 项", v.len()) };
    let (title, body, buttons): (String, Vec<El>, Vec<El>) = match d {
        Dialog::Message(t, b) => (t.clone(), vec![para(b.clone())], vec![push("ok", "知道了", true, App::cancel)]),
        Dialog::Rename(_, e) => ("重命名".into(), vec![field(e, "")], vec![cancel(), push("ok", "重命名", true, App::confirm)]),
        Dialog::Batch { paths, find, with } => {
            let new = crate::state::batch_names(paths, &find.text, &with.text);
            let input = |e: &TextEdit, key: &'static str, hint: &str, second: bool| row().w_full().h(38.0).px(12.0).center_y().radius(10.0).fill(l.field).child(text_input(e, l.font).key(key).label(hint.to_owned()).single_line().grow(1.0).color(l.text).placeholder(hint.to_owned(), l.dim)
                .on_edit_opt(move |s: &mut App| match &mut s.dialog { Some(Dialog::Batch { find, with, .. }) => Some(if second { with } else { find }), _ => None })
                .on_submit(|s: &mut App, _| s.confirm()).on_input_key(|s: &mut App, ev, _| if ev.key == rune::Key::Escape { s.cancel(); true } else { false }));
            let mut v = col().w_full().gap(4.0);
            for (p, n) in paths.iter().zip(&new) {
                let old = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let same = old == *n;
                v = v.child(row().w_full().gap(8.0).child(text(old).font(l.small).color(l.dim).w(196.0).truncate_middle()).child(text(n.clone()).font(l.small).color(if same { l.dim } else { l.text }).grow(1.0).min_w(0.0).truncate_middle()));
            }
            (format!("重命名 {} 项", paths.len()), vec![input(find, "find-field", "查找（留空则整个改名）", false), input(with, "with-field", "替换为", true),
                para("可以用 {n} 表示序号；查找留空时，{name} 表示原来的名称，扩展名不变。".into()),
                col().key("preview").w_full().max_h(220.0).scroll(ScrollSpec::default()).child(v)], vec![cancel(), push("ok", "重命名", true, App::confirm)])
        }
        Dialog::NewDir(e) => ("新建文件夹".into(), vec![field(e, "")], vec![cancel(), push("ok", "创建", true, App::confirm)]),
        Dialog::NewFile(e, _) => ("新建文件".into(), vec![field(e, "")], vec![cancel(), push("ok", "创建", true, App::confirm)]),
        Dialog::Delete(v) => (format!("永久删除{}？", names(v)), vec![para("删除后无法恢复。".into())], vec![cancel(), danger("永久删除")]),
        Dialog::Select(e) => ("按名称选择".into(), vec![input(l, e, "pattern", "例如 *.jpg;*.png", |d| if let Dialog::Select(e) = d { Some(e) } else { None }), para("* 代表任意文字，? 代表一个字，多个条件用分号隔开。".into())], vec![cancel(), push("ok", "选择", true, App::confirm)]),
        Dialog::NameBookmark(_, e) => ("改显示名称".into(), vec![input(l, e, "bookmark", "留空则用文件夹的名称", |d| if let Dialog::NameBookmark(_, e) = d { Some(e) } else { None }), para("只改侧栏里显示的名称，文件夹本身不变。".into())], vec![cancel(), push("ok", "确定", true, App::confirm)]),
        Dialog::Info(name, v) => (name.clone(), v.iter().map(|(k, t)| row().w_full().gap(12.0).child(text(*k).font(l.font).color(l.dim).w(60.0)).child(text(t.clone()).font(l.font).color(l.text).grow(1.0).min_w(0.0).wrap_anywhere())).collect(), vec![push("ok", "关闭", true, App::cancel)]),
        Dialog::Unlock { paths, password, wrong, .. } => {
            let t = if *wrong { "密码不对，请再试一次。" } else { "这个压缩包有密码。" };
            (format!("解压{}", names(paths)), vec![para(t.into()), input(l, password, "password", "密码", |d| if let Dialog::Unlock { password, .. } = d { Some(password) } else { None })], vec![cancel(), push("ok", "解压", true, App::confirm)])
        }
        Dialog::Archive { paths, name, format, password } => {
            let mut chips = row().w_full().gap(6.0);
            for i in archive::formats() {
                let on = i == *format;
                chips = chips.child(row().key(format!("format-{i}")).label(archive::FORMATS[i].0).checked(on).h(32.0).px(13.0).center().radius(9.0).fill(if on { l.accent } else { l.field }).hover(if on { l.accent } else { l.text.alpha(0.16) })
                    .child(text(archive::FORMATS[i].0).font(l.font).color(if on { l.accent_text } else { l.text })).on_press(move |s: &mut App| if let Some(Dialog::Archive { format, .. }) = &mut s.dialog { *format = i; }));
            }
            let mut v = vec![input(l, name, "archive-name", "名称", |d| if let Dialog::Archive { name, .. } = d { Some(name) } else { None }), chips, para(archive::FORMATS[*format].1.into())];
            if archive::FORMATS[*format].2 { v.push(input(l, password, "archive-password", "密码（可以不填）", |d| if let Dialog::Archive { password, .. } = d { Some(password) } else { None })); }
            (format!("把{}打成压缩包", names(paths)), v, vec![cancel(), push("ok", "创建", true, App::confirm)])
        }
        Dialog::Actions => {
            let mut v = col().w_full().gap(2.0);
            let n = s.custom.len();
            for (i, a) in s.custom.iter().enumerate() {
                v = v.child(row().key(format!("action-{i}")).label(a.name.clone()).w_full().h(46.0).pl(10.0).pr(4.0).gap(4.0).center_y().radius(8.0).hover(l.hover).on_press(move |s: &mut App| s.edit_action(Some(i)))
                    .child(col().grow(1.0).min_w(0.0).child(text(a.name.clone()).font(l.font).color(l.text).truncate()).child(text(a.command.clone()).font(l.small).color(l.dim).truncate()))
                    .child(button(s, l, "up", "go-up-symbolic", "上移", i > 0, move |s, _| { s.custom.swap(i, i - 1); s.save_actions(); }))
                    .child(button(s, l, "down", "go-down-symbolic", "下移", i + 1 < n, move |s, _| { s.custom.swap(i, i + 1); s.save_actions(); }))
                    .child(button(s, l, "remove", "edit-delete-symbolic", "删除", true, move |s, _| { s.custom.remove(i); s.save_actions(); })));
            }
            let body = if n == 0 { para("把自己的命令加进右键菜单。还没有添加。".into()) } else { col().key("actions").w_full().max_h(360.0).scroll(ScrollSpec::default()).child(v) };
            ("自定义动作".into(), vec![body], vec![push("cancel", "关闭", false, App::cancel), push("add", "添加…", true, |s| s.edit_action(None))])
        }
        Dialog::EditAction { at, action, fields, error } => {
            const HINTS: [(&str, &str, &str); 5] = [("a-name", "名称", "右键菜单里显示的名称"), ("a-command", "命令", "例如 gimp %F"), ("a-patterns", "文件名", "例如 *.jpg;*.png，* 表示全部"), ("a-range", "数量", "例如 2-5，留空则不限"), ("a-submenu", "子菜单", "留空则直接放在菜单里")];
            let mut v: Vec<El> = (0..5).map(|i| row().w_full().gap(10.0).center_y().child(text(HINTS[i].1).font(l.font).color(l.dim).w(52.0))
                .child(input(l, &fields[i], HINTS[i].0, HINTS[i].2, move |d| if let Dialog::EditAction { fields, .. } = d { Some(&mut fields[i]) } else { None }).grow(1.0).min_w(0.0))).collect();
            v.insert(2, para("%f 选中的文件，%F 选中的全部文件，%d 所在文件夹，%n 文件名，%u 网址形式。大写表示全部。".into()));
            v.push(text("在选中这些时显示").font(l.font).color(l.dim));
            for r in [0..3, 3..6] {
                v.push(row().w_full().children(r.map(|i| check(s, l, custom::TYPES[i].0, custom::TYPES[i].1, action.types[i]).w(138.0).on_press(move |s: &mut App| if let Some(Dialog::EditAction { action, .. }) = &mut s.dialog { action.types[i] = !action.types[i]; }))));
            }
            if !error.is_empty() { v.push(text(*error).font(l.font).color(red)); }
            (if at.is_some() { "编辑动作" } else { "添加动作" }.into(), v, vec![cancel(), push("ok", "保存", true, App::confirm)])
        }
        Dialog::EmptyTrash => ("清空回收站？".into(), vec![para(if s.tab().loc == Loc::Trash { format!("里面的 {} 项会被永久删除，无法恢复。", s.trash_count()) } else { "里面的所有文件会被永久删除，无法恢复。".into() })], vec![cancel(), danger("清空")]),
        Dialog::Conflict { sources, dir, names, .. } => {
            fn pick(s: &mut App, how: Conflict) { if let Some(Dialog::Conflict { kind, sources, dir, .. }) = s.dialog.take() { s.start(kind, sources, dir, how); } }
            let place = Loc::Dir(dir.clone()).title();
            let (title, mut body) = if let [n] = &names[..] { (format!("“{n}”已存在"), vec![para(format!("“{place}”里已有同名的项目。"))]) } else {
                let more = if names.len() > 5 { format!("\n还有 {} 项", names.len() - 5) } else { String::new() };
                (format!("{} 项已存在", names.len()), vec![para(format!("“{place}”里已有这些同名的项目：")), para(format!("{}{more}", names.iter().take(5).cloned().collect::<Vec<_>>().join("\n")))])
            };
            body.push(para("替换：原有的移到回收站\n都保留：自动重命名添加编号".into()));
            let mut b = vec![cancel()];
            // With a single file, skipping is the same as cancelling.
            if sources.len() > 1 { b.push(push("skip", "跳过同名的", false, |s| pick(s, Conflict::Skip))); }
            b.extend([push("both", "都保留", false, |s| pick(s, Conflict::KeepBoth)), push("replace", "替换", false, |s| pick(s, Conflict::Replace))]);
            (title, body, b)
        }
        Dialog::Login { uri, user, password, wrong } => {
            let input = |e: &TextEdit, key: &'static str, hint: &'static str, second: bool| {
                let t = text_input(e, l.font).key(key).label(hint).single_line().grow(1.0).color(l.text).placeholder(hint, l.dim)
                    .on_edit_opt(move |s: &mut App| match &mut s.dialog { Some(Dialog::Login { user, password, .. }) => Some(if second { password } else { user }), _ => None })
                    .on_submit(|s: &mut App, _| s.confirm()).on_input_key(|s: &mut App, ev, _| if ev.key == rune::Key::Escape { s.cancel(); true } else { false });
                row().w_full().h(38.0).px(12.0).center_y().radius(10.0).fill(l.field).child(if second { t.secure() } else { t })
            };
            ("需要登录".into(), vec![para(if *wrong { format!("用户名或密码不对：{uri}") } else { uri.clone() }), input(user, "user", "用户名", false), input(password, "password", "密码", true)], vec![cancel(), push("ok", "连接", true, App::confirm)])
        }
        Dialog::OpenWith { mime, filter, default, .. } => {
            let q = filter.text.to_lowercase();
            let mut v = col().w_full();
            for a in s.apps.iter().filter(|a| a.name.to_lowercase().contains(&q) || a.id.to_lowercase().contains(&q)) {
                let b = a.clone();
                v = v.child(row().key(format!("app-{}", a.id)).label(a.name.clone()).h(38.0).w_full().px(10.0).gap(10.0).center_y().radius(8.0).hover(l.hover).child(glyph(s, &a.icon, 24.0, l.text)).child(text(a.name.clone()).font(l.font).color(l.text).grow(1.0).truncate())
                    .on_press(move |s: &mut App| if let Some(Dialog::OpenWith { paths, mime, default, .. }) = s.dialog.take() {
                        let r = apps::open_with(&b, &paths).and_then(|()| if default { apps::set_default(&b, mime) } else { Ok(()) });
                        s.report(r);
                    }));
            }
            let check = check(s, l, "default", &format!("以后都用它打开 {mime}"), *default).on_press(|s: &mut App| if let Some(Dialog::OpenWith { default, .. }) = &mut s.dialog { *default = !*default; });
            ("选择程序".into(), vec![field(filter, "搜索程序"), col().key("apps").w_full().h(320.0).scroll(ScrollSpec::default()).child(v), check], vec![cancel()])
        }
        Dialog::Properties { entries, size, .. } => {
            let line = |k: &str, v: String| row().w_full().gap(12.0).child(text(k.to_owned()).font(l.font).color(l.dim).w(84.0)).child(text(v).font(l.font).color(l.text).grow(1.0).min_w(0.0).shrink().wrap_anywhere());
            let total = size.map_or("正在计算…".into(), |(b, n)| if n > 1 { format!("{}，共 {n} 项", mifm_core::human_size(b)) } else { format!("{}（{b} 字节）", mifm_core::human_size(b)) });
            let mut v = vec![];
            if let [e] = &entries[..] {
                v.push(row().w_full().justify_center().child(file_picture(s, e, 64.0)));
                v.extend([line("名称", e.name.clone()), line("类型", if e.is_dir { "文件夹".into() } else { format!("{}（{}）", describe(e.mime), e.mime) }), line("位置", e.path.parent().unwrap_or(&e.path).display().to_string())]);
                if e.is_link && let Ok(t) = std::fs::read_link(&e.path) { v.push(line("链接到", t.display().to_string())); }
                v.extend([line("大小", total), line("修改时间", when(e.modified)), line("所有者", actions::owner(&e.path)), line("权限", mode(e.mode))]);
                if s.tab().loc != Loc::Trash {
                    v.push(el().h(1.0).w_full().fill(l.border.alpha(0.6)));
                    for (key, who, shift) in [("owner", "所有者", 6), ("group", "群组", 3), ("others", "其他人", 0)] {
                        let now = [0, 4, 6].iter().position(|b| e.mode >> shift & 6 == *b);
                        let mut r = row().h(32.0).padding(3.0).gap(2.0).radius(10.0).fill(l.field);
                        for (i, t) in ["不能访问", "只读", "可读写"].into_iter().enumerate() {
                            let (on, dir) = (now == Some(i), e.is_dir);
                            r = r.child(row().key(format!("{key}-{i}")).label(format!("{who}：{t}")).checked(on).w(88.0).h_full().center().radius(7.0).fill(if on { l.selected } else { Color::TRANSPARENT }).hover(if on { l.selected } else { l.hover })
                                .child(text(t).font(l.small).color(if on { l.text } else { l.dim })).on_press(move |s: &mut App| s.set_mode(|m| actions::access(m, shift, i, dir))));
                        }
                        v.push(row().w_full().gap(12.0).center_y().child(text(who).font(l.font).color(l.dim).w(84.0)).child(r));
                    }
                    // Whoever may read it may then run it.
                    if !e.is_dir { v.push(row().w_full().pl(96.0).child(check(s, l, "exec", "可以作为程序运行", e.mode & 0o111 != 0).on_press(|s: &mut App| s.set_mode(|m| if m & 0o111 != 0 { m & !0o111 } else { m | ((m & 0o444) >> 2) })))); }
                }
            } else { v.extend([line("选中", format!("{} 项", entries.len())), line("大小", total)]); }
            ("属性".into(), v, vec![push("ok", "关闭", true, App::cancel)])
        }
    };
    let card = col().key("dialog").role("dialog").label(title.clone()).modal(true, |s: &mut App| s.cancel()).w(460.0).padding(22.0).gap(14.0).radius(16.0).fill(l.menu).border(1.0, l.border).shadow(10.0, 40.0, Color::BLACK.alpha(0.5))
        .child(text(title).font(l.bold).color(l.text)).children(body).child(row().w_full().gap(8.0).child(spacer()).children(buttons));
    el().key("scrim").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().fill(Color::BLACK.alpha(0.35)).child(card)
}

/// A text field of the open dialog; `get` finds what it edits.
fn input(l: &Look, e: &TextEdit, key: &'static str, hint: &'static str, get: impl Fn(&mut Dialog) -> Option<&mut TextEdit> + 'static) -> El {
    let t = text_input(e, l.font).key(key).label(hint).single_line().grow(1.0).color(l.text).placeholder(hint, l.dim)
        .on_edit_opt(move |s: &mut App| s.dialog.as_mut().and_then(&get))
        .on_submit(|s: &mut App, _| s.confirm()).on_input_key(|s: &mut App, ev, _| if ev.key == rune::Key::Escape { s.cancel(); true } else { false });
    row().w_full().h(38.0).px(12.0).center_y().radius(10.0).fill(l.field).child(if key.ends_with("password") { t.secure() } else { t })
}

fn check(s: &App, l: &Look, key: &'static str, label: &str, on: bool) -> El {
    let mark = el().size(20.0, 20.0).center().radius(6.0).fill(if on { l.accent } else { l.field });
    row().key(key).label(label.to_owned()).checked(on).gap(10.0).center_y().child(if on { mark.child(glyph(s, "object-select-symbolic", 14.0, l.accent_text)) } else { mark }).child(text(label.to_owned()).font(l.font).color(l.text))
}

fn mode(m: u32) -> String {
    let s: String = (0..9).map(|i| if m >> (8 - i) & 1 == 1 { ['r', 'w', 'x'][i % 3] } else { '-' }).collect();
    format!("{s}（{:03o}）", m & 0o777)
}
