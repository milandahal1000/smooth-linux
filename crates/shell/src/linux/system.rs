//! Linux hardware adapters. Poll on a worker, never inside a GNOME event
//! callback. Absence of a service leaves just its own controls unavailable.
use crate::state::{Act, Session, Slide, State};
use gio::{prelude::*, BusType, Cancellable, DBusCallFlags, DBusConnection};
use glib::{variant::ObjectPath, Variant};
use serde_json::Value;
use smooth_platform::{
    audio, net,
    power::{Battery, Mode, Screen},
    privacy::InUse,
    stats::{Disk, Process, Stats},
};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

type Dict = HashMap<String, Variant>;
const PROPS: &str = "org.freedesktop.DBus.Properties";
const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const DEV: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const PROFILE: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILE_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const DISPLAY: &str = "org.gnome.Mutter.DisplayConfig";
const DISPLAY_PATH: &str = "/org/gnome/Mutter/DisplayConfig";

struct Bus(DBusConnection);
impl Bus {
    fn get(bus: BusType) -> Option<Self> {
        gio::bus_get_sync(bus, None::<&Cancellable>).ok().map(Self)
    }
    fn call(&self, service: &str, path: &str, interface: &str, method: &str, args: Variant) -> Option<Variant> {
        self.0.call_sync(Some(service), path, interface, method, Some(&args), None, DBusCallFlags::NO_AUTO_START, 1200, None::<&Cancellable>).ok()
    }
    fn props(&self, service: &str, path: &str, iface: &str) -> Dict {
        self.call(service, path, PROPS, "GetAll", (iface,).to_variant()).and_then(|reply| reply.try_child_value(0)?.get()).unwrap_or_default()
    }
    fn set(&self, service: &str, path: &str, iface: &str, key: &str, value: Variant) -> bool {
        self.call(service, path, PROPS, "Set", (iface, key, value).to_variant()).is_some()
    }
}

fn battery(p: &Dict, mode: Option<Mode>) -> Option<Battery> {
    if !p.get("IsPresent")?.get::<bool>()? {
        return None;
    }
    let state = p.get("State")?.get::<u32>()?;
    let charging = state == 1;
    let time = if charging { "TimeToFull" } else { "TimeToEmpty" };
    let minutes = p.get(time).and_then(Variant::get::<i64>).filter(|t| *t > 0).map(|t| (t / 60) as u32);
    Some(Battery { charging, plugged: matches!(state, 1 | 4 | 5), saver: mode == Some(Mode::Efficiency), minutes, percent: p.get("Percentage")?.get::<f64>()?.round().clamp(0., 100.) as u8 })
}

fn power_mode(bus: &Bus) -> Option<Mode> {
    match bus.props(PROFILE, PROFILE_PATH, PROFILE).get("ActiveProfile")?.str()? {
        "balanced" => Some(Mode::Balanced),
        "performance" => Some(Mode::Performance),
        "power-saver" => Some(Mode::Efficiency),
        _ => None,
    }
}

#[derive(Debug)]
struct Backlight {
    serial: u32,
    connector: String,
    min: i32,
    max: i32,
    screen: Screen,
}
fn backlights(bus: &Bus) -> Vec<Backlight> {
    let Some((serial, entries)) = bus.props(DISPLAY, DISPLAY_PATH, DISPLAY).get("Backlight").and_then(Variant::get::<(u32, Vec<Dict>)>) else { return vec![] };
    if entries.is_empty() {
        return vec![];
    }
    let Some(layout) = bus.call(DISPLAY, DISPLAY_PATH, DISPLAY, "GetCurrentState", ().to_variant()).and_then(|v| v.try_child_value(2)) else { return vec![] };
    entries
        .into_iter()
        .filter_map(|p| {
            if !p.get("active")?.get::<bool>()? {
                return None;
            }
            let connector = p.get("connector")?.str()?;
            let mut logical = layout.iter();
            let monitor = logical.position(|m| m.try_child_value(5).is_some_and(|physical| physical.iter().any(|spec| spec.try_child_value(0).is_some_and(|s| s.str() == Some(connector)))))? as isize;
            let min = p.get("min")?.get::<i32>()?;
            let max = p.get("max")?.get::<i32>()?;
            let value = p.get("value")?.get::<i32>()?;
            if max <= min {
                return None;
            }
            let level = ((value - min) as f32 / (max - min) as f32).clamp(0., 1.);
            Some(Backlight { serial, connector: connector.into(), min, max, screen: Screen { monitor, level } })
        })
        .collect()
}

