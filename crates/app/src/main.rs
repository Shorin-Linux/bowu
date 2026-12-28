mod bus;
mod choose;
mod cli;
mod columns;
mod fade;
mod input;
mod keys;
mod live;
mod menu;
mod pictures;
mod portal;
mod player;
mod prefs;
mod preview;
mod quick;
mod request;
mod shut;
mod state;
mod view;

fn main() {
    let mut request = None;
    match std::env::args_os().nth(1).as_deref().and_then(|a| a.to_str()) {
        Some("--pictures") => return pictures::serve(),
        Some("--show") => return player::serve(),
        Some("--portal") => return portal::serve(),
        // What to choose comes in on stdin and the answer goes out on stdout.
        Some("--choose") => request = Some(request::Request::read(&std::io::read_to_string(std::io::stdin()).unwrap_or_default())),
        _ => {}
    }
    let places = if request.is_some() { vec![] } else { match cli::run() { Ok(v) => v, Err(code) => std::process::exit(code) } };
    let theme = bowu_core::theme::load();
    let family = theme.font.clone();
    let choose = request.map(choose::Choose::new);
    // X11 windows can't be told apart from here.
    let parent = choose.as_ref().and_then(|c| c.request.parent.strip_prefix("wayland:")).filter(|p| !p.is_empty()).map(str::to_owned);
    let (id, title, size) = match &choose { Some(c) => ("bowu-chooser", c.title(), (980, 680)), None => ("bowu", "bowu".into(), (1000, 740)) };
    let r = bowu_ui::window::run(id, &title, parent.as_deref(), size, (480, 320), &family, |w| { if choose.is_none() { cli::listen(w.waker()); } state::App::new(theme, w.waker(), choose, places) });
    // The window may have gone without asking.
    bowu_core::drives::finish();
    state::wait_for_jobs();
    if let Err(e) = r { eprintln!("bowu: {e}"); std::process::exit(1); }
}
