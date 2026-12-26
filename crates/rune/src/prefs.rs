use mifm_core::list::SortBy;

pub const ZOOM: [f32; 9] = [16.0, 24.0, 32.0, 48.0, 64.0, 96.0, 128.0, 192.0, 256.0];

#[derive(Clone, Debug, PartialEq)]
pub struct Prefs { pub list: bool, pub zoom: usize, pub hidden: bool, pub sort: SortBy, pub desc: bool }

impl Prefs {
    fn file() -> std::path::PathBuf { mifm_core::config_dir().join("mifm/config") }

    pub fn load() -> Self {
        let mut p = Prefs { list: false, zoom: 4, hidden: false, sort: SortBy::Name, desc: false };
        if let Ok(s) = std::fs::read_to_string(Self::file()) {
            for (k, v) in s.lines().filter_map(|l| l.split_once('=')) {
                match k {
                    "list" => p.list = v == "1",
                    "zoom" => p.zoom = v.parse().unwrap_or(4).min(ZOOM.len() - 1),
                    "hidden" => p.hidden = v == "1",
                    "sort" => p.sort = match v { "size" => SortBy::Size, "type" => SortBy::Type, "modified" => SortBy::Modified, _ => SortBy::Name },
                    "desc" => p.desc = v == "1",
                    _ => {}
                }
            }
        } else if let Ok(s) = std::fs::read_to_string(mifm_core::config_dir().join("xfce4/xfconf/xfce-perchannel-xml/thunar.xml")) {
            // The first run starts out like the user's Thunar.
            let has = |k: &str, v: &str| s.lines().any(|l| l.contains(&format!("\"{k}\"")) && l.contains(v));
            p.list = has("last-view", "ThunarDetailsView");
            p.hidden = has("last-show-hidden", "\"true\"");
            p.desc = has("last-sort-order", "DESCENDING");
            p.sort = if has("last-sort-column", "COLUMN_DATE_MODIFIED") { SortBy::Modified } else if has("last-sort-column", "COLUMN_SIZE") { SortBy::Size } else if has("last-sort-column", "COLUMN_TYPE") { SortBy::Type } else { SortBy::Name };
        }
        p
    }

    pub fn save(&self) {
        let sort = match self.sort { SortBy::Name => "name", SortBy::Size => "size", SortBy::Type => "type", SortBy::Modified => "modified" };
        let s = format!("list={}\nzoom={}\nhidden={}\nsort={sort}\ndesc={}\n", self.list as u8, self.zoom, self.hidden as u8, self.desc as u8);
        let f = Self::file();
        if let Err(e) = std::fs::create_dir_all(f.parent().unwrap()).and_then(|()| std::fs::write(&f, s)) { eprintln!("mifm: {}: {e}", f.display()); }
    }
}
