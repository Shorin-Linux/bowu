mod input;
mod keys;
mod menu;
mod pictures;
mod prefs;
mod state;
mod view;

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--pictures") { return pictures::serve(); }
    let theme = bowu_core::theme::load();
    let family = theme.font.clone();
    let r = bowu_ui::window::run("bowu", "bowu", (1000, 740), (480, 320), &family, |w| { let mut s = state::App::new(theme, w.waker()); s.setup(); s });
    if let Err(e) = r { eprintln!("bowu: {e}"); std::process::exit(1); }
}
