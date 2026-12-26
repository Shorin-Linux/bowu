//! Times a copy, for comparing with cp: `copy FROM TO_DIR`.
use bowu_core::ops::{Conflict, Kind, Progress, transfer};
fn main() {
    let a: Vec<std::path::PathBuf> = std::env::args_os().skip(1).map(Into::into).collect();
    let t = std::time::Instant::now();
    let r = transfer(Kind::Copy, &a[..1], &a[1], Conflict::KeepBoth, &Progress::default());
    println!("{:.0} ms, {} errors", t.elapsed().as_secs_f64() * 1e3, r.errors.len());
}
