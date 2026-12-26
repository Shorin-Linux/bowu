//! Things that open over the window fade in, and what they were fades out.

use std::time::Instant;

use bowu_ui::el::El;

const IN: f32 = 0.13;
const OUT: f32 = 0.11;

/// One place where something may be open. `S` is what presses do.
pub struct Fade<S> { /** What's open, and since when. */ now: Option<(u64, Instant)>, /** How it looked when it closed, since when, and how visible it was. */ old: Option<(El<S>, Instant, f32)> }
impl<S> Default for Fade<S> { fn default() -> Self { Fade { now: None, old: None } } }

impl<S: Clone> Fade<S> {
    /// Notes what's open now. What was is copied from the last frame, where `key` finds it.
    /// True while there's something to animate.
    pub fn update(&mut self, open: Option<u64>, key: impl Fn(u64) -> String, last: &El<S>, hot: &str) -> bool {
        let t = Instant::now();
        if self.now.map(|n| n.0) != open {
            if let Some((id, _)) = self.now { let k = key(id); if let Some(e) = last.find(&|e| e.key == k) { self.old = Some((e.clone().still(hot), t, self.shown())); } }
            self.now = open.map(|id| (id, t));
        }
        if self.left() == 0.0 { self.old = None; }
        self.old.is_some() || self.shown() < 1.0
    }
    /// How visible what's open is: quickly at first, then settling.
    pub fn shown(&self) -> f32 {
        // The first frame already shows a little, one screen refresh in.
        self.now.map_or(1.0, |(_, t)| 1.0 - (1.0 - ((t.elapsed().as_secs_f32() + 0.008) / IN).min(1.0)).powi(3))
    }
    /// How visible what was open still is.
    pub fn left(&self) -> f32 { self.old.as_ref().map_or(0.0, |(_, t, from)| from * (1.0 - t.elapsed().as_secs_f32() / OUT).max(0.0).powi(2)) }
    pub fn old(&self) -> Option<El<S>> { self.old.as_ref().map(|o| o.0.clone().shown(self.left())) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bowu_ui::el::el;
    #[test]
    fn comes_in_and_leaves() {
        let mut f = Fade::<()>::default();
        let tree = el().child(el().key("m-1").on_press(()));
        let at = |f: &mut Fade<()>, v| f.update(v, |i| format!("m-{i}"), &tree, "");
        assert!(!at(&mut f, None) && at(&mut f, Some(1)) && f.shown() < 0.5 && f.old().is_none());
        std::thread::sleep(std::time::Duration::from_millis(140));
        assert!(!at(&mut f, Some(1)) && f.shown() == 1.0);
        assert!(at(&mut f, None) && f.left() > 0.8 && f.old().unwrap().action.is_none());
        std::thread::sleep(std::time::Duration::from_millis(120));
        assert!(!at(&mut f, None) && f.old().is_none());
    }
}
