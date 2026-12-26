//! The context menu: what it offers and what each item does.

use std::ffi::OsStr;
use std::path::PathBuf;

use mifm_core::actions::{self, Action};
use mifm_core::apps::{self, App as Program};
use mifm_core::list::SortBy;
use mifm_core::ops::Kind;
use mifm_core::places::{self, Place, Target};
use rune::{TextEdit, Tx};

use crate::state::{App, Dialog, Loc};

#[derive(Clone, Debug)]
pub enum Cmd {
    Open, OpenTabs, OpenWindow, OpenWith(Program), OtherApp, Cut, Copy, Paste(PathBuf), Link, Rename, Trash, Delete, Restore, EmptyTrash,
    NewDir, NewFile(Option<PathBuf>), Properties, DirProperties, SelectAll, Invert, Undo, Reload, Hidden, ListView, Sort(SortBy), Reverse, Zoom(isize),
    Extract, Archive, Bookmark(PathBuf), Unbookmark(PathBuf), Run(Action), Place(Target, bool), Eject(String, PathBuf), NewTab, NewWindow,
}

#[derive(Clone, Debug)]
pub enum Item { Do { label: String, icon: String, hint: &'static str, cmd: Cmd, on: bool }, Sub { label: String, icon: String, items: Vec<Item> }, Line }

pub struct Menu { /** Tells one opening from the next, so a new menu never slides over from the old one. */ pub id: u64, pub x: f32, pub y: f32, pub items: Vec<Item>, pub sub: Option<usize> }

fn item(label: &str, icon: &str, hint: &'static str, cmd: Cmd) -> Item { Item::Do { label: label.into(), icon: icon.into(), hint, cmd, on: true } }
fn off(i: Item, on: bool) -> Item { match i { Item::Do { label, icon, hint, cmd, .. } => Item::Do { label, icon, hint, cmd, on }, i => i } }
fn action(a: Action) -> Item { Item::Do { label: a.label.clone(), icon: a.icon.into(), hint: "", cmd: Cmd::Run(a), on: true } }

impl Menu {
    pub fn new(x: f32, y: f32, items: Vec<Item>) -> Self { 
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Menu { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), x, y, items, sub: None }
     }

    /// The clipboard check ends after the menu is up.
    pub fn add_paste(&mut self, v: Vec<Action>) {
        if let Some(i) = self.items.iter().position(|i| matches!(i, Item::Do { cmd: Cmd::Paste(_), .. })) {
            if self.sub.is_some_and(|s| s > i) { self.sub = self.sub.map(|s| s + v.len()); }
            self.items.splice(i + 1..i + 1, v.into_iter().map(action));
        }
    }
}

const ARCHIVES: [&str; 14] = ["application/zip", "application/x-compressed-tar", "application/x-xz-compressed-tar", "application/x-bzip-compressed-tar", "application/x-bzip2-compressed-tar", "application/x-zstd-compressed-tar", "application/x-tar", "application/vnd.rar", "application/x-7z-compressed", "application/gzip", "application/x-xz", "application/zstd", "application/x-cpio", "application/x-lzma-compressed-tar"];

fn view_items(s: &App) -> Item {
    let tick = |label: &str, on: bool, cmd| item(label, if on { "object-select-symbolic" } else { "" }, "", cmd);
    let p = &s.prefs;
    let mut v: Vec<Item> = [("名称", SortBy::Name), ("大小", SortBy::Size), ("类型", SortBy::Type), ("修改时间", SortBy::Modified)].into_iter().map(|(l, b)| tick(l, p.sort == b, Cmd::Sort(b))).collect();
    v.extend([Item::Line, tick("倒序", p.desc, Cmd::Reverse)]);
    Item::Sub { label: "排列".into(), icon: "view-sort-ascending-symbolic".into(), items: v }
}

/// For the empty space of a folder.
pub fn background(s: &App) -> Vec<Item> {
    if let Loc::Net(_) = s.tab().loc { return vec![item("重新载入", "view-refresh-symbolic", "F5", Cmd::Reload)]; }
    let Some(dir) = s.dir() else {
        return vec![off(item("清空回收站", "user-trash-symbolic", "", Cmd::EmptyTrash), !s.tab().entries.is_empty()), Item::Line, item("全选", "edit-select-all-symbolic", "Ctrl+A", Cmd::SelectAll)];
    };
    let mut templates = vec![item("空文件", "text-x-generic-symbolic", "", Cmd::NewFile(None))];
    if let Some((t, ..)) = s.special.iter().find(|d| d.1 == "folder-templates") {
        let mut v = mifm_core::list::list(t).unwrap_or_default();
        mifm_core::list::sort(&mut v, SortBy::Name, false);
        templates.extend(v.into_iter().filter(|e| !e.is_dir && !e.hidden()).map(|e| item(&e.name, "text-x-generic-symbolic", "", Cmd::NewFile(Some(e.path)))));
    }
    let mut v = vec![
        item("新建文件夹…", "folder-new-symbolic", "Ctrl+Shift+N", Cmd::NewDir),
        Item::Sub { label: "新建文件".into(), icon: "document-new-symbolic".into(), items: templates },
        Item::Line,
        item("粘贴", "edit-paste-symbolic", "Ctrl+V", Cmd::Paste(dir.clone())),
        Item::Line,
    ];
    v.extend(actions::actions(&dir, &[]).into_iter().map(action));
    v.extend([
        Item::Line, view_items(s),
        item(if s.prefs.list { "图标视图" } else { "列表视图" }, if s.prefs.list { "view-grid-symbolic" } else { "view-list-symbolic" }, if s.prefs.list { "Ctrl+1" } else { "Ctrl+2" }, Cmd::ListView),
        item(if s.prefs.hidden { "不显示隐藏文件" } else { "显示隐藏文件" }, "view-reveal-symbolic", "Ctrl+H", Cmd::Hidden),
        off(item("撤销", "edit-undo-symbolic", "Ctrl+Z", Cmd::Undo), !s.undo.is_empty()),
        Item::Line, item("属性…", "document-properties-symbolic", "Alt+Enter", Cmd::DirProperties),
    ]);
    v
}

/// For the selected files.
pub fn files(s: &App) -> Vec<Item> {
    let v = s.chosen();
    if let Loc::Net(_) = s.tab().loc { return vec![item("打开", "folder-open-symbolic", "Enter", Cmd::Open)]; }
    if s.tab().loc == Loc::Trash {
        return vec![item("还原", "edit-undo-symbolic", "", Cmd::Restore), item("永久删除…", "edit-delete-symbolic", "Delete", Cmd::Delete), Item::Line, item("属性…", "document-properties-symbolic", "Alt+Enter", Cmd::Properties)];
    }
    let (Some(first), Some(dir)) = (v.first(), s.dir()) else { return vec![] };
    let (dirs, one) = (v.iter().all(|e| e.is_dir), v.len() == 1);
    let mut m = vec![item("打开", "folder-open-symbolic", "Enter", Cmd::Open)];
    if dirs { m.extend([item("在新标签页中打开", "tab-new-symbolic", "", Cmd::OpenTabs), item("在新窗口中打开", "window-new-symbolic", "", Cmd::OpenWindow)]); }
    if v.iter().all(|e| e.mime == first.mime) {
        let mut w: Vec<Item> = apps::for_mime(&s.apps, first.mime).into_iter().take(12).map(|a| Item::Do { label: a.name.clone(), icon: a.icon.clone(), hint: "", cmd: Cmd::OpenWith(a.clone()), on: true }).collect();
        if !w.is_empty() { w.push(Item::Line); }
        w.push(item("其他程序…", "application-x-executable-symbolic", "", Cmd::OtherApp));
        m.push(Item::Sub { label: "打开方式".into(), icon: "view-app-grid-symbolic".into(), items: w });
    }
    m.extend([Item::Line, item("剪切", "edit-cut-symbolic", "Ctrl+X", Cmd::Cut), item("复制", "edit-copy-symbolic", "Ctrl+C", Cmd::Copy)]);
    if one && dirs { m.push(item("粘贴到文件夹里", "edit-paste-symbolic", "", Cmd::Paste(first.path.clone()))); }
    m.extend([Item::Line, item("移到回收站", "user-trash-symbolic", "Delete", Cmd::Trash), item("永久删除…", "edit-delete-symbolic", "Shift+Delete", Cmd::Delete)]);
    m.push(item(if one { "重命名…" } else { "批量重命名…" }, "document-edit-symbolic", "F2", Cmd::Rename));
    m.push(item("创建链接", "insert-link-symbolic", "", Cmd::Link));
    if one && dirs { m.push(item("添加到侧栏", "bookmark-new-symbolic", "Ctrl+D", Cmd::Bookmark(first.path.clone()))); }
    m.push(Item::Line);
    if mifm_core::find_program("file-roller").is_some() {
        if v.iter().all(|e| ARCHIVES.contains(&e.mime)) { m.push(item("解压到此处", "package-x-generic-symbolic", "", Cmd::Extract)); }
        m.push(item("压缩…", "package-x-generic-symbolic", "", Cmd::Archive));
    }
    m.extend(actions::actions(&dir, &v).into_iter().map(action));
    m.extend([Item::Line, item("属性…", "document-properties-symbolic", "Alt+Enter", Cmd::Properties)]);
    m
}

pub fn place(p: &Place) -> Vec<Item> {
    let mut v = vec![item("打开", "folder-open-symbolic", "", Cmd::Place(p.target.clone(), false)), item("在新标签页中打开", "tab-new-symbolic", "", Cmd::Place(p.target.clone(), true))];
    match (&p.eject, &p.target) {
        (Some(d), Target::Dir(m)) => v.extend([Item::Line, item("卸载", "media-eject-symbolic", "", Cmd::Eject(d.clone(), m.clone()))]),
        (None, Target::Dir(d)) => v.extend([Item::Line, item("从侧栏移除", "list-remove-symbolic", "", Cmd::Unbookmark(d.clone()))]),
        (None, Target::Trash) => v.extend([Item::Line, item("清空回收站…", "user-trash-symbolic", "", Cmd::EmptyTrash)]),
        _ => {}
    }
    v
}

/// The button left of the arrows.
pub fn main(s: &App) -> Vec<Item> {
    vec![
        item("新标签页", "tab-new-symbolic", "Ctrl+T", Cmd::NewTab), item("新窗口", "window-new-symbolic", "Ctrl+N", Cmd::NewWindow), Item::Line,
        view_items(s),
        item(if s.prefs.list { "图标视图" } else { "列表视图" }, if s.prefs.list { "view-grid-symbolic" } else { "view-list-symbolic" }, if s.prefs.list { "Ctrl+1" } else { "Ctrl+2" }, Cmd::ListView),
        item(if s.prefs.hidden { "不显示隐藏文件" } else { "显示隐藏文件" }, "view-reveal-symbolic", "Ctrl+H", Cmd::Hidden),
        item("放大", "zoom-in-symbolic", "Ctrl++", Cmd::Zoom(1)), item("缩小", "zoom-out-symbolic", "Ctrl+-", Cmd::Zoom(-1)), Item::Line,
        item("全选", "edit-select-all-symbolic", "Ctrl+A", Cmd::SelectAll), item("反选", "edit-select-symbolic", "Ctrl+Shift+I", Cmd::Invert),
        off(item("撤销", "edit-undo-symbolic", "Ctrl+Z", Cmd::Undo), !s.undo.is_empty()), item("重新载入", "view-refresh-symbolic", "F5", Cmd::Reload),
    ]
}

pub fn run(s: &mut App, c: Cmd, tx: &mut Tx) {
    s.menu = None;
    match c {
        Cmd::Delete | Cmd::Properties | Cmd::OpenTabs if matches!(s.tab().loc, Loc::Net(_)) => {}
        Cmd::Open => s.open_chosen(),
        Cmd::OpenTabs => for e in s.chosen() { if e.is_dir { s.open_tab(Loc::Dir(e.path)); } },
        Cmd::OpenWindow => for e in s.chosen() { window(s, Some(e.path)); },
        Cmd::OpenWith(a) => { let r = apps::open_with(&a, &s.chosen_paths()); s.report(r); }
        Cmd::OtherApp => {
            let v = s.chosen();
            let Some(e) = v.first() else { return };
            let mut filter = TextEdit::new("");
            filter.focused = true;
            s.dialog = Some(Dialog::OpenWith { mime: e.mime, paths: v.iter().map(|e| e.path.clone()).collect(), filter, default: false });
        }
        Cmd::Cut => s.copy(true, tx),
        Cmd::Copy => s.copy(false, tx),
        Cmd::Paste(d) => s.paste(d, tx),
        Cmd::Link => if let Some(d) = s.dir() { let v = s.chosen_paths(); s.transfer(Kind::Link, v, d); },
        Cmd::Rename => s.rename_dialog(),
        Cmd::Trash => s.trash(),
        Cmd::Delete => { let v = s.chosen_paths(); if !v.is_empty() { s.dialog = Some(Dialog::Delete(v)); } }
        Cmd::Restore => s.restore(),
        Cmd::EmptyTrash => s.dialog = Some(Dialog::EmptyTrash),
        Cmd::NewDir => s.new_dialog(None, true),
        Cmd::NewFile(t) => s.new_dialog(t, false),
        Cmd::Properties => { let v = s.chosen(); if v.is_empty() { run(s, Cmd::DirProperties, tx) } else { s.properties(v) } }
        Cmd::DirProperties => if let Some(e) = s.dir().and_then(|d| mifm_core::list::Entry::read(d).ok()) { s.properties(vec![e]); },
        Cmd::SelectAll => s.select_all(),
        Cmd::Invert => s.invert(),
        Cmd::Undo => s.undo(),
        Cmd::Reload => { s.load(false); s.refresh_devices(); }
        Cmd::Hidden => s.set_prefs(|p| p.hidden = !p.hidden),
        Cmd::ListView => s.set_prefs(|p| p.list = !p.list),
        Cmd::Sort(b) => s.set_prefs(|p| p.sort = b),
        Cmd::Reverse => s.set_prefs(|p| p.desc = !p.desc),
        Cmd::Zoom(z) => s.zoom(z),
        Cmd::Extract => { let v = s.chosen_paths(); roller(s, "--extract-here", v); }
        Cmd::Archive => { let v = s.chosen_paths(); roller(s, "--add", v); }
        Cmd::Bookmark(p) => { let r = places::add_bookmark(&p).map_err(|e| e.to_string()); s.report(r); }
        Cmd::Unbookmark(p) => { let r = places::remove_bookmark(&mifm_core::to_uri(&p)).map_err(|e| e.to_string()); s.report(r); }
        Cmd::Run(a) => { let r = a.run(); s.report(r); }
        Cmd::Place(t, tab) => s.open_place(&t, tab),
        Cmd::Eject(d, m) => s.eject(d, &m),
        Cmd::NewTab => { let l = s.tab().loc.clone(); s.open_tab(l); }
        Cmd::NewWindow => { let d = s.dir(); window(s, d); }
    }
}

fn roller(s: &mut App, how: &str, v: Vec<PathBuf>) {
    let args: Vec<&OsStr> = std::iter::once(OsStr::new(how)).chain(v.iter().map(|p| p.as_os_str())).collect();
    s.program("file-roller", &args);
}

fn window(s: &mut App, dir: Option<PathBuf>) {
    let exe = std::env::current_exe().unwrap_or_else(|_| "mifm".into());
    let dir = dir.unwrap_or_else(|| "trash:///".into());
    s.program(&exe.to_string_lossy(), &[dir.as_os_str()]);
}
