use std::{cell::RefCell, path::{Path, PathBuf}, rc::Rc};

use mifm_core::{Entry, list, matches, places, start_dir};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

slint::include_modules!();

#[derive(Default)]
struct State {
    dir: PathBuf,
    entries: Vec<Entry>,
    shown: Vec<usize>,
}

fn show(ui: &Main, s: &mut State, query: &str) {
    s.shown = (0..s.entries.len()).filter(|&i| matches(&s.entries[i], query)).collect();
    let items: Vec<Item> = s.shown.iter().map(|&i| {
        let e = &s.entries[i];
        Item { name: e.name.as_str().into(), size: e.size_label().into(), is_dir: e.is_dir }
    }).collect();
    ui.set_status(format!("{} 项", items.len()).into());
    ui.set_items(ModelRc::new(VecModel::from(items)));
    ui.set_selected(-1);
}

fn go(ui: &Main, s: &mut State, dir: &Path) {
    match list(dir, false) {
        Ok(entries) => {
            s.dir = dir.to_owned();
            s.entries = entries;
            ui.set_dir(dir.display().to_string().into());
            ui.set_filter("".into());
            show(ui, s, "");
        }
        Err(e) => ui.set_status(format!("打不开 {}：{e}", dir.display()).into()),
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let ui = Main::new()?;
    let state = Rc::new(RefCell::new(State::default()));
    let places = Rc::new(places());
    ui.set_places(ModelRc::new(VecModel::from(places.iter().map(|(l, _)| SharedString::from(l.as_str())).collect::<Vec<_>>())));
    go(&ui, &mut state.borrow_mut(), &start_dir());

    let (w, st) = (ui.as_weak(), state.clone());
    ui.on_open(move |i| {
        let ui = w.unwrap();
        let mut s = st.borrow_mut();
        let Some(e) = s.shown.get(i as usize).map(|&i| s.entries[i].clone()) else { return };
        if e.is_dir { go(&ui, &mut s, &e.path) }
    });
    let (w, st, pl) = (ui.as_weak(), state.clone(), places.clone());
    ui.on_place(move |i| go(&w.unwrap(), &mut st.borrow_mut(), &pl[i as usize].1));
    let (w, st) = (ui.as_weak(), state.clone());
    ui.on_up(move || {
        let mut s = st.borrow_mut();
        if let Some(p) = s.dir.parent().map(Path::to_owned) { go(&w.unwrap(), &mut s, &p) }
    });
    let (w, st) = (ui.as_weak(), state);
    ui.on_filter_edited(move |q| show(&w.unwrap(), &mut st.borrow_mut(), &q));
    ui.run()
}
