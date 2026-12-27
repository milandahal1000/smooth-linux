//! Linux event loop. Only the Rust thread owns State. Other threads send
//! messages, never touch Cairo objects or hold a lock during a repaint.
mod apps;
mod bridge;
mod clips;
mod feeds;
mod home;
mod install;
mod media;
mod meter;
mod scene;
mod system;
pub(crate) mod tray;
use crate::state::*;
use bridge::Event;
use serde_json::{json, Value};
use smooth_compose::{Bitmap, Gfx};
use smooth_core::{
    color::{rgb, Color, Palette},
    config::{Config, Island, Lang, Theme},
    rect, Rect,
};
use smooth_platform::{self as os, util};
use std::{
    collections::HashSet,
    io,
    os::unix::net::UnixStream,
    path::PathBuf,
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

pub fn run(args: &[String]) -> io::Result<()> {
    let arg = args.first().map(String::as_str).unwrap_or("");
    match arg {
        "--install" => return install::install(),
        "--uninstall" => return install::uninstall(),
        "--version" => println!("Smooth {}", env!("CARGO_PKG_VERSION")),
        "-h" | "--help" => println!(
            "Smooth for GNOME 51 on Wayland
  smooth                      Run the bar or show settings if already running
  smooth --try                Preview without replacing the panel or shortcuts
  smooth --quit               Stop the running copy
  smooth --restore            Return panel and shortcuts to GNOME
  smooth --install            Install for this user, including the GNOME extension
  smooth --uninstall          Remove the installed files and keep user data
  smooth --render VIEW PNG    Render a view offline (bar, start, home, quick, ...)
  smooth --version            Print the version"
        ),
        "--claude-statusline" => return feeds::claude_statusline(),
        "--render" => return crate::render::run(&args[1..]),
        "--quit" | "--restore" => match bridge::control(&bridge::dir()?, &arg[2..]) {
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {}
            res => res?,
        },
        "" | "--try" => {
            let dir = bridge::dir()?;
            let server = match bridge::Server::bind(&dir) {
                Err(e) if e.kind() == io::ErrorKind::AddrInUse => return bridge::control(&dir, "settings"),
                res => res?,
            };
            let (tx, rx) = mpsc::channel();
            server.listen(tx.clone())?;
            let mut app = Shell::new(dir, arg == "--try", tx)?;
            eprintln!("Waiting for the Smooth GNOME Shell extension…");
            app.run(rx)?;
        }
        _ => return Err(io::Error::other(format!("Unknown option {arg}. See smooth --help."))),
    }
    Ok(())
}
struct Shell {
    st: State,
    markup: Option<clips::Markup>,
    feeds: feeds::Feeds,
    gfx: Rc<Gfx>,
    backdrop: Option<Rc<Bitmap>>,
    wall_generation: u64,
    dir: PathBuf,
    trial: bool,
    testing: bool,
    tx: mpsc::Sender<Event>,
    peer: Option<(usize, UnixStream)>,
    monitors: Vec<scene::Monitor>,
    targets: Vec<scene::Target>,
    frames: HashSet<PathBuf>,
    retired: HashSet<PathBuf>,
    panel: Option<What>,
    panel_bounds: Option<Rect>,
    hover_preview: bool,
    scroll: f32,
    max_scroll: f32,
    at: (f32, f32),
    pointer: (f32, f32),
    focus: Option<usize>,
    down: Option<(usize, f32, f32)>,
    hover: Option<(Instant, Option<String>)>,
    quit: bool,
}
fn config_file() -> PathBuf {
    util::config_dir().join("config.toml")
}
fn number(v: &Value) -> f32 {
    v.as_f64().unwrap_or_default() as f32
}
fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
impl Shell {
    fn new(dir: PathBuf, trial: bool, tx: mpsc::Sender<Event>) -> io::Result<Self> {
        for e in std::fs::read_dir(&dir)?.flatten() {
            if e.file_name().to_string_lossy().starts_with("layer-") && e.path().extension().is_some_and(|s| s == "png") {
                let _ = std::fs::remove_file(e.path());
            }
        }
        use std::os::unix::fs::DirBuilderExt;
        for path in [util::data_dir(), util::config_dir()] {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
        }
        let mut st = State::new(Config::load(&config_file()), util::system_look());
        st.autostart = install::autostart();
        st.user = std::env::var("USER").unwrap_or_default();
        st.accent = rgb(st.look.accent.unwrap_or(0x7aa2f7));
        let gfx = Gfx::new()?;
        let mut app = Self {
            st,
            markup: None,
            feeds: Default::default(),
            gfx,
            backdrop: None,
            wall_generation: 0,
            dir,
            trial,
            testing: std::env::var_os("SMOOTH_TEST").is_some(),
            tx,
            peer: None,
            monitors: vec![],
            targets: vec![],
            frames: HashSet::new(),
            retired: HashSet::new(),
            panel: None,
            panel_bounds: None,
            hover_preview: false,
            scroll: 0.,
            max_scroll: 0.,
            at: (0., 0.),
            pointer: (-1., -1.),
            focus: None,
            down: None,
            hover: None,
            quit: false,
        };
        app.appearance();
        app.load_home();
        app.load_stash();
        if !app.testing {
            let tx = app.tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Event::Catalog(os::apps::list(), os::apps::taskbar_pins(), vec![]));
            });
        }
        app.st.taskbar_pins = os::apps::taskbar_pins();
        app.arrange();
        if !app.testing {
            tray::start(app.tx.clone(), trial);
        }
        Ok(app)
    }
    fn appearance(&mut self) {
        let st = &mut self.st;
        let c = &st.cfg;
        smooth_core::i18n::set_polish(match c.general.language {
            Lang::Auto => st.look.polish,
            Lang::En => false,
            Lang::Pl => true,
        });
        let dark = match c.look.theme {
            Theme::Auto => st.look.dark,
            Theme::Dark => true,
            Theme::Light => false,
        };
        let accent = if c.look.accent == "windows" { st.look.accent.map(rgb) } else { Color::parse(&c.look.accent) };
        st.pal = Palette::new(dark, accent.unwrap_or(st.accent), c.look.tint);
        if !st.look.transparency || c.look.glass == smooth_core::config::Glass::Solid {
            st.pal.tint = (st.pal.solid, st.pal.solid);
        }
        self.gfx.shared.set_family(&c.look.font);
    }
    fn send(&mut self, v: Value) {
        if let Some((_, s)) = &mut self.peer {
            if let Err(e) = bridge::send(s, &v) {
                eprintln!("Smooth: {e}");
                self.peer = None;
            }
        }
    }
    fn run(&mut self, rx: mpsc::Receiver<Event>) -> io::Result<()> {
        let mut next = Instant::now();
        let mut ping = next;
        let mut changed = false;
        // A bounded queue coalesces requests if hardware is slow to answer.
        let (sample, requests) = mpsc::sync_channel(1);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            while let Ok(detail) = requests.recv() {
                if tx.send(Event::System(Box::new(system::poll(detail)))).is_err() {
                    break;
                }
            }
        });
        let mut sample_at = next;
        let mut process_panel = false;
        let (players, listen) = mpsc::sync_channel(1);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            while listen.recv().is_ok() {
                if tx.send(Event::Media(Box::new(media::poll()))).is_err() {
                    break;
                }
            }
        });
        // Decode outside the event loop. Reserve the requested keys in
        // the cache so a repaint won't enqueue the same icon twice.
        let (pictures, loads) = mpsc::channel::<Vec<String>>();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            while let Ok(keys) = loads.recv() {
                for chunk in keys.chunks(8) {
                    let decoded: Vec<_> = chunk.iter().filter_map(|k| crate::icons::load(k).map(|p| (k.clone(), p))).collect();
                    if !decoded.is_empty() && tx.send(Event::Pictures(decoded)).is_err() {
                        return;
                    }
                }
            }
        });
        let mut meter = meter::Meter::new(self.tx.clone());
        let enable_wave = !self.testing && std::env::var("SMOOTH_WAVE").as_deref() == Ok("1");
        let mut wave_visible = false;
        while !self.quit {
            let wake = self.hover.as_ref().map_or(next, |(t, _)| next.min(*t));
            let first = rx.recv_timeout(wake.saturating_duration_since(Instant::now())).ok();
            for event in first.into_iter().chain(rx.try_iter().take(64)) {
                match event {
                    Event::Connected(id, s) => {
                        wave_visible = false;
                        self.peer = Some((id, s));
                        self.open(None);
                        ping = Instant::now();
                    }
                    Event::Closed(id) if self.current(id) => {
                        wave_visible = false;
                        self.peer = None;
                        self.open(None);
                    }
                    Event::Message(id, v) if self.current(id) && v["type"] == "wave" => wave_visible = v["visible"] == true,
                    Event::Levels(values) if wave_visible && self.peer.is_some() => {
                        self.st.levels = values;
                        self.send(json!({"type":"levels","values":self.st.levels}));
                    }
                    Event::Message(id, v) if self.current(id) => changed |= self.event(&v),
                    Event::Files(q, hits) if self.st.draft(Field::Search) == q => {
                        self.st.results = crate::search::results(&self.st, &q);
                        self.st.results.extend(hits.iter().map(crate::search::file_hit));
                        crate::search::sort(&mut self.st.results);
                        changed = true;
                    }
                    Event::Media(m) if self.st.cfg.home.media => changed |= m.apply(&mut self.st),
                    Event::Tray(u) => changed |= u.apply(&mut self.st),
                    Event::System(snapshot) => {
                        let volume = self.st.volume_until;
                        let device = self.st.sound.device.clone();
                        changed |= snapshot.apply(&mut self.st);
                        if device != self.st.sound.device {
                            meter.set_active(false);
                        }
                        if !self.st.cfg.general.media_keys {
                            self.st.volume_until = volume;
                        }
                    }
                    Event::Wallpaper(generation, p) if generation == self.wall_generation => {
                        self.set_background(p);
                        changed = true;
                    }
                    Event::Pictures(loaded) => {
                        let mut cache = self.st.icons.borrow_mut();
                        for (key, p) in loaded {
                            // Removed clipboard items must stay removed even
                            // if a thumbnail was still decoding.
                            if let Some(slot @ None) = cache.get_mut(&key) {
                                *slot = Some(Bitmap::new(p.w, p.h, p.bgra));
                                changed = true;
                            }
                        }
                    }
                    Event::Catalog(list, pins, recent) => {
                        changed |= self.st.apps != list || self.st.taskbar_pins != pins;
                        self.st.apps = list;
                        self.st.taskbar_pins = pins;
                        self.st.recent = recent;
                        self.arrange();
                        if self.panel == Some(What::Start) {
                            self.st.results = crate::search::refresh(&self.st, self.st.draft(Field::Search), &self.st.results);
                            changed = true;
                        }
                    }
                    Event::Icon(id, file) => {
                        self.st.cfg.bar.icons.insert(id, file);
                        self.save();
                        changed = true;
                    }
                    Event::Control(c) => {
                        if c == "quit" || c == "restore" {
                            self.quit = true;
                            break;
                        }
                        if c == "settings" {
                            self.open(Some(What::Settings(Page::General)));
                            changed = true;
                        }
                    }
                    _ => {}
                }
            }
            if self.hover.as_ref().is_some_and(|(t, _)| *t <= Instant::now()) {
                if let Some((_, id)) = self.hover.take() {
                    self.open(id.map(What::Windows));
                    self.hover_preview = self.panel.is_some();
                    changed = true;
                }
            }
            if self.peer.is_some() && Instant::now() >= ping {
                self.send(json!({"type":"ping"}));
                ping = Instant::now() + Duration::from_secs(5);
            }
            let detail = matches!(self.panel, Some(What::Widget(Island::Cpu | Island::Memory)));
            if detail && !process_panel {
                sample_at = Instant::now();
                next = sample_at;
            }
            process_panel = detail;
            if Instant::now() >= next {
                let now = util::local_now();
                changed |= self.st.now / 60 != now / 60;
                self.st.now = now;
                changed |= self.tick_home();
                changed |= self.expire_shot();
                if self.peer.is_some() && !self.testing {
                    changed |= self.feeds.tick(&mut self.st);
                }
                if self.peer.is_some() && !self.testing && Instant::now() >= sample_at {
                    let _ = sample.try_send(detail);
                    if self.st.cfg.home.media || self.st.track.is_some() {
                        let _ = players.try_send(());
                    }
                    sample_at = next + Duration::from_secs(2);
                }
                if self.st.volume_until.is_some_and(|t| t <= Instant::now()) {
                    self.st.volume_until = None;
                    changed = true;
                }
                next = Instant::now() + Duration::from_secs(1);
            }
            meter.set_active(enable_wave && wave_visible && self.peer.is_some() && self.st.look.animations && self.st.track.as_ref().is_some_and(|t| t.playing) && self.st.cfg.home.media);
            if changed && self.peer.is_some() && !self.quit {
                let scene = self.scene()?;
                self.send(scene);
                let wanted: Vec<_> = self.st.wanted.borrow_mut().drain().collect();
                if !wanted.is_empty() && !self.testing {
                    let mut cache = self.st.icons.borrow_mut();
                    for key in &wanted {
                        cache.entry(key.clone()).or_default();
                    }
                    let _ = pictures.send(wanted);
                }
                changed = false;
            }
        }
        self.send(json!({"type":"restore"}));
        Ok(())
    }
    fn current(&self, id: usize) -> bool {
        self.peer.as_ref().is_some_and(|(n, _)| *n == id)
    }
    fn event(&mut self, v: &Value) -> bool {
        match string(&v["type"]) {
            "hello" => {
                let Ok(monitors) = serde_json::from_value::<Vec<scene::Monitor>>(v["monitors"].clone()) else { return false };
                if monitors.is_empty() || monitors.len() > 32 || monitors.iter().any(|m| m.w < 100. || m.h < 100. || m.w > 32768. || m.h > 32768.) {
                    return false;
                }
                self.st.main = monitors.iter().position(|m| m.primary).unwrap_or(0) as isize;
                self.st.monitor = self.st.main;
                self.monitors = monitors;
                self.windows(&v["windows"]);
                self.st.look.animations = v["animations"].as_bool().unwrap_or(true);
            }
            "look" => {
                self.st.look = util::system_look();
                self.background();
            }
            "clipboard" | "picked" => return self.clipboard(v),
            "notification" if !self.testing => self.notification(v),
            "dismissed" => self.dismiss_note(v["id"].as_u64().unwrap_or_default() as u32),
            "windows" => self.windows(&v["windows"]),
            "shortcut" => {
                if let Some(index) = v["monitor"].as_u64().filter(|i| (*i as usize) < self.monitors.len()) {
                    self.st.monitor = if self.st.cfg.bar.all_screens { index as isize } else { self.st.main };
                }
                self.shortcut(string(&v["key"]), v["shift"] == true)
            }
            "conflict" => {
                eprintln!("Smooth is running alongside Dash to Panel. Disable Dash to Panel before switching to panel replacement.");
                return false;
            }
            "dismiss" => self.open(None),
            "pointer" => return self.pointer_event(v),
            "key" => {
                if !self.edit_key(v) {
                    self.key(v)
                }
            }
            _ => return false,
        }
        true
    }
    fn open(&mut self, w: Option<What>) {
        self.st.selected = 0;
        self.st.field = match w {
            Some(What::Start) => Some(Field::Search),
            Some(What::Switcher) => Some(Field::Filter),
            Some(What::Clips) => Some(Field::Clips),
            _ => None,
        };
        if let Some(f) = self.st.field {
            self.st.drafts.remove(&f);
        }
        self.st.results.clear();
        self.hover = None;
        self.hover_preview = false;
        self.markup = None;
        self.panel = w;
        if self.panel == Some(What::Start) && !self.testing {
            let tx = self.tx.clone();
            self.st.recent.clear();
            let recent = self.st.cfg.search.recent;
            std::thread::spawn(move || {
                let _ = tx.send(Event::Catalog(os::apps::list(), os::apps::taskbar_pins(), if recent { os::files::recent(6) } else { vec![] }));
            });
        }
        if self.panel == Some(What::Clips) {
            self.refresh_clips();
        }
        if matches!(self.panel, Some(What::Settings(_))) {
            let s = &mut self.st;
            for (field, value) in [(Field::Github, &s.cfg.feeds.github), (Field::Name, &s.cfg.general.name), (Field::Font, &s.cfg.look.font)] {
                s.drafts.insert(field, smooth_core::edit::TextBox::new(value));
            }
        }
        self.focus = None;
        self.scroll = 0.;
    }
    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        self.targets.iter().rposition(|t| t.spot.r.contains(x, y))
    }
    fn pointer_event(&mut self, v: &Value) -> bool {
        if self.markup.is_some() {
            return self.draw_input(v);
        }
        let (x, y) = (number(&v["x"]), number(&v["y"]));
        let hit = self.hit(x, y);
        let old = self.hit(self.pointer.0, self.pointer.1);
        self.pointer = (x, y);
        match string(&v["kind"]) {
            "leave" => {
                self.pointer = (-1., -1.);
                self.hover = matches!(self.panel, Some(What::Windows(_))).then(|| (Instant::now() + Duration::from_millis(450), None));
                return old.is_some();
            }
            "move" => {
                // Crossing the gap from the app icon arms a dismissal timer.
                // Even the empty padding around the thumbnail cancels it.
                if matches!(self.panel, Some(What::Windows(_))) && self.panel_bounds.is_some_and(|r| r.contains(x, y)) {
                    self.hover = None;
                    return hit != old;
                }
                if hit != old && self.panel == Some(What::Clips) {
                    if let Some(t) = hit.and_then(|i| self.targets.get(i)) {
                        if let Act::Paste(id) = t.spot.act {
                            if let Some(n) = self.st.clips.iter().position(|&k| k == id) {
                                self.st.selected = n;
                            }
                        }
                    }
                }
                if hit != old && self.down.is_none() && matches!(self.panel, None | Some(What::Windows(_))) {
                    self.hover = matches!(self.panel, Some(What::Windows(_))).then(|| (Instant::now() + Duration::from_millis(450), None));
                    if let Some(t) = hit.and_then(|i| self.targets.get(i)) {
                        if let Act::App(id) = &t.spot.act {
                            self.at = (x, y);
                            self.st.monitor = t.monitor;
                            if !self.st.windows_on(id, t.monitor).is_empty() {
                                self.hover = Some((Instant::now() + Duration::from_millis(350), Some(id.clone())));
                            }
                        }
                    }
                }
                return hit != old;
            }
            "scroll" => self.scroll = (self.scroll + number(&v["delta"]) * 42.).clamp(0., self.max_scroll),
            "down" => {
                self.hover = None;
                self.down = hit.map(|i| (i, x, y));
                self.focus = None;
            }
            "up" => {
                let Some((i, x0, y0)) = self.down.take() else { return false };
                let Some(t) = self.targets.get(i) else { return false };
                self.st.monitor = t.monitor;
                self.at = (x, y);
                if let Act::Slide(slide) = &t.spot.act {
                    let r = t.spot.r;
                    self.slide(slide.clone(), ((x - r.x - r.h / 2.) / (r.w - r.h).max(1.)).clamp(0., 1.));
                } else if (x - x0).hypot(y - y0) > 8. {
                    if let Some(id) = t.spot.take {
                        self.act(Act::StashCopy(id));
                    } else if let Act::Window(id) = t.spot.act {
                        if let Some((monitor, _)) = self.monitors.iter().enumerate().find(|(_, m)| rect(m.x, m.y, m.w, m.h).contains(x, y)) {
                            self.send(json!({"type":"window","action":"move","id":id,"monitor":monitor,"x":x,"y":y}));
                            self.open(None);
                        }
                    } else if let (Some(a), Some(b)) = (&t.spot.drag, hit.and_then(|j| self.targets[j].spot.drag.as_ref())) {
                        let order = &mut self.st.order;
                        if let (Some(from), Some(to)) = (order.iter().position(|i| i == a), order.iter().position(|i| i == b)) {
                            let item = order.remove(from);
                            order.insert(to, item);
                            let pins = self.st.pins().to_vec();
                            self.st.cfg.bar.pins = Some(self.st.order.iter().filter(|id| pins.contains(id)).cloned().collect());
                            self.save();
                        }
                    } else if let (Some(a), Some(b)) = (t.island, hit.and_then(|j| self.targets[j].island)) {
                        let order = &mut self.st.cfg.bar.order;
                        if let (Some(a), Some(b)) = (order.iter().position(|k| *k == a), order.iter().position(|k| *k == b)) {
                            let item = order.remove(a);
                            order.insert(b, item);
                            self.save();
                        }
                    }
                } else if hit == Some(i) {
                    let a = if v["button"] == 2 {
                        match &t.spot.act {
                            Act::App(id) if self.st.cfg.bar.middle_click_closes => Act::CloseApp(id.clone()),
                            Act::App(id) => Act::NewWindow(id.clone()),
                            _ => Act::None,
                        }
                    } else if v["button"] == 3 {
                        if matches!(t.spot.alt, Act::None) && t.island.is_some() {
                            Act::Open(What::Menu(Menu::Bar))
                        } else {
                            t.spot.alt.clone()
                        }
                    } else {
                        t.spot.act.clone()
                    };
                    self.act(a);
                }
            }
            _ => return false,
        }
        true
    }
    fn key(&mut self, v: &Value) {
        match string(&v["key"]) {
            "Escape" => self.open(None),
            "Left" | "Right" => {
                if let Some(t) = self.focus.and_then(|i| self.targets.get(i)) {
                    if let Act::Slide(s) = &t.spot.act {
                        self.slide(s.clone(), (t.spot.value + if v["key"] == "Left" { -0.05 } else { 0.05 }).clamp(0., 1.));
                    }
                }
            }
            "Tab" => {
                let mut iter = self.targets.iter().enumerate().filter(|(_, t)| t.island.is_none()).map(|(i, _)| i);
                self.focus = if v["shift"] == true {
                    iter.clone().rev().find(|i| Some(*i) < self.focus).or_else(|| iter.next_back())
                } else {
                    iter.clone().find(|i| Some(*i) > self.focus).or_else(|| iter.next())
                };
            }
            "Return" | "space" => {
                if let Some(t) = self.focus.and_then(|i| self.targets.get(i)) {
                    self.act(t.spot.act.clone())
                }
            }
            _ => {}
        }
    }
    fn save(&mut self) {
        self.st.cfg.repair();
        self.arrange();
        self.appearance();
        if let Err(e) = self.st.cfg.save(&config_file()) {
            eprintln!("Could not save settings: {e}");
        }
    }
    fn slide(&mut self, slide: Slide, v: f32) {
        use smooth_core::config::Bar;
        match slide {
            Slide::Seek => {
                if let Some(track) = &self.st.track {
                    self.act(Act::Media(os::media::Cmd::Seek(v as f64 * track.duration)));
                }
            }
            Slide::Tint => {
                self.st.cfg.look.tint = 0.3 + v * 0.65;
                self.save();
            }
            Slide::IconSize => {
                self.st.cfg.bar.icon_size = Bar::ICON_SIZE_MIN + v * (Bar::ICON_SIZE_MAX - Bar::ICON_SIZE_MIN);
                self.save();
            }
            _ if !self.testing => {
                system::action(&Act::Slide(slide), &self.st, v);
            }
            _ => {}
        }
    }
    fn act(&mut self, a: Act) {
        if matches!(self.panel, Some(What::Menu(_))) {
            self.open(None);
        }
        match a {
            Act::Toggle(w) if self.panel.as_ref() == Some(&w) => self.open(None),
            Act::Open(w) | Act::Toggle(w) => self.open(Some(w)),
            Act::Close => self.open(None),
            Act::Set(f) => {
                let dark = self.st.pal.dark;
                f(&mut self.st.cfg);
                self.save();
                if self.st.pal.dark != dark {
                    self.background();
                }
                if !self.st.cfg.home.media {
                    self.st.track = None;
                    self.st.cover = None;
                    self.st.players.clear();
                }
            }
            Act::Quit => self.quit = true,
            Act::Field(f) => {
                self.st.field = Some(f);
                self.focus = None;
            }
            Act::Tray(i) | Act::TrayMenu(i) => {
                if let Some(menu) = tray::click(&self.st, i, matches!(a, Act::TrayMenu(_)), self.at) {
                    self.open(Some(What::Menu(menu)));
                }
            }
            Act::TrayCommand(key, id) => tray::choose(&key, id),
            Act::Autostart(on) if !self.testing => {
                apps::report(install::set_autostart(on));
                self.st.autostart = install::autostart();
            }
            Act::Submit(f @ (Field::Name | Field::Font)) => {
                let input = self.st.draft(f).trim().to_string();
                if f == Field::Name {
                    self.st.cfg.general.name = input;
                } else {
                    self.st.cfg.look.font = input;
                }
                self.st.field = None;
                self.save();
            }
            Act::ChooseIcon(id) if !self.testing => {
                let tx = self.tx.clone();
                self.open(None);
                std::thread::spawn(move || {
                    let result = std::process::Command::new("zenity").args(["--file-selection", "--file-filter=*.png *.jpeg *.jpg *.webp *.bmp *.ico"]).output();
                    if let Ok(out) = result {
                        let path = String::from_utf8_lossy(&out.stdout).trim_end().to_owned();
                        if out.status.success() && std::path::Path::new(&path).is_absolute() && os::image::load(&path, 96).is_ok() {
                            let _ = tx.send(Event::Icon(id, path));
                        }
                    } else {
                        eprintln!("Install zenity to select icons.");
                    }
                });
            }
            Act::Mixer => self.st.mixer ^= true,
            _ if !self.testing && system::action(&a, &self.st, 0.) => {
                if matches!(a, Act::Session(_) | Act::Connect(..)) {
                    self.open(None);
                }
            }
            a @ (Act::Submit(Field::Github | Field::Limits | Field::Town | Field::Calendar) | Act::Town(_) | Act::Agent(_) | Act::ClaudeSetup) if !self.testing => {
                if self.feeds.action(&mut self.st, a) {
                    self.save();
                }
            }
            _ if self.clip_act(&a) => {}
            _ => self.home_action(a),
        }
    }
}
impl Drop for Shell {
    fn drop(&mut self) {
        for path in self.frames.union(&self.retired) {
            let _ = std::fs::remove_file(path);
        }
    }
}
