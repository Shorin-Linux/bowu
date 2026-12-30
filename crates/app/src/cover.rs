//! Previews of files as `bowu_core::thumbs` has them, and of documents their first page, which a helper draws: see `player`.
//!
//! Its own page comes before any installed thumbnailer. The helper can only read, theirs can do whatever we can, and where a
//! document viewer brings one isn't up to who has the files. What they've left in the shared cache is taken all the same.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, SystemTime};

use bowu_core::thumbs::{self, First};

use crate::inside::run;
use crate::player::{FINE, NO_LIB};

/// With what starting takes on top, that's the time a thumbnailer gets.
const LIMIT: Duration = Duration::from_millis(18_500);
/// Nothing here can draw one, as the first try showed.
static LACKS: AtomicBool = AtomicBool::new(false);

/// Whether its preview is a page on paper, whoever drew it.
pub fn is_page(mime: &str) -> bool { mime == "application/pdf" }
/// Whether that's drawn here.
pub fn draws(mime: &str) -> bool { is_page(mime) && !LACKS.load(Relaxed) }
pub fn supported(mime: &str) -> bool { draws(mime) || thumbs::supported(mime) }

/// As `thumbs::get`. None at once when `stop` is set.
pub fn get(p: &Path, mime: &str, modified: Option<SystemTime>, name: &str, large: bool, stop: &Arc<AtomicBool>) -> Option<PathBuf> {
    thumbs::get(p, mime, modified, name, large, |px| if draws(mime) { page(p, px, stop) } else { First::Pass })
}

fn page(p: &Path, px: u32, stop: &Arc<AtomicBool>) -> First {
    // New fonts are looked for once, not for every file in a folder.
    static KNOWN: AtomicBool = AtomicBool::new(false);
    let fonts = if KNOWN.swap(true, Relaxed) { "-" } else { "fonts" };
    match run(&["--show", "cover", &px.to_string(), fonts], p, LIMIT, stop) {
        Some((_, FINE, _, d)) if !d.is_empty() => First::Made(d),
        Some((_, NO_LIB, ..)) => { LACKS.store(true, Relaxed); First::Pass }
        _ => First::Never,
    }
}
