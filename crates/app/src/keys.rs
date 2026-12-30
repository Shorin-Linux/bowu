use qingqi::{edit::TextEdit, keys::Key, window::Window as Tx};

use crate::menu::{Cmd, run};
use crate::prefs::View;
use crate::state::{App, Dialog, Loc};

pub fn start_search(s: &mut App) {
    s.tab_mut().find = None;
    if s.columns() { s.tab_mut().visual = None; let t = s.tab_mut(); t.stay(); if t.search.is_none() && let (Some(p), Some(r)) = (t.cursor.clone(), t.cursor_row()) { t.memory.insert(t.loc.clone(), (p, r)); } }
    let mut e = TextEdit::new("");
    e.focused = true;
    let new = s.tab().search.is_none();
    if let Some(c) = &mut s.choose { if new { c.named = c.name.focused; } c.name.focused = false; }
    s.tab_mut().search = Some(e);
}
pub fn stop_search(s: &mut App) {
    if s.tab().search.is_none() { return; }
    // Results are from all over, and what's marked there stays marked.
    if s.columns() && s.choose.is_none() { s.tab_mut().stow(); }
    let columns = s.columns();
    s.stepped += 1;
    let t = s.tab_mut();
    t.stay();
    let typing = t.search.take().is_some_and(|e| e.focused);
    if columns && let Some((p, _)) = t.memory.get(&t.loc) { t.cursor = Some(p.clone()); }
    // Whoever was typing the name goes on with that.
    if let Some(c) = &mut s.choose && std::mem::take(&mut c.named) && typing { c.name.focused = true; }
    s.load(false);
}

pub fn on_key(s: &mut App, key: &Key, tx: &mut Tx) -> bool {
    if s.dialog.is_some() { return s.dialog_key(key, tx.key_mods(), tx.is_repeat()); }
    if s.menu.is_some() {
        s.menu_key(key, tx);
        return true;
    }
    let quit = matches!(key, Key::Command('q')) && !tx.key_mods().shift;
    if s.large.is_some() && !quit { s.quick_key(key, tx.key_mods(), tx.is_repeat()); return true; }
    if s.columns() && !quit && crate::columns::on_key(s, key, tx) { return true; }
    let (m, cols) = (tx.key_mods(), if s.prefs.view.rows() { 1 } else { s.cols.get().max(1) as isize });
    match key {
        Key::Command(c) => {
            let cmd = match (c, m.shift) {
                ('c', false) => Cmd::Copy, ('x', false) => Cmd::Cut, ('a', false) => Cmd::SelectAll, ('i', true) => Cmd::Invert,
                ('v', false) => match s.dir() { Some(d) => Cmd::Paste(d), None => return true },
                ('v', true) => match s.dir() { Some(d) => Cmd::PasteLink(d), None => return true },
                ('z', false) => Cmd::Undo, ('z', true) | ('y', false) => Cmd::Redo, ('s', false) => { s.select_dialog(); return true; } ('n', true) => Cmd::NewDir, ('n', false) => Cmd::NewWindow, ('t', false) => Cmd::NewTab, ('h', false) => Cmd::Hidden, ('r', false) => Cmd::Reload,
                ('d', false) => match s.dir() { Some(d) => Cmd::Bookmark(d), None => return true },
                ('+' | '=', _) => Cmd::Zoom(1), ('-', _) => Cmd::Zoom(-1),
                ('0', _) => { s.set_prefs(|p| p.zoom = 4); return true; }
                ('1', _) => Cmd::View(View::Icons), ('2', _) => Cmd::View(View::List), ('3', _) => Cmd::View(View::Columns),
                ('w', false) => { let i = s.cur; s.close_tab(i, tx); return true; }
                ('q', false) if s.choose.is_some() => { s.leave(); return true; }
                ('q', false) => { s.ask_to_close(tx); return true; }
                ('f', false) => { start_search(s); return true; }
                ('l', false) => { focus_path(s); return true; }
                _ => return false,
            };
            run(s, cmd, tx);
        }
        Key::Left if m.alt => s.back(),
        Key::Right if m.alt => s.forward(),
        Key::Up if m.alt => s.up(),
        Key::Home if m.alt => s.go(Loc::Dir(qingqi::home())),
        // It may be held since it closed a dialog.
        Key::Enter if tx.is_repeat() => {}
        Key::Enter if m.alt => run(s, Cmd::Properties, tx),
        Key::Down if m.alt => s.open_chosen(false),
        Key::Back => s.back(),
        Key::Forward => s.forward(),
        Key::Left if !s.prefs.view.rows() => s.move_cursor(-1, m.shift, tx),
        Key::Right if !s.prefs.view.rows() => s.move_cursor(1, m.shift, tx),
        Key::Up => s.move_cursor(-cols, m.shift, tx),
        Key::Down => s.move_cursor(cols, m.shift, tx),
        Key::PageUp if m.ctrl => { let n = s.tabs.len(); s.switch((s.cur + n - 1) % n); }
        Key::PageDown if m.ctrl => { let n = s.tabs.len(); s.switch((s.cur + 1) % n); }
        Key::PageUp => s.move_cursor(-cols * 6, m.shift, tx),
        Key::PageDown => s.move_cursor(cols * 6, m.shift, tx),
        Key::Home => s.move_cursor(isize::MIN / 2, m.shift, tx),
        Key::End => s.move_cursor(isize::MAX / 2, m.shift, tx),
        Key::Enter if m.ctrl && s.choose.is_some() => s.accept(),
        Key::Enter => s.open_chosen(false),
        Key::Backspace => s.up(),
        Key::Delete if m.shift => run(s, Cmd::Delete, tx),
        Key::Delete => s.trash(),
        Key::Menu => s.menu_by_key(tx),
        Key::Function(10) if m.shift => s.menu_by_key(tx),
        Key::Function(1) => { s.dialog = Some(Dialog::Shortcuts); }
        Key::Function(2) => s.rename_dialog(),
        Key::Function(5) => run(s, Cmd::Reload, tx),
        Key::Escape => { if s.tab().search.is_some() { stop_search(s) } else if s.choose.is_some() { s.leave() } else { s.tab_mut().selected.clear() } }
        Key::Text(t) if m.alt && t == "t" => if s.dir().is_some() && s.allows(&Cmd::Tool(bowu_core::actions::Tool::Terminal)) { if !s.columns() { s.tab_mut().selected.clear(); } s.aim = Some(vec![]); s.tool(bowu_core::actions::Tool::Terminal); s.aim = None; },
        Key::Text(t) if m.alt && !m.ctrl && t.eq_ignore_ascii_case("p") => s.toggle_preview(),
        Key::Text(t) if m.ctrl && m.alt && t == "v" => if let Some(d) = s.dir() { run(s, Cmd::PasteImage(d), tx); },
        Key::Text(t) if t == " " && !m.alt && !m.ctrl && !m.shift && !m.logo && !tx.is_repeat() => return s.open_quick(),
        Key::Text(t) if !m.alt && !m.ctrl && !t.trim().is_empty() => s.type_ahead(t),
        _ => return false,
    }
    true
}

pub fn focus_path(s: &mut App) {
    s.path = TextEdit::new(&s.tab().loc.text());
    let n = s.path.text.len();
    s.path.set_selection(0, n);
    s.path.focused = true;
    if let Some(c) = &mut s.choose { c.name.focused = false; }
}
