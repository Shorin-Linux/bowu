use bowu_core::list::SortBy;

pub const ZOOM: [f32; 9] = [16.0, 24.0, 32.0, 48.0, 64.0, 96.0, 128.0, 192.0, 256.0];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View { #[default] Icons, List, /** The folder above, this one, and a preview. */ Columns }
impl View {
    pub const ALL: [View; 3] = [View::Icons, View::List, View::Columns];
    fn key(self) -> &'static str { match self { View::Icons => "icons", View::List => "list", View::Columns => "columns" } }
    /// Whether the files are drawn as rows.
    pub fn rows(self) -> bool { self != View::Icons }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Prefs { pub view: View, /** Whether the sidebar on the right shows the selected file. */ pub preview: bool, /** Whether films and music are heard in the large preview. */ pub sound: bool, /** How loud, from 1 to 100. */ pub volume: u8, pub zoom: usize, pub hidden: bool, pub sort: SortBy, pub desc: bool, /** Sidebar places left out, by `Place::key`. */ pub hide: Vec<String>, /** Last archive format used. */ pub format: usize, /** These are the file chooser's, kept apart. */ pub chooser: bool, /** Where the chooser was last, as an address. */ pub folder: String, /** The corners of menus. */ pub menu_radius: f32 }

impl Prefs {
    fn file() -> std::path::PathBuf { bowu_core::config_dir().join("bowu/config") }
    fn chooser_file() -> std::path::PathBuf { bowu_core::config_dir().join("bowu/chooser") }

    /// The chooser starts out like the window, but with icons.
    pub fn load_chooser() -> Self {
        let mut p = Prefs { view: View::Icons, chooser: true, ..Self::load() };
        p.read(&std::fs::read_to_string(Self::chooser_file()).unwrap_or_default());
        p
    }

    fn read(&mut self, s: &str) {
        let p = self;
        for (k, v) in s.lines().filter_map(|l| l.split_once('=')) {
            match k {
                // What there was before it could be more than two things.
                "list" => p.view = if v == "1" { View::List } else { View::Icons },
                "view" => p.view = View::ALL.into_iter().find(|x| x.key() == v).unwrap_or_default(),
                "preview" => p.preview = v == "1",
                "sound" => p.sound = v == "1",
                "volume" => if let Ok(n @ 1..=100) = v.parse() { p.volume = n; },
                "zoom" => p.zoom = v.parse().unwrap_or(4).min(ZOOM.len() - 1),
                "hidden" => p.hidden = v == "1",
                "sort" => p.sort = match v { "size" => SortBy::Size, "type" => SortBy::Type, "modified" => SortBy::Modified, _ => SortBy::Name },
                "hide" if !v.is_empty() => p.hide.push(v.into()),
                "format" => p.format = v.parse().unwrap_or(0),
                "desc" => p.desc = v == "1",
                "folder" => p.folder = v.into(),
                // Only set by hand.
                "menu-radius" => if let Some(r) = v.trim().parse::<f32>().ok().filter(|r| r.is_finite() && *r >= 0.0) { p.menu_radius = r.min(32.0); },
                _ => {}
            }
        }
    }

    fn fresh() -> Self { Prefs { view: View::Icons, preview: false, sound: false, volume: 100, zoom: 4, hidden: false, sort: SortBy::Name, desc: false, hide: vec![], format: 0, chooser: false, folder: String::new(), menu_radius: 16.0 } }

    pub fn load() -> Self {
        let mut p = Self::fresh();
        let thunar = std::fs::read_to_string(bowu_core::config_dir().join("xfce4/xfconf/xfce-perchannel-xml/thunar.xml"));
        let own = std::fs::read_to_string(Self::file());
        // Until something is hidden or shown here, the sidebar has what Thunar's has.
        if own.as_ref().is_ok_and(|s| s.lines().any(|l| l.starts_with("hide"))) {}
        else if let Some(a) = thunar.as_ref().ok().and_then(|s| s.split_once("\"hidden-bookmarks\"")?.1.split("</property>").next()) {
            p.hide = a.split("value=\"").skip(1).filter_map(|v| v.split('"').next()).map(str::to_owned).collect();
        } else { p.hide = vec!["computer:///".into(), "recent:///".into(), bowu_core::to_uri(&bowu_core::home())]; }
        if let Ok(s) = own {
            p.read(&s);
        } else if let Ok(s) = thunar {
            // The first run starts out like the user's Thunar.
            let has = |k: &str, v: &str| s.lines().any(|l| l.contains(&format!("\"{k}\"")) && l.contains(v));
            if has("last-view", "ThunarDetailsView") { p.view = View::List; }
            p.hidden = has("last-show-hidden", "\"true\"");
            p.desc = has("last-sort-order", "DESCENDING");
            p.sort = if has("last-sort-column", "COLUMN_DATE_MODIFIED") { SortBy::Modified } else if has("last-sort-column", "COLUMN_SIZE") { SortBy::Size } else if has("last-sort-column", "COLUMN_TYPE") { SortBy::Type } else { SortBy::Name };
        }
        p
    }

    /// What the window and the chooser both keep.
    fn shared(&self) -> String {
        let sort = match self.sort { SortBy::Name => "name", SortBy::Size => "size", SortBy::Type => "type", SortBy::Modified => "modified" };
        format!("view={}\npreview={}\nsound={}\nvolume={}\nzoom={}\nhidden={}\nsort={sort}\ndesc={}\n", self.view.key(), self.preview as u8, self.sound as u8, self.volume, self.zoom, self.hidden as u8, self.desc as u8)
    }

    /// What's only in the file, as it is there now.
    fn by_hand(s: &str) -> String { s.lines().filter(|l| l.starts_with("menu-radius=")).flat_map(|l| [l, "\n"]).collect() }

    pub fn save(&self) {
        let view = self.shared();
        // What the sidebar leaves out is the window's to say.
        let (f, s) = if self.chooser { (Self::chooser_file(), format!("{view}folder={}\n", self.folder)) }
            else { (Self::file(), format!("{view}format={}\n{}hide=\n{}", self.format, Self::by_hand(&std::fs::read_to_string(Self::file()).unwrap_or_default()), self.hide.iter().map(|h| format!("hide={h}\n")).collect::<String>())) };
        if let Err(e) = std::fs::create_dir_all(f.parent().unwrap()).and_then(|()| std::fs::write(&f, s)) { eprintln!("bowu: {}: {e}", f.display()); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn read(s: &str) -> Prefs { let mut p = Prefs::fresh(); p.read(s); p }

    #[test]
    fn views_are_read_from_old_and_new_files() {
        assert_eq!(["list=1\nzoom=2", "list=0", "view=list", "view=columns", "view=icons", "view=grid", "view=", ""].map(|s| read(s).view),
            [View::List, View::Icons, View::List, View::Columns, View::Icons, View::Icons, View::Icons, View::Icons]);
        assert_eq!(["preview=1", "preview=0", "list=1"].map(|s| read(s).preview), [true, false, false]);
    }
    #[test]
    fn the_corners_of_menus_are_set_by_hand() {
        assert_eq!(["", "menu-radius=0", "menu-radius=8", "menu-radius= 12.5 ", "menu-radius=900", "menu-radius=-3", "menu-radius=NaN", "menu-radius=inf", "menu-radius=", "menu-radius=big"].map(|s| read(s).menu_radius), [16.0, 0.0, 8.0, 12.5, 32.0, 16.0, 16.0, 16.0, 16.0, 16.0]);
        assert_eq!(Prefs::by_hand("view=list\nmenu-radius=9\nzoom=2\n"), "menu-radius=9\n");
        assert_eq!(Prefs::by_hand("view=list\n"), "");
    }
    #[test]
    fn a_volume_that_isnt_one_is_ignored() {
        assert_eq!(["sound=1", "volume=40", "volume=1", "volume=0", "volume=101", "volume=-3", "volume=", "volume=x", "volume=40\nvolume=999"].map(|s| read(s).volume), [100, 40, 1, 100, 100, 100, 100, 100, 40]);
    }
    #[test]
    fn what_is_saved_is_read_back() {
        for view in View::ALL {
            let p = Prefs { view, preview: true, sound: true, volume: 35, zoom: 6, hidden: true, sort: SortBy::Size, desc: true, ..Prefs::fresh() };
            assert_eq!(read(&p.shared()), p);
        }
    }
}
