#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use mifm_core::{Entry, list, matches, places, start_dir};
use rune::tok::{self, type_};
use rune::{AppSpec, Color, Cx, DragItem, DragOutcome, El, GrowthSpec, ScrollSpec, TextEdit, Tx, col, el, row, text, text_input};

struct State {
    dir: PathBuf,
    entries: Vec<Entry>,
    shown: Vec<usize>,
    places: Vec<(String, PathBuf)>,
    filter: TextEdit,
    selected: Option<PathBuf>,
    error: Option<String>,
}

impl State {
    fn new() -> Self {
        let mut s = State {
            dir: PathBuf::new(),
            entries: Vec::new(),
            shown: Vec::new(),
            places: places(),
            filter: TextEdit::new(""),
            selected: None,
            error: None,
        };
        s.go(&start_dir());
        s
    }

    fn go(&mut self, dir: &Path) {
        match list(dir, false) {
            Ok(entries) => {
                self.dir = dir.to_owned();
                self.entries = entries;
                self.selected = None;
                self.error = None;
                self.filter = TextEdit::new("");
                self.refilter();
            }
            Err(e) => self.error = Some(format!("打不开 {}：{e}", dir.display())),
        }
    }

    fn refilter(&mut self) {
        let q = self.filter.text.to_string();
        self.shown = (0..self.entries.len()).filter(|&i| matches(&self.entries[i], &q)).collect();
    }
}

fn file_row(s: &State, i: usize) -> El {
    let t = tok::theme(true);
    let e = &s.entries[s.shown[i]];
    let on = s.selected.as_ref() == Some(&e.path);
    let (select, open, drag, is_dir) = (e.path.clone(), e.path.clone(), e.path.clone(), e.is_dir);
    row().h(30.0).w_full().px(12.0).gap(10.0).center_y()
        .fill(if on { tok::accent(0, true).alpha(0.55) } else { Color::TRANSPARENT })
        .hover(t.hover)
        .on_press(move |s: &mut State| s.selected = Some(select.clone()))
        .on_double_press(move |s: &mut State| if is_dir { s.go(&open) })
        .drag_out(move |_: &State| Some(DragItem::new().file(&drag)))
        .on_drag_end(|_: &mut State, outcome: DragOutcome, _: &mut Tx| eprintln!("drag-end {outcome:?}"))
        .child(el().size(14.0, 14.0).radius(3.0).fill(if e.is_dir { tok::accent(0, true) } else { t.control_off }))
        .child(text(e.name.clone()).font(type_::BODY).color(t.text).grow(1.0).truncate())
        .child(text(e.size_label()).font(type_::LABEL).color(t.text_secondary))
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let t = tok::theme(true);
    let mut side = col().key("side").w(180.0).h_full().padding(8.0).gap(2.0).fill(t.card);
    for (label, path) in &s.places {
        let to = path.clone();
        side = side.child(row().key(format!("place-{}", path.display())).role("button").h(32.0).px(10.0).center_y().radius(6.0)
            .fill(if *path == s.dir { t.hover } else { Color::TRANSPARENT })
            .hover(t.hover)
            .on_press(move |s: &mut State| s.go(&to))
            .child(text(label.clone()).font(type_::BODY).color(t.text)));
    }
    let bar = row().h(44.0).w_full().px(12.0).gap(10.0).center_y()
        .child(row().key("up").role("button").label("上一级").size(30.0, 28.0).center().radius(6.0).fill(t.card).hover(t.hover)
            .on_press(|s: &mut State| if let Some(p) = s.dir.parent().map(Path::to_owned) { s.go(&p) })
            .child(text("↑").font(type_::BODY).color(t.text)))
        .child(text(s.dir.display().to_string()).font(type_::BODY).color(t.text).grow(1.0).truncate_head())
        .child(row().w(200.0).h(28.0).px(8.0).center_y().radius(6.0).fill(t.card).border(1.0, t.card_border)
            .child(text_input(&s.filter, type_::BODY).key("filter").label("过滤").single_line().grow(1.0)
                .color(t.text).placeholder("过滤", t.text_secondary)
                .on_edit(|s: &mut State| &mut s.filter)
                .on_input_change(|s: &mut State, _| s.refilter())));
    let files = col().key("scroll").scroll(ScrollSpec::default()).grow(1.0).min_h(0.0).w_full().child(
        col().key("rows").w_full().growth(GrowthSpec::default()).virtual_rows(
            s.shown.len(), 30.0,
            |s: &State, i| s.entries[s.shown[i]].name.as_str().into(),
            file_row,
        ));
    let status = s.error.clone().unwrap_or_else(|| format!("{} 项", s.shown.len()));
    let main = col().grow(1.0).h_full().min_h(0.0)
        .child(bar)
        .child(files)
        .child(row().h(26.0).px(12.0).center_y().child(text(status).font(type_::LABEL).color(t.text_secondary)));
    row().w_full().h_full().fill(t.bg).child(side).child(main)
}

fn main() {
    let trace = std::env::var_os("MIFM_TRACE").is_some();
    let (began, age) = (rune::time::now(), rune::process_age().unwrap_or_default());
    let app = rune::App::new(AppSpec::new("mifm-rune", (1000.0, 740.0), State::new, view));
    app.on_ready(move |_| {
        if trace {
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(1500));
                for (name, at) in rune::marks::marks() {
                    eprintln!("mark {:>8.1} ms {name}", (age + at.saturating_duration_since(began)).as_secs_f64() * 1e3);
                }
            });
        }
    }).run();
}
