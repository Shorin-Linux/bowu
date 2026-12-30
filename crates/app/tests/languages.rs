//! Whatever is said in Chinese is said in English too.

/// Chinese that isn't said: the file, how it begins, and why.
const NOT_SAID: [(&str, &str); 6] = [
    // What the formats and numbering of documents make, whatever language they're looked at in.
    ("numbers.rs", ""),
    ("office.rs", ""),
    // Four letters of the usual width, to measure by.
    ("preview.rs", "\"国国国国\""),
    // What udisks says is looked for, and it says it in the system's language.
    ("drives.rs", "\"资源忙\""),
    ("drives.rs", "\"目标忙\""),
    // What a drive is remembered by.
    ("drives.rs", "\"{s} 卷\""),
];

#[test]
fn nothing_is_only_in_chinese() {
    let mut bad = vec![];
    for d in ["src", "../core/src"] {
        for e in std::fs::read_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(d)).unwrap().flatten() {
            let name = e.file_name().into_string().unwrap();
            if !name.ends_with(".rs") { continue; }
            for (n, t) in qingqi::lang::unpaired(&std::fs::read_to_string(e.path()).unwrap()) {
                if !NOT_SAID.iter().any(|(f, x)| *f == name && t.starts_with(x)) { bad.push(format!("{name}:{n}: {t}")); }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