fn set_brightness(monitor: isize, v: f32) -> bool {
    let Some(bus) = Bus::get(BusType::Session) else { return false };
    let Some(b) = backlights(&bus).into_iter().find(|b| b.screen.monitor == monitor) else { return false };
    let value = b.min + ((b.max - b.min) as f32 * v).round() as i32;
    bus.call(DISPLAY, DISPLAY_PATH, DISPLAY, "SetBacklight", (b.serial, b.connector, value).to_variant()).is_some()
}

fn bluetooth(bus: &Bus, net: &mut net::Net) -> Option<ObjectPath> {
    type Tree = BTreeMap<ObjectPath, HashMap<String, Dict>>;
    let devices = bus.call("org.bluez", "/", "org.freedesktop.DBus.ObjectManager", "GetManagedObjects", ().to_variant())?.try_child_value(0)?.get::<Tree>()?;
    let (adapter, on) = devices.iter().find_map(|(path, item)| Some((path, item.get("org.bluez.Adapter1")?.get("Powered")?.get::<bool>()?)))?;
    net.bluetooth = Some(on);
    net.devices = devices
        .values()
        .filter_map(|item| {
            let device = item.get("org.bluez.Device1")?;
            if !device.get("Paired")?.get::<bool>()? || device.get("Adapter")?.str()? != adapter.as_str() {
                return None;
            }
            Some(net::Bluetooth {
                name: device.get("Alias")?.str()?.to_string(),
                connected: device.get("Connected")?.get()?,
                battery: item.get("org.bluez.Battery1").and_then(|b| b.get("Percentage")?.get()),
            })
        })
        .collect();
    net.devices.sort_by_key(|b| !b.connected);
    Some(adapter.clone())
}

struct Wireless {
    device: ObjectPath,
    networks: Vec<(ObjectPath, net::Wifi)>,
}
impl Wireless {
    fn get(bus: &Bus, props: &Dict) -> Option<Self> {
        let device = props.get("Devices")?.get::<Vec<ObjectPath>>()?.into_iter().find(|path| bus.props(NM, path, DEV).get("DeviceType").and_then(Variant::get::<u32>) == Some(2))?;
        let radio = bus.props(NM, &device, WIRELESS);
        let active = radio.get("ActiveAccessPoint").and_then(Variant::str);
        let profiles = bus.props(NM, &device, DEV).get("AvailableConnections").and_then(Variant::get::<Vec<ObjectPath>>).unwrap_or_default();
        let known: HashMap<_, _> = profiles
            .iter()
            .filter_map(|path| {
                let settings = bus.call(NM, path, "org.freedesktop.NetworkManager.Settings.Connection", "GetSettings", ().to_variant())?.try_child_value(0)?.get::<HashMap<String, Dict>>()?;
                let ssid = settings.get("802-11-wireless")?.get("ssid")?.get::<Vec<u8>>()?;
                Some((ssid, path.to_string()))
            })
            .collect();
        let mut networks: Vec<_> = radio
            .get("AccessPoints")?
            .get::<Vec<ObjectPath>>()?
            .into_iter()
            .take(128)
            .filter_map(|path| {
                let ap = bus.props(NM, &path, "org.freedesktop.NetworkManager.AccessPoint");
                let bytes = ap.get("Ssid")?.get::<Vec<u8>>()?;
                if bytes.is_empty() {
                    return None;
                }
                let connected = Some(path.as_str()) == active;
                let profile = known.get(&bytes);
                let ssid = String::from_utf8_lossy(&bytes).into_owned();
                let signal = ap.get("Strength")?.get::<u8>()?.min(100) as u32;
                let secure = ap.get("Flags")?.get::<u32>()? & 1 != 0;
                Some((path, net::Wifi { ssid, signal, secure, connected, known: profile.is_some(), profile: profile.cloned().unwrap_or_default() }))
            })
            .collect();
        networks.sort_by_key(|(_, w)| (!w.connected, 100 - w.signal));
        let mut seen = std::collections::HashSet::new();
        networks.retain(|(_, w)| seen.insert(w.ssid.clone()));
        Some(Self { device, networks })
    }

