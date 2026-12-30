use bowu_core::{list::SortBy, places};
use qingqi::{config::Settings, trf};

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
pub struct Prefs { pub view: View, /** Whether the sidebar on the right shows the selected file. */ pub preview: bool, /** Whether films and music are heard in the large preview. */ pub sound: bool, /** How loud, from 1 to 100. */ pub volume: u8, pub zoom: usize, pub hidden: bool, pub sort: SortBy, pub desc: bool, /** Sidebar places left out, by `Place::key`. */ pub hide: Vec<String>, /** The user's folders in the sidebar, by their names in user-dirs.dirs or from `~/` on. */ pub places: Vec<String>, /** Last archive format used. */ pub format: usize, /** These are the file chooser's, kept apart. */ pub chooser: bool, /** Where the chooser was last, as an address. */ pub folder: String, /** The corners of menus. */ pub menu_radius: f32, /** What the files say, or are to say once there's something to write. */ said: Said, /** What was hidden according to them when they were last looked at. */ seen: Vec<String> }

/// Names and values, where one may have several.
type Said = Vec<(&'static str, Vec<String>)>;

impl Prefs {
    /// Where it is in the user's folder for settings, and in the system's.
    const FILE: &str = "bowu/config";
    const CHOOSER: &str = "bowu/chooser";

    /// The chooser starts out like the window, but with icons.
    pub fn load_chooser() -> Self {
        let s = Settings::read(Self::CHOOSER);
        let mut p = Prefs { view: View::Icons, chooser: true, ..Self::load() };
        p.read(s.system());
        p.read(s.user());
        Prefs { said: p.now(), ..p }
    }

    /// What isn't as it should be leaves what was there before.
    fn read<'a>(&mut self, s: impl Iterator<Item = (&'a str, &'a str)>) {
        let p = self;
        let on = |v: &str, to: &mut bool| match v { "1" => *to = true, "0" => *to = false, _ => {} };
        for (k, v) in s {
            match k {
                // What there was before it could be more than two things.
                "list" => p.view = if v == "1" { View::List } else { View::Icons },
                "view" => if let Some(x) = View::ALL.into_iter().find(|x| x.key() == v) { p.view = x; },
                "preview" => on(v, &mut p.preview),
                "sound" => on(v, &mut p.sound),
                "volume" => if let Ok(n @ 1..=100) = v.parse() { p.volume = n; },
                "zoom" => if let Ok(n) = v.parse::<usize>() { p.zoom = n.min(ZOOM.len() - 1); },
                "hidden" => on(v, &mut p.hidden),
                "sort" => if let Some(x) = SortBy::of(v) { p.sort = x; },
                "format" => if let Ok(n) = v.parse() { p.format = n; },
                "desc" => on(v, &mut p.desc),
                "folder" => p.folder = v.into(),
                // Only set by hand.
                "menu-radius" => if let Some(r) = v.parse::<f32>().ok().filter(|r| r.is_finite() && *r >= 0.0) { p.menu_radius = r.min(32.0); },
                _ => {}
            }
        }
    }

    fn fresh() -> Self { Prefs { view: View::Icons, preview: false, sound: false, volume: 100, zoom: 4, hidden: false, sort: SortBy::Name, desc: false, hide: vec!["computer:///".into(), "recent:///".into(), places::uri(&qingqi::home())], places: places::FOLDERS.map(str::to_owned).into(), format: 0, chooser: false, folder: String::new(), menu_radius: 16.0, said: vec![], seen: vec![] } }

    pub fn load() -> Self { Self::from(&Settings::read(Self::FILE), thunar().as_deref()) }
    fn hidden_in(s: &Settings, thunar: Option<&str>) -> Vec<String> {
        // Until something is hidden or shown here, the sidebar has what Thunar's has.
        let theirs = || Some(thunar?.split_once("\"hidden-bookmarks\"")?.1.split("</property>").next()?.split("value=\"").skip(1).filter_map(|v| v.split('"').next()).collect());
        let own = s.group("hide").filter(|_| s.user().any(|x| x.0 == "hide"));
        let Some(v) = own.or_else(theirs).or_else(|| s.system_group("hide")) else { return Self::fresh().hide };
        v.into_iter().map(|u| qingqi::from_uri(u).map_or_else(|| u.into(), |p| places::uri(&p))).collect()
    }
    /// What's hidden by now, whichever window did it.
    fn hidden_now() -> Vec<String> { Self::hidden_in(&Settings::read(Self::FILE), thunar().as_deref()) }
    /// Another window may have hidden something or shown it. What couldn't be written down here stays until then.
    pub fn reload_hide(&mut self) {
        let now = Self::hidden_now();
        if now != self.seen { self.hide.clone_from(&now); self.seen = now; }
    }
    /// Has the sidebar leave out one of the places, or not any more. That's the same for windows and choosers, and all others keep what they've changed.
    pub fn hide_place(&mut self, key: &str, hide: bool) {
        // The first file has what's taken along from Thunar too, which isn't looked at any more then.
        if self.chooser { Self::load().save(); } else { self.save(); }
        self.reload_hide();
        self.hide.retain(|k| k != key);
        if hide { self.hide.push(key.into()); }
        // The empty one says so even if that's nothing.
        if write(Self::FILE, &[("hide", std::iter::once(String::new()).chain(self.hide.iter().cloned()).collect())]) { self.seen.clone_from(&self.hide); }
    }
    fn from(s: &Settings, thunar: Option<&str>) -> Self {
        let mut p = Self::fresh();
        let all = |v: Vec<&str>| v.into_iter().map(str::to_owned).collect::<Vec<_>>();
        p.read(s.system());
        p.hide = Self::hidden_in(s, thunar);
        p.seen.clone_from(&p.hide);
        if let Some(v) = s.group("place") {
            p.places = all(v);
            p.places.retain(|n| places::is_folder(n) || { qingqi::config::tell(&[trf!("{}: “{n}” isn’t a folder for the sidebar", "{}：“{n}”不是侧栏文件夹", Self::FILE)]); false });
        }
        p.said = p.now();
        if s.own { p.read(s.user()); p.said = p.now(); }
        else if let Some(s) = thunar {
            // The first run starts out like the user's Thunar. That's written down with the first change, since it isn't looked at any more then.
            let line = |k: &str| s.lines().find(|l| l.contains(&format!("\"{k}\"")));
            if line("last-view").is_some_and(|l| l.contains("ThunarDetailsView")) { p.view = View::List; }
            if let Some(l) = line("last-show-hidden") { p.hidden = l.contains("\"true\""); }
            if let Some(l) = line("last-sort-order") { p.desc = l.contains("DESCENDING"); }
            if let Some(l) = line("last-sort-column") { p.sort = if l.contains("COLUMN_DATE_MODIFIED") { SortBy::Modified } else if l.contains("COLUMN_SIZE") { SortBy::Size } else if l.contains("COLUMN_TYPE") { SortBy::Type } else { SortBy::Name }; }
        }
        p
    }

    /// All that's written down when it changes, but for what's hidden: that's written at once.
    fn now(&self) -> Said {
        let on = |b: bool| (b as u8).to_string();
        let mut v = vec![("view", self.view.key().into()), ("preview", on(self.preview)), ("sound", on(self.sound)), ("volume", self.volume.to_string()), ("zoom", self.zoom.to_string()), ("hidden", on(self.hidden)), ("sort", self.sort.key().into()), ("desc", on(self.desc))];
        v.push(if self.chooser { ("folder", self.folder.clone()) } else { ("format", self.format.to_string()) });
        v.into_iter().map(|(k, v)| (k, vec![v])).collect()
    }

    /// Writes down what has changed since it was read or written. What the user never changed goes on being as the system says.
    pub fn save(&mut self) {
        let now = self.now();
        let new: Said = now.iter().filter(|x| !self.said.contains(x)).cloned().collect();
        if !new.is_empty() && write(if self.chooser { Self::CHOOSER } else { Self::FILE }, &new) { self.said = now; }
    }
}

