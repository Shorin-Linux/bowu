mod bus;
mod choose;
mod fade;
mod input;
mod keys;
mod menu;
mod pictures;
mod portal;
mod prefs;
mod request;
mod state;
mod view;

fn main() {
    let mut request = None;
    match std::env::args().nth(1).as_deref() {
        Some("--pictures") => return pictures::serve(),
        Some("--portal") => return portal::serve(),
        // What to choose comes in on stdin and the answer goes out on stdout.
        Some("--choose") => request = Some(request::Request::read(&std::io::read_to_string(std::io::stdin()).unwrap_or_default())),
        _ => {}
    }
    let theme = bowu_core::theme::load();
    let family = theme.font.clone();
    let choose = request.map(choose::Choose::new);
    // X11 windows can't be told apart from here.
    let parent = choose.as_ref().and_then(|c| c.request.parent.strip_prefix("wayland:")).filter(|p| !p.is_empty()).map(str::to_owned);
    let (id, title, size) = match &choose { Some(c) => ("bowu-chooser", c.title(), (980, 680)), None => ("bowu", "bowu".into(), (1000, 740)) };
    let r = bowu_ui::window::run(id, &title, parent.as_deref(), size, (480, 320), &family, |w| state::App::new(theme, w.waker(), choose));
    if let Err(e) = r { eprintln!("bowu: {e}"); std::process::exit(1); }
}