    fn connect(&self, bus: &Bus, ssid: Option<&str>) -> bool {
        let Some(ssid) = ssid else { return bus.call(NM, &self.device, DEV, "Disconnect", ().to_variant()).is_some() };
        let Some((ap, network)) = self.networks.iter().find(|(_, w)| w.ssid == ssid) else { return false };
        // NetworkManager's registered GNOME secret agent owns password prompts.
        // No password is placed on a process command line or in our state.
        if let Ok(path) = ObjectPath::try_from(network.profile.as_str()) {
            bus.call(NM, NM_PATH, NM, "ActivateConnection", (path, &self.device, ap).to_variant()).is_some()
        } else {
            let empty = HashMap::<String, Dict>::new();
            bus.call(NM, NM_PATH, NM, "AddAndActivateConnection", (empty, &self.device, ap).to_variant()).is_some()
        }
    }
}

fn network(bus: &Bus) -> net::Net {
    let p = bus.props(NM, NM_PATH, NM);
    let mut net = net::Net { online: p.get("State").and_then(Variant::get::<u32>).is_some_and(|s| s >= 50), ..Default::default() };
    if let Some(primary) = p.get("PrimaryConnection").and_then(Variant::str).filter(|s| *s != "/") {
        let connection = bus.props(NM, primary, "org.freedesktop.NetworkManager.Connection.Active");
        net.name = connection.get("Id").and_then(Variant::str).unwrap_or_default().into();
    }
    if let Some(wifi) = Wireless::get(bus, &p) {
        net.wifi = p.get("WirelessEnabled").and_then(Variant::get);
        net.networks = wifi.networks.into_iter().map(|(_, n)| n).collect();
        if let Some(active) = net.networks.iter().find(|n| n.connected) {
            net.name.clone_from(&active.ssid);
            net.wireless = true;
            net.bars = active.signal.div_ceil(25).min(4) as u8;
        }
    }
    bluetooth(bus, &mut net);
    net
}