fn thunar() -> Option<String> { std::fs::read_to_string(qingqi::config_dir().join("xfce4/xfconf/xfce-perchannel-xml/thunar.xml")).ok() }

/// Puts these into one of the user's files as it is by now. False if that can't be done, which is told.
fn write(file: &str, new: &[(&str, Vec<String>)]) -> bool {
    let f = qingqi::config_dir().join(file);
    let old = match std::fs::read(&f) { Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]), r => r };
    old.and_then(|old| { std::fs::create_dir_all(f.parent().unwrap())?; places::replace_soon(&f, &qingqi::config::edit(&old, new)) }).inspect_err(|e| eprintln!("bowu: {}: {e}", f.display())).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pairs(s: &str) -> impl Iterator<Item = (&str, &str)> { s.lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k, v.trim())) }
    fn read(s: &str) -> Prefs { let mut p = Prefs::fresh(); p.read(pairs(s)); p }

    #[test]
    fn views_are_read_from_old_and_new_files() {
        assert_eq!(["list=1\nzoom=2", "list=0", "view=list", "view=columns", "view=icons", "view=grid", "view=", ""].map(|s| read(s).view),
            [View::List, View::Icons, View::List, View::Columns, View::Icons, View::Icons, View::Icons, View::Icons]);
        assert_eq!(["preview=1", "preview=0", "list=1"].map(|s| read(s).preview), [true, false, false]);
    }
    #[test]
    fn the_corners_of_menus_are_set_by_hand() {
        assert_eq!(["", "menu-radius=0", "menu-radius=8", "menu-radius= 12.5 ", "menu-radius=900", "menu-radius=-3", "menu-radius=NaN", "menu-radius=inf", "menu-radius=", "menu-radius=big"].map(|s| read(s).menu_radius), [16.0, 0.0, 8.0, 12.5, 32.0, 16.0, 16.0, 16.0, 16.0, 16.0]);
    }
    #[test]
    fn a_volume_that_isnt_one_is_ignored() {
        assert_eq!(["sound=1", "volume=40", "volume=1", "volume=0", "volume=101", "volume=-3", "volume=", "volume=x", "volume=40\nvolume=999"].map(|s| read(s).volume), [100, 40, 1, 100, 100, 100, 100, 100, 40]);
        // Neither is anything else: what it was before stays.
        assert_eq!(read("sort=size\nsort=what\npreview=1\npreview=yes\nzoom=2\nzoom=x\nview=list\nview=grid"), read("sort=size\npreview=1\nzoom=2\nview=list"));
    }
    #[test]
    fn what_is_saved_is_read_back() {
        for view in View::ALL {
            let p = Prefs { view, preview: true, sound: true, volume: 35, zoom: 6, hidden: true, sort: SortBy::Size, desc: true, ..Prefs::fresh() };
            let mut q = Prefs::fresh();
            q.read(p.now().iter().flat_map(|(k, v)| v.iter().map(|v| (*k, v.as_str()))));
            assert_eq!(q, p);
        }
    }
    /// The system's file, the user's and Thunar's, and what's in the user's after a change.
    #[test]
    fn the_file_only_gets_what_the_user_changed() {
        if !crate::state::tests::alone("prefs::tests::the_file_only_gets_what_the_user_changed") { return; }
        let (_s, d) = crate::state::tests::app("prefs", "");
        let own = qingqi::config_dir().join("bowu/config");
        let sys = d.parent().unwrap().join("system/bowu/config");
        std::fs::create_dir_all(sys.parent().unwrap()).unwrap();
        let put = |p: &std::path::Path, s: Option<&str>| match s { Some(s) => std::fs::write(p, s).unwrap(), None => { std::fs::remove_file(p).ok(); } };
        let said = || std::fs::read_to_string(&own).ok();
        let change = |f: &dyn Fn(&mut Prefs)| { let mut p = Prefs::load(); f(&mut p); p.save(); said() };
        put(&own, None);
        // Nothing changed, nothing written.
        assert_eq!(change(&|_| {}), None);
        put(&sys, Some("# for everybody\npreview=1\nsort=modified\nplace=DOCUMENTS\nplace=~/.config\nplace=what\nhide=recent:///\n"));
        let p = Prefs::load();
        assert_eq!((p.preview, p.sort, p.zoom, p.places.clone(), p.hide.clone()), (true, SortBy::Modified, 4, vec!["DOCUMENTS".to_owned(), "~/.config".into()], vec!["recent:///".to_owned()]));
        assert_eq!(change(&|_| {}), None);
        // As the program has it, but the system hasn't.
        assert_eq!(change(&|p| p.preview = false).as_deref(), Some("preview=0\n"));
        assert_eq!((Prefs::load().preview, Prefs::load().sort), (false, SortBy::Modified));
        assert_eq!(change(&|p| p.hide_place("recent:///", false)).as_deref(), Some("preview=0\nhide=\n"));
        assert!(Prefs::load().hide.is_empty());
        // The system's changes count for what the user never changed.
        put(&sys, Some("preview=1\nsort=size\nhide=x\n"));
        assert_eq!((Prefs::load().sort, Prefs::load().preview, Prefs::load().hide.len(), Prefs::load().places.len()), (SortBy::Size, false, 0, 5));
        // Two windows: each writes its own.
        let (mut a, mut b) = (Prefs::load(), Prefs::load());
        (a.zoom, b.desc) = (2, true);
        a.save();
        b.save();
        a.view = View::List;
        a.save();
        assert_eq!(said().unwrap(), "preview=0\nhide=\nzoom=2\ndesc=1\nview=list\n");
        // One from before names everything, and has something by hand.
        let full = "view=icons\npreview=1\nsound=0\nvolume=100\nzoom=4\nhidden=0\nsort=modified\ndesc=0\nformat=1\n# mine\nmenu-radius=9\nwhat=ever\nhide=\nhide=computer:///\n";
        put(&own, Some(full));
        put(&sys, Some("view=list\nsort=size\nformat=3\nmenu-radius=2\nhide=y\n"));
        let p = Prefs::load();
        assert_eq!((p.view, p.sort, p.format, p.menu_radius, p.hide.join(" ")), (View::Icons, SortBy::Modified, 1, 9.0, "computer:///".into()));
        assert_eq!(change(&|_| {}).as_deref(), Some(full));
        assert_eq!(change(&|p| { p.zoom = 5; p.hide_place("trash:///", true); }).unwrap(), full.replace("zoom=4", "zoom=5") + "hide=trash:///\n");
        // The chooser has what it changes to itself, and the window's otherwise.
        let f = qingqi::config_dir().join("bowu/chooser");
        put(&f, None);
        let mut c = Prefs::load_chooser();
        assert_eq!((c.view, c.sort, c.zoom, c.hide.len()), (View::Icons, SortBy::Modified, 5, 2));
        c.folder = "file:///x".into();
        c.save();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "folder=file:///x\n");
        // What's hidden is the same for both, and each only changes its own part of it.
        let mut w = Prefs::load();
        c.hide_place("a:///", true);
        w.hide_place("trash:///", false);
        assert_eq!((w.hide.join(" "), Prefs::load().hide, Prefs::load_chooser().hide), ("computer:/// a:///".into(), w.hide.clone(), w.hide.clone()));
        assert_eq!((c.hide.len(), { c.reload_hide(); c.hide.clone() }), (3, w.hide.clone()));
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "folder=file:///x\n");
        // A link to a file that isn't there yet stays one. In a folder that isn't there nothing can be written, but it counts until another window says something.
        let real = own.with_file_name("elsewhere");
        for (to, ok) in [("elsewhere", true), ("none/x", false)] {
            put(&own, None);
            std::os::unix::fs::symlink(to, &own).unwrap();
            let mut p = Prefs::load();
            for k in ["b:///", "c:///"] { p.hide_place(k, true); }
            p.reload_hide();
            assert!(own.is_symlink() && real.exists() == ok && p.hide.ends_with(&["b:///".into(), "c:///".into()]) && Prefs::load().hide.contains(&"c:///".into()) == ok, "{to}");
            std::fs::remove_file(&real).ok();
        }
        put(&own, None);
        for p in [&f, &sys] { std::fs::remove_file(p).unwrap(); }
    }
    /// Thunar's are the user's own. They count until there's a file, and then they're in it.
    #[test]
    fn thunars_settings_are_taken_along() {
        let x = "<property name=\"last-view\" value=\"ThunarDetailsView\"/>\n<property name=\"last-sort-column\" value=\"THUNAR_COLUMN_SIZE\"/>\n<property name=\"hidden-bookmarks\" type=\"array\">\n<value type=\"string\" value=\"trash:///\"/>\n</property>";
        let p = Prefs::from(&Settings::default(), Some(x));
        assert_eq!((p.view, p.sort, p.desc, p.hide.join(" ")), (View::List, SortBy::Size, false, "trash:///".into()));
        let new: Vec<&str> = p.now().iter().filter(|n| !p.said.contains(n)).map(|n| n.0).collect();
        assert_eq!(new, ["view", "sort"]);
        // An address with a slash too many is the same place.
        let s = |s: &str| Prefs::from(&Settings::default(), Some(&x.replace("trash:///", s))).hide.concat();
        assert_eq!([s("file:///a%20b/"), s("smb://x/")], ["file:///a%20b", "smb://x/"]);
        assert_eq!(Prefs::from(&Settings::default(), None).now(), Prefs::fresh().now());
    }
}
