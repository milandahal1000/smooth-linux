use super::*;
use crate::search;
use smooth_core::edit::Move;

impl Shell {
    pub(super) fn windows(&mut self, v: &Value) {
        let Some(array) = v.as_array() else { return };
        let s = &mut self.st;
        s.owner.clear();
        s.attention.clear();
        s.active = 0;
        s.wins.clear();
        for w in array {
            let Some(id) = w["id"].as_i64().map(|n| n as isize) else { continue };
            let app = string(&w["app"]).to_owned();
            if w["focused"] == true {
                s.active = id
            }
            if w["urgent"] == true {
                s.attention.insert(id);
            }
            s.owner.insert(id, app.clone());
            s.wins.push(os::wins::Win {
                hwnd: id,
                title: string(&w["title"]).into(),
                aumid: app,
                exe: String::new(),
                pid: w["pid"].as_u64().unwrap_or_default() as u32,
                minimized: w["minimized"] == true,
                monitor: number(&w["monitor"]) as isize,
            });
        }
        self.arrange();
        if self.panel == Some(What::Switcher) {
            self.filter();
        }
    }
    pub(super) fn arrange(&mut self) {
        let s = &mut self.st;
        let wins: Vec<_> = s.wins.iter().map(|w| (w.hwnd, w.aumid.clone())).collect();
        let pins = s.pins().to_vec();
        s.tasks = smooth_core::tasks::arrange(&mut s.order, &pins, &wins, &s.cfg.bar.hidden_apps);
    }
    fn filter(&mut self) {
        let q = self.st.draft(Field::Filter).to_lowercase();
        self.st.switch = self.st.wins.iter().filter(|w| w.title.to_lowercase().contains(&q) || self.st.app_name(&w.aumid).to_lowercase().contains(&q)).map(|w| w.hwnd).collect();
        self.st.selected = self.st.selected.min(self.st.switch.len().saturating_sub(1));
    }
    pub(super) fn shortcut(&mut self, key: &str, shift: bool) {
        match key {
            "start" => self.act(Act::Toggle(What::Start)),
            "tray" => self.open(Some(What::Quick(Quick::Tray))),
            "quick" => self.act(Act::Toggle(What::Quick(Quick::Main))),
            "clips" => self.act(Act::Toggle(What::Clips)),
            "switcher" => {
                if self.panel != Some(What::Switcher) {
                    self.open(Some(What::Switcher));
                    self.filter();
                }
                self.step(shift);
            }
            _ => {
                if let Some(app) = key.parse::<usize>().ok().and_then(|i| i.checked_sub(1)).and_then(|i| self.st.tasks.get(i)) {
                    self.act(if shift { Act::NewWindow(app.id.clone()) } else { Act::App(app.id.clone()) });
                }
            }
        }
    }
    fn step(&mut self, back: bool) {
        let n = match self.panel {
            Some(What::Switcher) => self.st.switch.len(),
            Some(What::Clips) => self.st.clips.len(),
            _ => self.st.results.len().min(crate::views::start::ROWS),
        };
        if n > 0 {
            self.st.selected = (self.st.selected + if back { n - 1 } else { 1 }) % n;
        }
    }
    pub(super) fn edit_key(&mut self, v: &Value) -> bool {
        let key = string(&v["key"]);
        let ctrl = v["ctrl"] == true;
        let shift = v["shift"] == true;
        let switcher = self.panel == Some(What::Switcher);
        if v["pressed"] == false {
            if switcher && matches!(key, "Alt_L" | "Alt_R") {
                self.select();
            }
            return true;
        }
        if self.clip_key(v) {
            return true;
        }
        if matches!(key, "Escape") {
            return false;
        }
        if switcher {
            if let Ok(i @ 1..=9) = key.parse::<usize>() {
                if i <= self.st.switch.len() {
                    self.st.selected = i - 1;
                    self.select();
                }
                return true;
            }
            if key == "Delete" {
                if let Some(id) = self.st.switch.get(self.st.selected) {
                    self.act(Act::CloseWindow(*id));
                }
                return true;
            }
        }
        if (key == "Tab" && switcher) || matches!(key, "Up" | "Down") || switcher && matches!(key, "Left" | "Right") {
            self.step(shift || matches!(key, "Up" | "Left"));
            return true;
        }
        if self.focus.is_some() && matches!(key, "Return" | "space") {
            return false;
        }
        let Some(f) = self.st.field else { return false };
        if matches!(key, "Return" | "KP_Enter") {
            self.select();
            return true;
        }
        let t = self.st.drafts.entry(f).or_default();
        let left = if ctrl { Move::WordLeft } else { Move::Left };
        let right = if ctrl { Move::WordRight } else { Move::Right };
        match key {
            "Left" => t.go(left, shift),
            "Right" => t.go(right, shift),
            "Home" => t.go(Move::Start, shift),
            "End" => t.go(Move::End, shift),
            "BackSpace" => t.delete(left),
            "Delete" => t.delete(right),
            "a" if ctrl => t.select_all(),
            "c" | "x" if ctrl => {
                let text = t.selected();
                if text.is_empty() {
                    return true;
                }
                if key == "x" {
                    t.insert("");
                }
                self.send(json!({"type":"clipboard","text":text}));
                if key == "c" {
                    return true;
                }
            }
            "Paste" => t.insert(string(&v["text"])),
            "Tab" | "ISO_Left_Tab" => return false,
            _ if !ctrl && (switcher || v["alt"] != true) => {
                let text = string(&v["text"]);
                if text.is_empty() || text.chars().any(char::is_control) {
                    return true;
                }
                t.insert(text);
            }
            _ => return true,
        }
        let q = self.st.draft(f).to_owned();
        self.st.selected = 0;
        self.scroll = 0.;
        match f {
            Field::Search => {
                self.st.results = search::results(&self.st, &q);
                if self.st.cfg.search.files && q.chars().count() >= 3 {
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        let hits = os::files::search(&q, 8);
                        let _ = tx.send(Event::Files(q, hits));
                    });
                }
            }
            Field::Filter => self.filter(),
            Field::Clips => self.st.clips = self.st.stash.find(&q, self.st.sort),
            _ => {}
        }
        true
    }
    fn select(&mut self) {
        let i = self.st.selected;
        match self.st.field {
            Some(Field::Search) => self.act(Act::Result(i)),
            Some(Field::Filter) => {
                if let Some(id) = self.st.switch.get(i) {
                    self.act(Act::Window(*id))
                } else {
                    self.open(None)
                }
            }
            Some(Field::Clips) => {
                if let Some(id) = self.st.clips.get(i) {
                    self.act(Act::Paste(*id))
                }
            }
            Some(f) => self.act(Act::Submit(f)),
            None => {}
        }
    }
    pub(super) fn app_act(&mut self, a: Act) {
        let mut changed = false;
        match a {
            Act::App(id) => {
                let wins = self.st.windows_on(&id, self.st.monitor);
                match wins.as_slice() {
                    [] => self.act(Act::Launch(id)),
                    [w] => {
                        let h = w.hwnd;
                        self.open(None);
                        self.send(json!({"type":"window","action":"toggle","id":h}));
                    }
                    _ => self.open(Some(What::Windows(id))),
                }
            }
            Act::Windows(id) => self.open(Some(What::Windows(id))),
            Act::NewWindow(id) => {
                self.open(None);
                report(os::apps::new_window(&id));
            }
            Act::Launch(id) => {
                self.open(None);
                report(os::apps::launch(&id));
            }
            Act::Pin(ref id) | Act::Unpin(ref id) => {
                let on = matches!(a, Act::Pin(_));
                let pins = self.st.pins().to_vec();
                update(self.st.cfg.bar.pins.get_or_insert(pins), id, on);
                changed = true;
            }
            Act::StartPin(id, on) => {
                let pins = crate::views::start::pinned(&self.st);
                update(self.st.cfg.bar.start_pins.get_or_insert(pins), &id, on);
                changed = true;
            }
            Act::HideApp(id) => {
                update(&mut self.st.cfg.bar.hidden_apps, &id, true);
                changed = true;
            }
            Act::ResetIcon(id) => {
                self.st.cfg.bar.icons.remove(&id);
                changed = true;
            }
            Act::Uninstall(id) => {
                if let Some(n) = id.strip_prefix("steam:").and_then(|n| n.parse::<u32>().ok()) {
                    report(os::apps::open(&format!("steam://uninstall/{n}")));
                }
            }
            Act::CloseApp(id) | Act::EndTask(id) => {
                let ids: Vec<_> = self.st.windows_on(&id, self.st.monitor).iter().map(|w| w.hwnd).collect();
                for id in ids {
                    self.act(Act::CloseWindow(id));
                }
            }
            Act::Window(id) => {
                self.open(None);
                self.send(json!({"type":"window","id":id,"action":"focus"}));
            }
            Act::CloseWindow(id) => self.send(json!({"type":"window","id":id,"action":"close"})),
            Act::Result(i) => {
                if let Some(h) = self.st.results.get(i) {
                    self.act(h.act.clone())
                }
            }
            Act::Url(u) => {
                self.open(None);
                report(os::apps::open(&u));
            }
            Act::Reveal(path) => {
                if let Some(dir) = std::path::Path::new(&path).parent() {
                    self.open(None);
                    report(os::apps::open(&dir.to_string_lossy()));
                }
            }
            _ => {}
        }
        if changed {
            self.save();
            search::pins_changed(&mut self.st);
        }
    }
}
fn update(pins: &mut Vec<String>, id: &str, on: bool) {
    pins.retain(|v| v != id);
    if on {
        pins.push(id.to_owned());
    }
}
pub(super) fn report(result: io::Result<()>) {
    if let Err(e) = result {
        eprintln!("Smooth: {e}");
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pin_is_unique_and_removable() {
        let mut v = vec![];
        for _ in 0..2 {
            update(&mut v, "example.desktop", true);
        }
        assert_eq!(v, ["example.desktop"]);
        update(&mut v, "example.desktop", false);
        assert!(v.is_empty());
    }
}
