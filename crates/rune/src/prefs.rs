use bowu_core::list::SortBy;

pub const ZOOM: [f32; 9] = [16.0, 24.0, 32.0, 48.0, 64.0, 96.0, 128.0, 192.0, 256.0];

#[derive(Clone, Debug, PartialEq)]
pub struct Prefs { pub list: bool, pub zoom: usize, pub hidden: bool, pub sort: SortBy, pub desc: bool, /** Sidebar places left out, by `Place::key`. */ pub hide: Vec<String>, /** Last archive format used. */ pub format: usize }

impl Prefs {
    fn file() -> std::path::PathBuf { bowu_core::config_dir().join("bowu/config") }

    pub fn load() -> Self {
        let mut p = Prefs { list: false, zoom: 4, hidden: false, sort: SortBy::Name, desc: false, hide: vec![], format: 0 };
        let thunar = std::fs::read_to_string(bowu_core::config_dir().join("xfce4/xfconf/xfce-perchannel-xml/thunar.xml"));
        let own = std::fs::read_to_string(Self::file());
        // Until something is hidden or shown here, the sidebar has what Thunar's has.
        if own.as_ref().is_ok_and(|s| s.lines().any(|l| l.starts_with("hide"))) {}
        else if let Some(a) = thunar.as_ref().ok().and_then(|s| s.split_once("\"hidden-bookmarks\"")?.1.split("</property>").next()) {
            p.hide = a.split("value=\"").skip(1).filter_map(|v| v.split('"').next()).map(str::to_owned).collect();
        } else { p.hide = vec!["computer:///".into(), "recent:///".into(), bowu_core::to_uri(&bowu_core::home())]; }
        if let Ok(s) = own {
            for (k, v) in s.lines().filter_map(|l| l.split_once('=')) {
                match k {
                    "list" => p.list = v == "1",
                    "zoom" => p.zoom = v.parse().unwrap_or(4).min(ZOOM.len() - 1),
                    "hidden" => p.hidden = v == "1",
                    "sort" => p.sort = match v { "size" => SortBy::Size, "type" => SortBy::Type, "modified" => SortBy::Modified, _ => SortBy::Name },
                    "hide" if !v.is_empty() => p.hide.push(v.into()),
                    "format" => p.format = v.parse().unwrap_or(0),
                    "desc" => p.desc = v == "1",
                    _ => {}
                }
            }
        } else if let Ok(s) = thunar {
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
        let s = format!("list={}\nzoom={}\nhidden={}\nsort={sort}\ndesc={}\nformat={}\nhide=\n{}", self.list as u8, self.zoom, self.hidden as u8, self.desc as u8, self.format, self.hide.iter().map(|h| format!("hide={h}\n")).collect::<String>());
        let f = Self::file();
        if let Err(e) = std::fs::create_dir_all(f.parent().unwrap()).and_then(|()| std::fs::write(&f, s)) { eprintln!("bowu: {}: {e}", f.display()); }
    }
}