// PipeWire's PulseAudio protocol exposes device volume, stream volume and mute.
// Limit command lifetimes so a disconnected audio service can't stall updates.
fn pulse(args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("timeout").args(["-k", "1", "2", "pactl"]).args(args).env("LC_ALL", "C").stdin(Stdio::null()).output().ok()?;
    out.status.success().then_some(out.stdout)
}
fn list() -> Option<Value> {
    serde_json::from_slice(&pulse(&["-f", "json", "list"])?).ok()
}
fn items<'a>(v: &'a Value, k: &str) -> impl Iterator<Item = &'a Value> {
    v[k].as_array().into_iter().flatten()
}
fn source(v: &Value) -> String {
    let props = &v["properties"];
    ["application.process.binary", "application.name"].iter().find_map(|key| props[*key].as_str()).unwrap_or_default().to_owned()
}
fn volume(v: &Value) -> f32 {
    let Some(channels) = v["volume"].as_object() else { return 0. };
    channels.values().filter_map(|c| c["value"].as_f64()).fold(0., f64::max).clamp(0., 65536.) as f32 / 65536.
}
fn audio_snapshot(v: &Value, default: &str) -> (audio::Sound, InUse) {
    let mut sound = audio::Sound::default();
    for sink in items(v, "sinks") {
        let Some(id) = sink["name"].as_str() else { continue };
        let name = sink["description"].as_str().unwrap_or(id).to_string();
        let port = sink["active_port"].as_str().unwrap_or_default();
        let headphones = port.contains("headphone") || id.starts_with("bluez_output.");
        sound.devices.push(audio::Device { id: id.into(), name, headphones });
        if id == default {
            sound.device = id.into();
            sound.volume = volume(sink);
            sound.muted = sink["mute"].as_bool().unwrap_or(false);
        }
    }
    let mut sessions = BTreeMap::new();
    for s in items(v, "sink_inputs") {
        let name = source(s);
        let playing = s["corked"] != true;
        let stream = audio::Session { exe: name.clone(), volume: volume(s), muted: s["mute"] == true, playing };
        let first = sessions.entry(name).or_insert(stream);
        first.playing |= playing;
        first.muted &= s["mute"] == true;
    }
    sound.sessions = sessions.into_values().collect();
    let mut usage = InUse::default();
    for rec in items(v, "source_outputs") {
        if rec["corked"] == true || !items(v, "sources").any(|s| s["index"] == rec["source"] && !s["name"].as_str().is_some_and(|s| s.ends_with(".monitor"))) {
            continue;
        }
        let name = source(rec);
        if !name.is_empty() && !usage.microphone.contains(&name) {
            usage.microphone.push(name)
        }
    }
    (sound, usage)
}
fn audio() -> (audio::Sound, InUse) {
    let Some(data) = list() else { return Default::default() };
    let default = pulse(&["get-default-sink"]).unwrap_or_default();
    audio_snapshot(&data, String::from_utf8_lossy(&default).trim())
}
fn set_stream(name: &str, mute: Option<bool>, level: &str) -> bool {
    let Some(data) = list() else { return false };
    let mut changed = false;
    for s in items(&data, "sink_inputs").filter(|s| source(s) == name) {
        let Some(i) = s["index"].as_u64() else { continue };
        let index = i.to_string();
        changed |= match mute {
            Some(on) => pulse(&["set-sink-input-mute", &index, if on { "1" } else { "0" }]).is_some(),
            None => {
                if s["mute"] == true {
                    pulse(&["set-sink-input-mute", &index, "0"]);
                }
                pulse(&["set-sink-input-volume", &index, level]).is_some()
            }
        };
    }
    changed
}

