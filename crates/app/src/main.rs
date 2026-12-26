mod pictures;

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--pictures") { return pictures::serve(); }
    // For now: decode what's named, and say how long each took.
    let t = std::time::Instant::now();
    let (tx, rx) = std::sync::mpsc::channel();
    let p = pictures::Pictures::new(move |g| { tx.send(g).ok(); });
    let files: Vec<String> = std::env::args().skip(1).collect();
    for (i, f) in files.iter().enumerate() { p.ask(pictures::Want { id: i as u32, file: f.into(), px: 83, mask: false }); }
    for _ in &files { let g = rx.recv().unwrap(); println!("{:6.1} ms  {}x{} {} bytes  {}", t.elapsed().as_secs_f64() * 1e3, g.w, g.h, g.data.len(), files[g.id as usize]); }
    println!("{}", std::fs::read_to_string("/proc/self/smaps_rollup").unwrap().lines().filter(|l| l.starts_with("Rss") || l.starts_with("Private_Dirty")).collect::<Vec<_>>().join("  "));
}
