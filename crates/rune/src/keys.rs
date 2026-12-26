use rune::{Key, KeyEvent, TextEdit, Tx};

use crate::menu::{Cmd, run};
use crate::state::{App, Dialog, Loc};

pub fn start_search(s: &mut App) {
    let mut e = TextEdit::new("");
    e.focused = true;
    s.tab_mut().search = Some(e);
}
pub fn stop_search(s: &mut App) { if s.tab_mut().search.take().is_some() { s.load(false); } }

pub fn on_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.dialog.is_some() {
        match ev.key {
            Key::Escape => s.cancel(),
            // Choosing for the user would be wrong where the buttons differ this much.
            Key::Enter if !matches!(s.dialog, Some(Dialog::Conflict { .. } | Dialog::OpenWith { .. })) => s.confirm(),
            _ => return false,
        }
        return true;
    }
    if s.menu.is_some() {
        if ev.key == Key::Escape { s.menu = None; return true; }
        return false;
    }
    let (m, cols) = (ev.mods, if s.prefs.list { 1 } else { s.cols.get().max(1) as isize });
    match &ev.key {
        Key::Command(c) => {
            let cmd = match (c, m.shift) {
                ('c', false) => Cmd::Copy, ('x', false) => Cmd::Cut, ('a', false) => Cmd::SelectAll, ('i', true) => Cmd::Invert,
                ('v', false) => match s.dir() { Some(d) => Cmd::Paste(d), None => return true },
                ('v', true) => { paste_smart(s, "link"); return true; }
                ('z', false) => Cmd::Undo, ('n', true) => Cmd::NewDir, ('n', false) => Cmd::NewWindow, ('t', false) => Cmd::NewTab, ('h', false) => Cmd::Hidden, ('r', false) => Cmd::Reload,
                ('d', false) => match s.dir() { Some(d) => Cmd::Bookmark(d), None => return true },
                ('+' | '=', _) => Cmd::Zoom(1), ('-', _) => Cmd::Zoom(-1),
                ('0', _) => { s.set_prefs(|p| p.zoom = 4); return true; }
                ('1', _) => { s.set_prefs(|p| p.list = false); return true; }
                ('2', _) => { s.set_prefs(|p| p.list = true); return true; }
                ('w', false) => { let i = s.cur; s.close_tab(i, tx); return true; }
                ('q', false) => { s.save_tabs(); tx.close_window(); return true; }
                ('f', false) => { start_search(s); return true; }
                ('l', false) => { focus_path(s); return true; }
                _ => return false,
            };
            run(s, cmd, tx);
        }
        Key::Left if m.alt => s.back(),
        Key::Right if m.alt => s.forward(),
        Key::Up if m.alt => s.up(),
        Key::Home if m.alt => s.go(Loc::Dir(mifm_core::home())),
        Key::Enter if m.alt => run(s, Cmd::Properties, tx),
        Key::Down if m.alt => s.open_chosen(),
        Key::BrowserBack => s.back(),
        Key::BrowserForward => s.forward(),
        Key::Left if !s.prefs.list => s.move_cursor(-1, m.shift, tx),
        Key::Right if !s.prefs.list => s.move_cursor(1, m.shift, tx),
        Key::Up => s.move_cursor(-cols, m.shift, tx),
        Key::Down => s.move_cursor(cols, m.shift, tx),
        Key::PageUp if m.ctrl => { let n = s.tabs.len(); s.switch((s.cur + n - 1) % n); }
        Key::PageDown if m.ctrl => { let n = s.tabs.len(); s.switch((s.cur + 1) % n); }
        Key::PageUp => s.move_cursor(-cols * 6, m.shift, tx),
        Key::PageDown => s.move_cursor(cols * 6, m.shift, tx),
        Key::Home => s.move_cursor(isize::MIN / 2, m.shift, tx),
        Key::End => s.move_cursor(isize::MAX / 2, m.shift, tx),
        Key::Enter => s.open_chosen(),
        Key::Backspace => s.up(),
        Key::Delete if m.shift => run(s, Cmd::Delete, tx),
        Key::Delete => s.trash(),
        Key::Function(2) => s.rename_dialog(),
        Key::Function(5) => run(s, Cmd::Reload, tx),
        Key::Escape => { if s.tab().search.is_some() { stop_search(s) } else { s.tab_mut().selected.clear() } }
        Key::Text(t) if m.alt && t == "t" => if let Some(d) = s.dir() && let Some(a) = mifm_core::actions::actions(&d, &[]).into_iter().find(|a| a.label == "在此处打开终端") { run(s, Cmd::Run(a), tx); },
        Key::Text(t) if m.cmd && m.alt && t == "v" => paste_smart(s, "image"),
        Key::Text(t) if !m.alt && !m.cmd && !t.trim().is_empty() => s.type_ahead(t, tx),
        _ => return false,
    }
    true
}

/// The Thunar extension's own shortcuts: Ctrl+Shift+V pastes links and Ctrl+Alt+V images.
fn paste_smart(s: &mut App, mode: &str) {
    let Some(d) = s.dir() else { return };
    let v = mifm_core::actions::paste_actions(&d, mode == "link", mode == "image");
    if let Some(a) = v.first() { let r = a.run(); s.report(r); }
}

pub fn focus_path(s: &mut App) {
    s.path = TextEdit::new(s.tab().loc.text());
    let n = s.path.text.len();
    s.path.set_selection(0, n);
    s.path.focused = true;
}