// Idle and network counters can decrease when a machine resumes or a device
// disappears. Treat such discontinuities as a fresh baseline, never as a spike.
struct Sample {
    time: Instant,
    ticks: u64,
    idle: u64,
    network: (u64, u64),
    busy: HashMap<String, u64>,
    process: HashMap<(u32, u64), u64>,
}
fn read(file: &str) -> String {
    fs::read_to_string(file).unwrap_or_default()
}
fn cpu(line: &str) -> (u64, u64) {
    let n: Vec<u64> = line.split_ascii_whitespace().skip(1).take(8).filter_map(|v| v.parse().ok()).collect();
    if n.len() < 5 {
        return (0, 0);
    }
    (n.iter().sum(), n[3] + n[4])
}
fn bytes(text: &str, key: &str) -> u64 {
    text.lines().find_map(|l| l.strip_prefix(key)?.split_ascii_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0) * 1024
}
fn net_dev(text: &str) -> (u64, u64) {
    let (mut rx, mut tx) = (0, 0);
    for line in text.lines() {
        if let Some((_, counters)) = line.split_once(':').filter(|(id, _)| id.trim() != "lo") {
            let mut fields = counters.split_ascii_whitespace();
            rx += fields.next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
            tx += fields.nth(7).and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
        }
    }
    (rx, tx)
}
fn disks(now: &mut Sample, previous: Option<&Sample>, seconds: f64) -> Vec<Disk> {
    let mounts = read("/proc/self/mountinfo");
    let mut result = Vec::new();
    for m in mounts.lines() {
        let Some(mount) = m.split_ascii_whitespace().nth(4) else { continue };
        if !matches!(mount, "/" | "/home") && !mount.starts_with("/run/media/") && !mount.starts_with("/mnt/") {
            continue;
        }
        let Some(source) = m.split_once(" - ").and_then(|(_, m)| m.split_ascii_whitespace().nth(1)) else { continue };
        if !source.starts_with("/dev/") && mount != "/" {
            continue;
        }
        let dev = fs::canonicalize(source).unwrap_or_else(|_| source.into());
        let Some(device) = dev.file_name().and_then(|s| s.to_str()) else { continue };
        if now.busy.contains_key(device) {
            continue;
        }
        let label = mount.replace("\\040", " ");
        let Ok(info) = gio::File::for_path(&label).query_filesystem_info("filesystem::free,filesystem::size", None::<&Cancellable>) else { continue };
        // /sys/class/block/<disk>/stat field 10 is milliseconds with pending I/O.
        let ms = read(&format!("/sys/class/block/{device}/stat")).split_whitespace().nth(9).and_then(|v| v.parse::<u64>().ok()).unwrap_or_default();
        now.busy.insert(device.to_owned(), ms);
        let busy = previous.and_then(|s| s.busy.get(device)).map_or(0., |v| (ms.saturating_sub(*v) as f64 * 0.001 / seconds).min(1.) as f32);
        let free = info.attribute_uint64("filesystem::free");
        let total = info.attribute_uint64("filesystem::size");
        result.push(Disk { letter: '/', label, free, total, busy });
    }
    result.sort_by(|a, b| a.label.cmp(&b.label));
    result
}
fn process_info(line: &str) -> Option<(u64, u64, u64)> {
    // A process name may contain spaces and closing parentheses.
    let mut values = line.rsplit_once(')')?.1.split_ascii_whitespace();
    let user = values.nth(11)?.parse::<u64>().ok()?;
    let system = values.next()?.parse::<u64>().ok()?;
    let started = values.nth(6)?.parse().ok()?;
    let pages = values.nth(1)?.parse::<u64>().ok()?;
    Some((started, user + system, pages))
}
fn processes(now: &mut Sample, previous: Option<&Sample>, elapsed_ticks: u64) -> Vec<Process> {
    let mut groups = HashMap::new();
    let Ok(entries) = fs::read_dir("/proc") else { return vec![] };
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Some((started, ticks, pages)) = process_info(&read(&format!("/proc/{pid}/stat"))) else { continue };
        if pages == 0 {
            continue;
        }
        let Ok(exe) = fs::read_link(entry.path().join("exe")) else { continue };
        let id = (pid, started);
        let old = previous.and_then(|s| s.process.get(&id)).copied().unwrap_or(ticks);
        now.process.insert(id, ticks);
        let app = groups.entry(exe.clone()).or_insert_with(|| Process { exe: exe.to_string_lossy().into_owned(), cpu: 0., memory: 0 });
        app.cpu += ticks.saturating_sub(old) as f32 / elapsed_ticks.max(1) as f32;
        // Fedora x86_64 uses 4 KiB base pages.
        app.memory += pages * 4096;
    }
    let mut top: Vec<_> = groups.into_values().collect();
    top.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.memory.cmp(&a.memory)).then(a.exe.cmp(&b.exe)));
    top
}
fn statistics() -> (Stats, Vec<Process>) {
    static LAST: Mutex<Option<Sample>> = Mutex::new(None);
    let prev = LAST.lock().unwrap_or_else(|e| e.into_inner()).take();
    let (ticks, idle) = cpu(read("/proc/stat").lines().next().unwrap_or_default());
    let network = net_dev(&read("/proc/net/dev"));
    let mut now = Sample { time: Instant::now(), ticks, idle, network, busy: HashMap::new(), process: HashMap::new() };
    let mem = read("/proc/meminfo");
    let mem_total = bytes(&mem, "MemTotal:");
    let mem_used = mem_total.saturating_sub(bytes(&mem, "MemAvailable:"));
    let mut stats = Stats { mem_used, mem_total, ..Default::default() };
    let dt = prev.as_ref().map_or(1., |p| now.time.duration_since(p.time).as_secs_f64().max(0.001));
    let mut delta = 0;
    if let Some(p) = &prev {
        delta = ticks.saturating_sub(p.ticks);
        stats.cpu = delta.saturating_sub(idle.saturating_sub(p.idle)) as f32 / delta.max(1) as f32;
        stats.down = network.0.saturating_sub(p.network.0) as f64 / dt;
        stats.up = network.1.saturating_sub(p.network.1) as f64 / dt;
    }
    stats.disks = disks(&mut now, prev.as_ref(), dt);
    let top = processes(&mut now, prev.as_ref(), delta);
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(now);
    (stats, top)
}

