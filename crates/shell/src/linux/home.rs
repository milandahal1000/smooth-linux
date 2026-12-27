//! Persistent home panel and transient pill events.
use super::*;
use smooth_core::{
    i18n::tr,
    quickadd,
    store::{self, KeptTimer, OwnEvent, Todo},
};
use smooth_platform::notify::Note;

fn save<T: serde::Serialize>(file: &str, v: &T) {
    apps::report(store::save(&util::data_dir().join(file), v))
}
fn new_timer(secs: i64, focus: bool) -> Timer {
    let total = secs.clamp(1, 365 * 86400);
    Timer { total, ends: Instant::now() + Duration::from_secs(total as u64), paused: None, focus }
}

impl Shell {
    pub(super) fn load_home(&mut self) {
        let s = &mut self.st;
        let path = util::data_dir();
        s.todos = store::load(&path.join("todos.json"));
        s.own = store::load(&path.join("events.json"));
        s.screen = store::load(&path.join("screen.json"));
        let kept: KeptTimer = store::load(&path.join("timer.json"));
        if let Some(ms) = kept.now(util::now()).filter(|n| *n <= 365 * 86400 * 1000) {
            let left = Duration::from_millis(ms as u64);
            s.timer = Some(Timer { total: kept.total, ends: Instant::now() + left, paused: kept.paused.then_some(left), focus: kept.focus });
        }
        s.wallpapers = os::wallpaper::choices(72);
        self.background();
    }
    pub(super) fn background(&mut self) {
        self.backdrop = None;
        self.st.wallpaper = None;
        self.st.accent = rgb(self.st.look.accent.unwrap_or(0x7aa2f7));
        self.appearance();
        self.wall_generation += 1;
        if !self.testing {
            if let Some(path) = os::wallpaper::current(self.st.pal.dark) {
                let generation = self.wall_generation;
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    if let Ok(p) = os::image::load(&path.to_string_lossy(), 384) {
                        let _ = tx.send(Event::Wallpaper(generation, p));
                    }
                });
            }
        }
    }

    pub(super) fn set_background(&mut self, p: os::image::Pixels) {
        if let Some(c) = smooth_core::color::accent(&p.rgba()) {
            self.st.accent = c;
        }
        // Derive the soft backdrop from the decoded thumbnail. Reopening
        // a full-resolution wallpaper here can block input for seconds.
        let k = 44. / p.w.max(p.h) as f32;
        let small = p.shrink((p.w as f32 * k).round() as u32, (p.h as f32 * k).round() as u32);
        self.backdrop = Some(Bitmap::new(small.w, small.h, small.bgra));
        self.st.wallpaper = Some(Bitmap::new(p.w, p.h, p.bgra));
        self.appearance();
    }
    fn save_timer(&self) {
        if let Some(t) = &self.st.timer {
            save("timer.json", &KeptTimer { total: t.total, at: util::now(), left: t.left().as_millis() as i64, paused: t.paused.is_some(), focus: t.focus });
        } else {
            let _ = std::fs::remove_file(util::data_dir().join("timer.json"));
        }
    }
    pub(super) fn tick_home(&mut self) -> bool {
        let now = Instant::now();
        let mut dirty = false;
        if self.st.timer.as_ref().is_some_and(|t| t.paused.is_none()) {
            dirty = true;
            if self.st.timer.as_ref().is_some_and(|t| t.left().is_zero()) {
                let t = self.st.timer.take().unwrap();
                self.save_timer();
                self.notification(&json!({"id":0,"app":"Smooth","title":tr(if t.focus{"Focus is over"}else{"Time is up"}),"body":smooth_core::date::exact(t.total)}));
            }
        }
        let s = &mut self.st;
        if s.code.as_ref().is_some_and(|c| c.until <= now) {
            s.code = None;
            dirty = true;
        }
        if s.toast.as_ref().is_some_and(|c| c.until <= now) {
            s.toast = None;
            dirty = true;
        }
        if !self.testing && self.peer.is_some() && s.cfg.bar.order.contains(&smooth_core::config::Island::ScreenTime) {
            if let Some(id) = s.owner.get(&s.active) {
                s.screen.add(s.today(), id, 1);
                if s.now % 60 == 0 {
                    save("screen.json", &s.screen);
                    dirty = true;
                }
            }
        }
        dirty
    }
    pub(super) fn notification(&mut self, v: &Value) {
        let s = &mut self.st;
        let id = v["id"].as_u64().unwrap_or_default() as u32;
        let name = string(&v["app"]);
        let cfg = &s.cfg.alerts;
        if cfg.muted.iter().any(|m| m == name) {
            return;
        }
        let note = Note { id, app: name.to_owned(), title: string(&v["title"]).into(), body: string(&v["body"]).into(), at: util::now(), aumid: String::new(), face: None, link: None };
        s.notes.retain(|n| n.id != id);
        s.notes.insert(0, note.clone());
        s.notes.truncate(100);
        if id != 0 && (cfg.do_not_disturb || s.timer.as_ref().is_some_and(|t| t.focus)) {
            return;
        }
        let now = Instant::now();
        if cfg.codes && id != 0 {
            if let Some(digits) = smooth_core::codes::find(&format!("{} {}", note.title, note.body)) {
                s.code = Some(Code { digits, from: note.app, copied: false, until: now + Duration::from_secs(30) });
                s.toast = None;
                return;
            }
        }
        if cfg.in_pill || id == 0 {
            s.toast = Some(Toast { note, until: now + Duration::from_secs(cfg.seconds.max(2) as u64), to: To::Sender });
        }
    }
    pub(super) fn dismiss_note(&mut self, id: u32) {
        self.st.notes.retain(|n| n.id != id);
        if self.st.toast.as_ref().is_some_and(|t| t.note.id == id) {
            self.st.toast = None;
        }
    }
    pub(super) fn home_action(&mut self, a: Act) {
        let s = &mut self.st;
        match a {
            Act::Media(c) => {
                if !self.testing {
                    std::thread::spawn(move || media::command(c));
                }
            }
            Act::Focus | Act::Timer(_) => {
                s.timer = Some(if let Act::Timer(secs) = a { new_timer(secs, false) } else { new_timer(s.cfg.home.focus_minutes * 60, true) });
                self.save_timer();
                self.open(None);
            }
            Act::TimerStop => {
                s.timer = None;
                self.save_timer();
            }
            Act::TimerPause => {
                if let Some(t) = &mut s.timer {
                    if let Some(d) = t.paused.take() {
                        t.ends = Instant::now() + d;
                    } else {
                        t.paused = Some(t.left());
                    }
                }
                self.save_timer();
            }
            Act::Submit(Field::Timer) => {
                if let Some(n) = quickadd::duration(s.draft(Field::Timer)) {
                    s.drafts.remove(&Field::Timer);
                    self.act(Act::Timer(n));
                }
            }
            Act::Tab(t) => {
                s.tab = t;
                s.field = None;
                self.scroll = 0.;
            }
            Act::Day(day) => s.day = day,
            Act::Month => s.month ^= true,
            Act::Submit(f @ (Field::Todo | Field::Agenda)) => {
                let Some(e) = quickadd::parse(s.draft(f).trim(), s.today()) else { return };
                let day = if f == Field::Agenda && e.day == s.today() { s.day } else { e.day };
                if f == Field::Todo && e.minutes.is_none() {
                    s.todos.push(Todo { text: e.title, done: false, day });
                    save("todos.json", &s.todos);
                } else {
                    s.own.push(OwnEvent { title: e.title, start: day.at(e.minutes.unwrap_or_default()) });
                    s.day = day;
                    save("events.json", &s.own);
                }
                s.drafts.remove(&f);
            }
            Act::EventDelete(i) if i < s.own.len() => {
                s.own.remove(i);
                save("events.json", &s.own);
            }
            Act::TodoDone(i) | Act::TodoDelete(i) if i < s.todos.len() => {
                if matches!(a, Act::TodoDone(_)) {
                    s.todos[i].done ^= true;
                } else {
                    s.todos.remove(i);
                }
                save("todos.json", &s.todos);
            }
            Act::NoteOpen(id) | Act::NoteDismiss(id) => {
                let open = matches!(a, Act::NoteOpen(_));
                self.dismiss_note(id);
                if open {
                    self.open(None);
                }
                if id != 0 {
                    self.send(json!({"type":"notification","id":id,"action":if open{"open"}else{"dismiss"}}));
                }
            }
            Act::NotesClear => {
                let ids: Vec<_> = s.notes.iter().map(|n| n.id).collect();
                for id in ids {
                    self.home_action(Act::NoteDismiss(id));
                }
            }
            Act::ScreenDay(d) => s.screen_day = d,
            Act::Wallpaper(path) if !self.testing => {
                apps::report(os::wallpaper::set(&path));
                self.background();
            }
            _ => self.app_act(a),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timer_bounds() {
        assert_eq!(new_timer(i64::MAX, true).total, 365 * 86400);
        assert_eq!(new_timer(-1, false).total, 1);
    }
}
