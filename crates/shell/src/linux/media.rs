//! MPRIS transport. D-Bus round trips and image decoding run on a worker.
//! Only the small snapshot is delivered to the shell thread.
use crate::state::State;
use gio::{prelude::*, DBusCallFlags, DBusConnection};
use glib::{variant::ObjectPath, Variant};
use smooth_compose::Bitmap;
use smooth_platform::{
    image::{self, Pixels},
    media::{Button, Cmd, Player, Track},
};
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const OBJECT: &str = "/org/mpris/MediaPlayer2";
const BUS: &str = "org.freedesktop.DBus";
const PROPS: &str = "org.freedesktop.DBus.Properties";
type Props = HashMap<String, Variant>;

#[derive(Clone)]
struct Route {
    // Target the unique owner, so a click on a stale preview can never
    // restart an app or reach a replacement process with the same name.
    owner: String,
    key: u64,
    track_id: Option<ObjectPath>,
}

#[derive(Default)]
struct Selection {
    routes: Vec<Route>,
    current: Option<u64>,
    chosen: Option<u64>,
}

impl Selection {
    fn select(&mut self, snapshots: &[Source]) -> Option<usize> {
        self.routes = snapshots.iter().map(|s| s.route.clone()).collect();
        self.chosen = self.chosen.filter(|id| self.routes.iter().any(|r| r.key == *id));
        let idx = snapshots
            .iter()
            .position(|s| Some(s.route.key) == self.chosen)
            .or_else(|| snapshots.iter().position(|s| s.track.playing))
            .or_else(|| snapshots.iter().position(|s| Some(s.route.key) == self.current))
            .or_else(|| (!snapshots.is_empty()).then_some(0));
        self.current = idx.map(|i| self.routes[i].key);
        idx
    }
    fn route(&mut self, cmd: Cmd) -> Option<Route> {
        let id = if let Cmd::Preview(key, _) = cmd { key } else { self.current? };
        let i = self.routes.iter().position(|r| r.key == id)?;
        if cmd == Cmd::Other {
            let next = self.routes[(i + 1) % self.routes.len()].key;
            self.chosen = Some(next);
            self.current = Some(next);
            return None;
        }
        Some(self.routes[i].clone())
    }
}

static SELECTION: Mutex<Selection> = Mutex::new(Selection { routes: Vec::new(), current: None, chosen: None });

struct Source {
    track: Track,
    player: Player,
    route: Route,
    art: String,
}

#[derive(Default)]
pub struct Snapshot {
    track: Option<Track>,
    players: Vec<Player>,
}