pub struct Snapshot {
    sound: audio::Sound,
    in_use: InUse,
    net: net::Net,
    mode: Option<Mode>,
    battery: Option<Battery>,
    screens: Vec<Screen>,
    stats: Stats,
    top: Vec<Process>,
}

pub fn poll() -> Snapshot {
    let (stats, top) = statistics();
    let (sound, in_use) = audio();
    let system = Bus::get(BusType::System);
    let mode = system.as_ref().and_then(power_mode);
    let battery = system.as_ref().and_then(|bus| battery(&bus.props("org.freedesktop.UPower", "/org/freedesktop/UPower/devices/DisplayDevice", "org.freedesktop.UPower.Device"), mode));
    let net = system.as_ref().map(network).unwrap_or_default();
    let screens = Bus::get(BusType::Session).as_ref().map(backlights).unwrap_or_default().into_iter().map(|b| b.screen).collect();
    Snapshot { stats, top, sound, in_use, net, mode, battery, screens }
}

impl Snapshot {
    pub fn apply(self, st: &mut State) -> bool {
        let changed =
            st.sound != self.sound || st.in_use != self.in_use || st.net != self.net || st.mode != self.mode || st.battery != self.battery || st.screens != self.screens || st.stats != self.stats;
        if !st.sound.device.is_empty() && st.sound.device == self.sound.device && (st.sound.muted != self.sound.muted || st.sound.volume != self.sound.volume) {
            st.volume_until = Some(Instant::now() + Duration::from_secs(2));
        }
        st.cpu.push_back(self.stats.cpu);
        st.traffic.push_back((self.stats.down as f32, self.stats.up as f32));
        if st.cpu.len() > 60 {
            st.cpu.pop_front();
        }
        if st.traffic.len() > 60 {
            st.traffic.pop_front();
        }
        st.stats = self.stats;
        st.top = self.top;
        st.sound = self.sound;
        st.in_use = self.in_use;
        st.net = self.net;
        st.mode = self.mode;
        st.battery = self.battery;
        st.screens = self.screens;
        changed
    }
}

