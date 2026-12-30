//! The pictures' helper, as this program has it: which one it is, and the symbols it draws for itself.

use std::process::Command;

pub use qingqi::pictures::*;

pub fn new(done: impl Fn(Got) + Send + 'static) -> Pictures {
    // Not by its path: an update may have put another version there.
    Pictures::with(|| { let mut c = Command::new("/proc/self/exe"); c.arg("--pictures"); c }, |f| LIMIT * if bowu_core::remote::is_remote(f) { FAR } else { 1 }, done)
}
/// The helper's side.
pub fn serve() { qingqi::pictures::serve(false, symbol); }

/// What no icon theme has, or not as it's needed here.
pub fn symbol(name: &str) -> Option<(&'static str, &'static str)> {
    match name {
        "format-text-code-symbolic" => Some(("fill='none' stroke='#fff' stroke-width='1.6'", "M4 5 1 8l3 3M12 5l3 3-3 3M9.5 2.5l-3 11")),
        "winc-symbolic" => Some(("fill='none' stroke='#fff' stroke-width='1.6'", "M1.500 4 4.600 12.500 8 5l3.400 7.500L14.500 4")),
        // The theme's "copy" with a slash cut out of the front sheet, so both weigh the same.
        "copy-path-symbolic" => Some(("fill='#fff' fill-rule='evenodd'", "M3 1h8a1 1 0 0 1 1 1v1H4v9H3a1 1 0 0 1-1-1V2a1 1 0 0 1 1-1zM6 4h8a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1zM10.700 6h2l-3.400 8h-2z")),
        "github-symbolic" => Some(("fill='#fff' fill-rule='evenodd'", "M8 .2a7.8 7.8 0 0 0-2.47 15.2c.39.07.53-.17.53-.38v-1.34c-2.17.47-2.63-1.05-2.63-1.05-.36-.9-.87-1.14-.87-1.14-.71-.48.05-.47.05-.47.78.06 1.2.8 1.2.8.7 1.2 1.83.85 2.28.65.07-.5.27-.85.5-1.05-1.73-.2-3.55-.87-3.55-3.86 0-.85.3-1.55.8-2.1-.08-.2-.35-.99.08-2.06 0 0 .66-.21 2.15.8a7.45 7.45 0 0 1 3.92 0c1.49-1.01 2.15-.8 2.15-.8.43 1.07.16 1.86.08 2.06.5.55.8 1.25.8 2.1 0 3-1.82 3.66-3.56 3.85.28.24.53.72.53 1.45v2.15c0 .21.14.45.54.38A7.8 7.8 0 0 0 8 .2z")),
        "columns-symbolic" => Some(("fill='none' stroke='#fff' stroke-width='1.200'", "M2.600 2.600h10.800v10.800h-10.800zM6.200 2.600v10.800M9.800 2.600v10.800")),
        _ => None,
    }
}
