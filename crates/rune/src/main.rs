#![forbid(unsafe_code)]

mod keys;
mod menu;
mod prefs;
mod state;
mod view;

use rune::{AppSpec, CloseResponse};
use state::{App, Dialog};

fn main() {
    rune::set_app_id("bowu");
    let trace = std::env::var_os("BOWU_TRACE").is_some();
    let (began, age) = (rune::time::now(), rune::process_age().unwrap_or_default());
    let spec = AppSpec {
        setup: Some(App::setup),
        poll: Some(App::poll),
        on_key: Some(keys::on_key),
        min_size: Some((480.0, 320.0)),
        ..AppSpec::new("bowu", (1000.0, 740.0), App::new, view::view)
    };
    rune::App::new(spec)
        .on_modifiers(|s: &mut App, m, _| s.shift = m.shift)
        .on_close_request(|s: &mut App, _| {
            if s.jobs.is_empty() { s.save_tabs(); return CloseResponse::Close; }
            s.dialog = Some(Dialog::Message("还有文件操作没完成".into(), "现在关闭会中断它。请等它完成，或者先在状态栏取消。".into()));
            CloseResponse::Defer
        })
        .on_ready(move |_| {
            if trace {
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    for (name, at) in rune::marks::marks() { eprintln!("mark {:>8.1} ms {name}", (age + at.saturating_duration_since(began)).as_secs_f64() * 1e3); }
                });
            }
        })
        .run();
}