fn system_action(f: impl FnOnce(&Bus) -> bool + Send + 'static) -> impl FnOnce() -> bool {
    move || Bus::get(BusType::System).as_ref().is_some_and(f)
}
fn session(action: Session) -> bool {
    let (program, arg) = match action {
        Session::Lock => ("loginctl", "lock-session"),
        Session::Sleep => ("systemctl", "suspend"),
        Session::SignOut => ("gnome-session-quit", "--logout"),
        Session::Restart => ("gnome-session-quit", "--reboot"),
        Session::ShutDown => ("gnome-session-quit", "--power-off"),
    };
    Command::new(program).arg(arg).stdin(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// Queue a hardware action. Only copy the chosen value, never the whole State
/// or any of its thread-local renderer objects.
pub fn action(a: &Act, st: &State, fraction: f32) -> bool {
    let v = fraction.clamp(0., 1.);
    let level = format!("{}%", (v * 100.).round() as u32);
    let f: Box<dyn FnOnce() -> bool + Send> = match a.clone() {
        Act::Session(s) => Box::new(move || session(s)),
        Act::Wifi(on) => Box::new(system_action(move |bus| bus.set(NM, NM_PATH, NM, "WirelessEnabled", on.to_variant()))),
        Act::Bluetooth(on) => {
            Box::new(system_action(move |bus| bluetooth(bus, &mut net::Net::default()).is_some_and(|path| bus.set("org.bluez", &path, "org.bluez.Adapter1", "Powered", on.to_variant()))))
        }
        Act::Connect(..) | Act::Disconnect => {
            let ssid = if let Act::Connect(ssid, _) = a { Some(ssid.clone()) } else { None };
            Box::new(system_action(move |bus| Wireless::get(bus, &bus.props(NM, NM_PATH, NM)).is_some_and(|w| w.connect(bus, ssid.as_deref()))))
        }
        Act::Mute => Box::new(|| pulse(&["set-sink-mute", "@DEFAULT_SINK@", "toggle"]).is_some()),
        Act::Output(id) => Box::new(move || pulse(&["set-default-sink", &id]).is_some()),
        Act::MuteApp(name, on) => Box::new(move || set_stream(&name, Some(on), "")),
        Act::Slide(Slide::App(name)) => Box::new(move || set_stream(&name, None, &level)),
        Act::Slide(Slide::Volume) => {
            let muted = st.sound.muted;
            Box::new(move || {
                if muted {
                    pulse(&["set-sink-mute", "@DEFAULT_SINK@", "0"]);
                }
                pulse(&["set-sink-volume", "@DEFAULT_SINK@", &level]).is_some()
            })
        }
        Act::Slide(Slide::Brightness(m)) => Box::new(move || set_brightness(m, v)),
        Act::Mode(mode) => Box::new(system_action(move |bus| {
            let profile = match mode {
                Mode::Balanced => "balanced",
                Mode::Efficiency => "power-saver",
                Mode::Performance => "performance",
            };
            bus.set(PROFILE, PROFILE_PATH, PROFILE, "ActiveProfile", profile.to_variant())
        })),
        _ => return false,
    };
    std::thread::spawn(move || {
        if !f() {
            eprintln!("Smooth could not change this system setting. Check the service and permissions.")
        }
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn proc_counters_exclude_guest_and_loopback() {
        assert_eq!(cpu("cpu 30 3 7 50 10 2 8 9 8 7"), (119, 60));
        assert_eq!(net_dev("lo: 55 1 2 3 4 5 6 7 133\nenp0: 8 1 2 3 4 5 6 7 19\nwlp0: 80 1 2 3 4 5 6 7 23"), (88, 42));
        assert_eq!(bytes("MemFree:  500 kB\nMemAvailable:  4121 kB", "MemAvailable:"), 4121 * 1024);
        assert_eq!(process_info("177 (a ) name) S 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25"), Some((22, 29, 24)));
    }
    #[test]
    fn power_display_device() {
        let mut props =
            Dict::from([("IsPresent".into(), true.to_variant()), ("State".into(), 2u32.to_variant()), ("Percentage".into(), 49.8f64.to_variant()), ("TimeToEmpty".into(), 7260i64.to_variant())]);
        let b = battery(&props, Some(Mode::Efficiency)).unwrap();
        assert!(b.saver && !b.plugged && !b.charging);
        assert_eq!((b.percent, b.minutes), (50, Some(121)));
        props.insert("IsPresent".into(), false.to_variant());
        assert_eq!(battery(&props, None), None);
    }
    #[test]
    fn mix_streams_and_ignore_monitor_capture() {
        let data = json!({
            "sinks":[{"name":"out","description":"Audio","volume":{"front-left":{"value":32768}},"active_port":"analog-headphones","mute":true}],
            "sink_inputs":[{"properties":{"application.name":"Player"},"volume":{"mono":{"value":100000}}},{"properties":{"application.name":"Player"}}],
            "sources":[{"index":2,"name":"out.monitor"},{"index":3,"name":"usb-mic"}],
            "source_outputs":[{"source":2,"properties":{"application.name":"Mixer"}},{"source":3,"properties":{"application.name":"Call"}}]
        });
        let (s, u) = audio_snapshot(&data, "out");
        assert_eq!((s.volume, s.muted, s.devices[0].headphones), (0.5, true, true));
        assert_eq!(s.sessions.len(), 1);
        assert_eq!(s.sessions[0].volume, 1.);
        assert_eq!(u.microphone, ["Call"]);
    }
}