impl Snapshot {
    pub fn apply(self, st: &mut State) -> bool {
        let changed = self.players != st.players || self.track != st.track;
        let art = self.track.as_ref().and_then(|t| t.cover.clone());
        let same = match (&st.cover, &art) {
            (Some((old, _, _)), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if !same {
            st.cover = art.map(|p| {
                let color = smooth_core::color::accent(&p.rgba());
                let bitmap = Bitmap::new(p.w, p.h, p.bgra.clone());
                (p, bitmap, color)
            });
        }
        st.track = self.track;
        st.players = self.players;
        changed
    }
}

fn call(bus: &DBusConnection, dest: &str, interface: &str, method: &str, params: Option<&Variant>) -> Option<Variant> {
    let path = if dest == BUS { "/org/freedesktop/DBus" } else { OBJECT };
    bus.call_sync(Some(dest), path, interface, method, params, None, DBusCallFlags::NO_AUTO_START, 350, gio::Cancellable::NONE).ok()
}

fn properties(bus: &DBusConnection, owner: &str, interface: &str) -> Option<Props> {
    let v = call(bus, owner, PROPS, "GetAll", Some(&(interface,).to_variant()))?;
    v.try_child_get::<Props>(0).ok().flatten()
}

fn source(owner: String, name: &str, root: Props, p: Props) -> Option<Source> {
    let status = p.get("PlaybackStatus")?.str()?;
    let playing = status == "Playing";
    if !playing && status != "Paused" {
        return None;
    }
    let allowed = |key: &str| p.get(key).and_then(Variant::get::<bool>).unwrap_or(false);
    let can = |key: &str| allowed("CanControl") && allowed(key);
    let metadata = p.get("Metadata").filter(|m| m.is::<Props>())?.get::<Props>()?;
    let desktop = root
        .get("DesktopEntry")
        .and_then(Variant::str)
        .filter(|s| !s.is_empty() && !s.contains('/'))
        .unwrap_or_else(|| name.trim_start_matches("org.mpris.MediaPlayer2.").split('.').next().unwrap_or_default());
    let app = format!("{}.desktop", desktop.trim_end_matches(".desktop"));
    let title = metadata.get("xesam:title").and_then(Variant::str).filter(|s| !s.trim().is_empty()).or_else(|| root.get("Identity")?.str()).unwrap_or(desktop).to_owned();
    let artist = metadata.get("xesam:artist").and_then(Variant::get::<Vec<String>>).unwrap_or_default().join(", ");
    let seconds = |v: Option<&Variant>| v.and_then(Variant::get::<i64>).unwrap_or_default().max(0) as f64 / 1e6;
    let track_id = metadata.get("mpris:trackid").and_then(Variant::get::<ObjectPath>).filter(|path| path.as_str() != "/org/mpris/MediaPlayer2/TrackList/NoTrack");
    let mut hash = DefaultHasher::new();
    owner.hash(&mut hash);
    let key = hash.finish();
    let track = Track {
        app: app.clone(),
        title,
        artist,
        playing,
        position: seconds(p.get("Position")),
        duration: seconds(metadata.get("mpris:length")),
        at: Instant::now(),
        can_next: can("CanGoNext"),
        can_prev: can("CanGoPrevious"),
        can_seek: can("CanSeek") && track_id.is_some(),
        sources: 1,
        cover: None,
    };
    let player = Player { key, app, playing, can_play_pause: can(if playing { "CanPause" } else { "CanPlay" }), can_prev: track.can_prev, can_next: track.can_next };
    let art = metadata.get("mpris:artUrl").and_then(Variant::str).unwrap_or_default().to_string();
    Some(Source { track, player, route: Route { owner, key, track_id }, art })
}

struct Art {
    url: String,
    modified: std::time::SystemTime,
    pixels: Arc<Pixels>,
}
static LAST_ART: Mutex<Option<Art>> = Mutex::new(None);

/// Don't leak listening history via HTTP album-art requests.
fn cover(url: &str) -> Option<Arc<Pixels>> {
    if !url.starts_with("file:///") {
        return None;
    }
    let path = gio::File::for_uri(url).path()?;
    let meta = path.metadata().ok()?;
    if !meta.is_file() || meta.len() > 8 * 1024 * 1024 {
        return None;
    }
    let modified = meta.modified().ok()?;
    let mut cached = LAST_ART.lock().ok()?;
    if let Some(a) = cached.as_ref().filter(|a| a.url == url && a.modified == modified) {
        return Some(a.pixels.clone());
    }
    let pixels = Arc::new(image::load(path.to_str()?, 320).ok()?);
    *cached = Some(Art { url: url.into(), modified, pixels: pixels.clone() });
    Some(pixels)
}

fn list(bus: &DBusConnection) -> Vec<Source> {
    let start = Instant::now();
    let mut names = call(bus, BUS, BUS, "ListNames", None).and_then(|v| v.get::<(Vec<String>,)>()).map(|r| r.0).unwrap_or_default();
    names.retain(|name| name.starts_with("org.mpris.MediaPlayer2."));
    names.sort();
    let mut sources = vec![];
    for name in names {
        if start.elapsed() > Duration::from_millis(1000) {
            break;
        }
        let Some((owner,)) = call(bus, BUS, BUS, "GetNameOwner", Some(&(name.as_str(),).to_variant())).and_then(|v| v.get::<(String,)>()) else { continue };
        if sources.iter().any(|s: &Source| s.route.owner == owner) {
            continue;
        }
        let Some(player) = properties(bus, &owner, PLAYER) else { continue };
        let root = properties(bus, &owner, ROOT).unwrap_or_default();
        if let Some(source) = source(owner, &name, root, player) {
            sources.push(source)
        }
    }
    sources
}

pub fn poll() -> Snapshot {
    let mut sources = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).map(|bus| list(&bus)).unwrap_or_default();
    let selected = SELECTION.lock().ok().and_then(|mut s| s.select(&sources));
    let Some(i) = selected else { return Snapshot::default() };
    let players = sources.iter().map(|s| s.player.clone()).collect();
    let count = sources.len();
    let active = sources.swap_remove(i);
    let mut track = active.track;
    track.sources = count;
    track.cover = cover(&active.art);
    Snapshot { track: Some(track), players }
}

pub fn command(c: Cmd) {
    let Some(route) = SELECTION.lock().ok().and_then(|mut s| s.route(c)) else { return };
    let (method, params) = match c {
        Cmd::Toggle => ("PlayPause", None),
        Cmd::Next | Cmd::Preview(_, Button::Next) => ("Next", None),
        Cmd::Prev | Cmd::Preview(_, Button::Previous) => ("Previous", None),
        Cmd::Preview(_, Button::Play) => ("Play", None),
        Cmd::Preview(_, Button::Pause) => ("Pause", None),
        Cmd::Seek(t) if t.is_finite() => {
            let Some(id) = route.track_id else { return };
            ("SetPosition", Some((id, (t.max(0.) * 1e6) as i64).to_variant()))
        }
        _ => return,
    };
    if let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        call(&bus, &route.owner, PLAYER, method, params.as_ref());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(owner: &str, status: &str) -> Source {
        let metadata = Props::from([
            ("mpris:length".into(), 76_500_000i64.to_variant()),
            ("mpris:trackid".into(), ObjectPath::try_from("/song").unwrap().to_variant()),
            ("xesam:title".into(), "Midnight".to_variant()),
            ("xesam:artist".into(), ["Alice", "Bob"].to_variant()),
        ]);
        let props = Props::from([
            ("PlaybackStatus".into(), status.to_variant()),
            ("Position".into(), 3_250_000i64.to_variant()),
            ("CanControl".into(), true.to_variant()),
            ("CanSeek".into(), true.to_variant()),
            ("Metadata".into(), metadata.to_variant()),
        ]);
        source(owner.into(), "org.mpris.MediaPlayer2.demo.instance1", Props::new(), props).unwrap()
    }
    #[test]
    fn reads_mpris_types_without_network() {
        let s = sample(":1.4", "Playing");
        assert_eq!(s.player.app, "demo.desktop");
        assert_eq!(s.track.artist, "Alice, Bob");
        assert_eq!((s.track.position, s.track.duration), (3.25, 76.5));
        assert!(s.track.can_seek);
        assert!(cover("https://example.com/cover.png").is_none());
    }
    #[test]
    fn follow_playing_until_explicit_choice_and_reject_stale_previews() {
        let mut sel = Selection::default();
        let sources = [sample(":1.2", "Paused"), sample(":1.3", "Playing")];
        assert_eq!(sel.select(&sources), Some(1));
        let stale = Cmd::Preview(sources[0].player.key, Button::Play);
        assert!(sel.route(Cmd::Other).is_none());
        assert_eq!(sel.select(&sources), Some(0));
        assert_eq!(sel.select(&sources[1..]), Some(0));
        assert!(sel.route(stale).is_none());
    }
}
