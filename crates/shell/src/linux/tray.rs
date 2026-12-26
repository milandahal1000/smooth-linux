//! StatusNotifier host. Use the session's watcher when available and queue for
//! the name without replacing it. GIO dispatches all handlers off the UI thread.
use super::bridge::Event;
use crate::state::{Menu, State};
use gio::{prelude::*, DBusCallFlags, DBusConnection, DBusSignalFlags};
use glib::{variant::ObjectPath, Variant};
use smooth_compose::Bitmap;
use smooth_platform::{apps, image::Pixels, tray::Icon};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    rc::Rc,
    sync::mpsc::Sender,
};

const WATCH: &str = "org.kde.StatusNotifierWatcher";
const PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
const PROP: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.freedesktop.DBus";
const XML: &str = r#"<node><interface name="org.kde.StatusNotifierWatcher">
<method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method>
<method name="RegisterStatusNotifierHost"><arg type="s" direction="in"/></method>
<property name="RegisteredStatusNotifierItems" type="as" access="read"/>
<property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
<property name="ProtocolVersion" type="i" access="read"/>
<signal name="StatusNotifierItemRegistered"><arg type="s"/></signal>
<signal name="StatusNotifierItemUnregistered"><arg type="s"/></signal>
<signal name="StatusNotifierHostRegistered"/>
<signal name="StatusNotifierHostUnregistered"/>
</interface></node>"#;

type Props = HashMap<String, Variant>;
type Rows = Vec<(String, i32)>;
#[derive(Clone, Debug, PartialEq)]
struct Address {
    service: String,
    path: String,
}
impl Address {
    fn parse(name: &str, sender: &str) -> Option<Self> {
        let (service, path) = match name.find('/') {
            Some(0) => (sender, name),
            Some(n) => name.split_at(n),
            None => (name, "/StatusNotifierItem"),
        };
        (gio::dbus_is_name(service) && Variant::is_object_path(path)).then(|| Self { service: service.into(), path: path.into() })
    }
    fn id(&self) -> String {
        format!("{}{}", self.service, self.path)
    }
    fn send(self, iface: &'static str, method: &'static str, args: Variant) {
        std::thread::spawn(move || {
            if let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
                let _ = bus.call_sync(Some(&self.service), &self.path, iface, method, Some(&args), None, DBusCallFlags::NO_AUTO_START, 1500, gio::Cancellable::NONE);
            }
        });
    }
}
#[derive(Clone, PartialEq)]
struct Entry {
    icon: Icon,
    item: Address,
    menu: Option<Address>,
    menu_only: bool,
    rows: Rows,
}
thread_local! {static SHOWN:RefCell<Vec<Entry>>=const{RefCell::new(Vec::new())};}
pub struct Update(Vec<Entry>);
impl Update {
    pub fn apply(self, st: &mut State) -> bool {
        if SHOWN.with_borrow(|prev| *prev == self.0) {
            return false;
        }
        let mut cache = st.icons.borrow_mut();
        cache.retain(|key, _| !key.starts_with("tray:"));
        st.tray.clear();
        for (i, entry) in self.0.iter().enumerate() {
            let image = entry.icon.image.as_ref().map(|p| Bitmap::new(p.w, p.h, p.bgra.clone()));
            cache.insert(format!("tray:{i}"), image);
            st.tray.push(entry.icon.clone());
        }
        SHOWN.replace(self.0);
        true
    }
}

fn entry(key: &str) -> Option<Entry> {
    SHOWN.with_borrow(|v| v.iter().find(|e| e.icon.pin_key == key).cloned())
}
pub fn menu(key: &str) -> Rows {
    entry(key).map(|e| e.rows).unwrap_or_default()
}
pub fn choose(key: &str, id: i32) {
    if let Some(e) = entry(key).filter(|e| e.rows.iter().any(|(_, i)| *i == id)) {
        if let Some(m) = e.menu {
            m.send(MENU, "Event", (id, "clicked", 0i32.to_variant(), (glib::monotonic_time() / 1000) as u32).to_variant());
        }
    }
}
pub fn click(st: &State, i: usize, right: bool, at: (f32, f32)) -> Option<Menu> {
    let key = &st.tray.get(i)?.pin_key;
    let e = entry(key)?;
    let args = (at.0 as i32, at.1 as i32).to_variant();
    if right || e.menu_only {
        if let Some(m) = e.menu {
            m.send(MENU, "AboutToShow", (0i32,).to_variant());
            return Some(Menu::Tray(None, key.clone()));
        }
        e.item.send(ITEM, "ContextMenu", args);
    } else {
        e.item.send(ITEM, "Activate", args);
    }
    None
}

fn pixmap(value: &Variant) -> Option<Pixels> {
    // SNI pixel arrays are ARGB in network byte order.
    let (w, h, bytes) = value
        .get::<Vec<(i32, i32, Vec<u8>)>>()?
        .into_iter()
        .filter(|(w, h, b)| (1..=512).contains(w) && (1..=512).contains(h) && b.len() == (w * h * 4) as usize)
        .min_by_key(|(w, h, _)| w.max(h).abs_diff(48))?;
    let mut bgra = Vec::with_capacity(bytes.len());
    for p in bytes.as_chunks::<4>().0 {
        let scale = |c: u8| ((c as u16 * p[0] as u16 + 127) / 255) as u8;
        bgra.extend([scale(p[3]), scale(p[2]), scale(p[1]), p[0]]);
    }
    Some(Pixels { w: w as u32, h: h as u32, bgra })
}
fn text<'a>(p: &'a Props, key: &str) -> &'a str {
    p.get(key).and_then(Variant::str).unwrap_or_default()
}
fn load(item: Address, p: Props) -> Entry {
    let id = text(&p, "Id");
    let title = text(&p, "Title");
    let tip = if title.is_empty() { id } else { title };
    let icon = |name: &str, pixels: &str| p.get(pixels).and_then(pixmap).or_else(|| apps::sender_icon(text(&p, name)));
    let status = text(&p, "Status");
    let img = (status == "NeedsAttention")
        .then(|| icon("AttentionIconName", "AttentionIconPixmap"))
        .flatten()
        .or_else(|| icon("IconName", "IconPixmap"))
        .or_else(|| apps::sender_icon(id))
        .or_else(|| apps::sender_icon("application-x-executable"));
    let menu = p.get("Menu").and_then(Variant::get::<ObjectPath>).filter(|path| path.as_str() != "/NO_DBUSMENU").map(|path| Address { service: item.service.clone(), path: path.to_string() });
    let pin_key = if id.is_empty() { format!("sni:{}", item.id()) } else { format!("sni:{id}") };
    Entry {
        icon: Icon { pin_key, tip: tip.into(), hidden: status == "Passive", image: img.map(Into::into) },
        item,
        menu,
        menu_only: p.get("ItemIsMenu").and_then(Variant::get).unwrap_or(false),
        rows: vec![],
    }
}
fn read_menu(layout: &Variant, prefix: &str, depth: u8, rows: &mut Rows) {
    if depth > 4 || rows.len() >= 64 {
        return;
    }
    let Some((id, props, children)) = layout.get::<(i32, Props, Vec<Variant>)>() else { return };
    if text(&props, "type") == "separator" || ["visible", "enabled"].iter().any(|k| props.get(*k).and_then(Variant::get::<bool>) == Some(false)) {
        return;
    }
    let label = text(&props, "label").replace("__", "\0").replace('_', "").replace('\0', "_");
    let label = label.chars().take(120).collect::<String>();
    if children.is_empty() {
        if !label.is_empty() && id != 0 {
            let mark = if props.get("toggle-state").and_then(Variant::get::<i32>) == Some(1) { "✓ " } else { "" };
            rows.push((format!("{mark}{prefix}{label}"), id));
        }
    } else {
        let prefix = if label.is_empty() { prefix.into() } else { format!("{prefix}{label} › ") };
        for c in children.into_iter().take(128) {
            read_menu(&c, &prefix, depth + 1, rows);
        }
    }
}

#[derive(Default)]
struct Slot {
    entry: Option<Entry>,
    generation: u64,
    subscriptions: Vec<gio::SignalSubscription>,
}
struct Host {
    tx: Sender<Event>,
    items: RefCell<BTreeMap<String, Slot>>,
}
impl Host {
    fn publish(&self) {
        let entries = self.items.borrow().values().filter_map(|s| s.entry.clone()).collect();
        let _ = self.tx.send(Event::Tray(Update(entries)));
    }
    fn unregister(&self, id: &str) {
        if self.items.borrow_mut().remove(id).is_some() {
            self.publish();
        }
    }
    fn register(self: &Rc<Self>, bus: &DBusConnection, addr: Address) {
        let key = addr.id();
        if self.items.borrow().contains_key(&key) {
            return;
        }
        let mut slot = Slot::default();
        for (iface, member, path, arg) in [(ITEM, None, Some(addr.path.as_str()), None), (PROP, Some("PropertiesChanged"), Some(addr.path.as_str()), Some(ITEM)), (MENU, None, None, None)] {
            let a = addr.clone();
            let host = Rc::downgrade(self);
            slot.subscriptions.push(bus.subscribe_to_signal(Some(&addr.service), Some(iface), member, path, arg, DBusSignalFlags::NONE, move |sig| {
                if let Some(h) = host.upgrade() {
                    h.refresh(sig.connection, a.clone());
                }
            }));
        }
        self.items.borrow_mut().insert(key, slot);
        self.refresh(bus, addr);
    }
    fn refresh(self: &Rc<Self>, bus: &DBusConnection, addr: Address) {
        let key = addr.id();
        let generation = {
            let mut items = self.items.borrow_mut();
            let Some(slot) = items.get_mut(&key) else { return };
            slot.generation += 1;
            slot.generation
        };
        let host = self.clone();
        let bus = bus.clone();
        glib::MainContext::ref_thread_default().spawn_local(async move {
            let reply = bus.call_future(Some(&addr.service), &addr.path, PROP, "GetAll", Some(&(ITEM,).to_variant()), None, DBusCallFlags::NO_AUTO_START, 1200).await;
            let Some((props,)) = reply.ok().and_then(|v| v.get::<(Props,)>()) else { return };
            let mut e = load(addr, props);
            if let Some(m) = &e.menu {
                let args = (0i32, 4i32, Vec::<String>::new()).to_variant();
                let layout = bus.call_future(Some(&m.service), &m.path, MENU, "GetLayout", Some(&args), None, DBusCallFlags::NO_AUTO_START, 1000).await;
                if let Some(root) = layout.ok().and_then(|v| v.try_child_value(1)) {
                    read_menu(&root, "", 0, &mut e.rows);
                }
            }
            {
                let mut items = host.items.borrow_mut();
                let Some(slot) = items.get_mut(&key) else { return };
                if slot.generation != generation || slot.entry.as_ref() == Some(&e) {
                    return;
                }
                slot.entry = Some(e);
            }
            host.publish();
        });
    }
}

fn watcher(bus: &DBusConnection) -> Result<gio::SignalSubscription, glib::Error> {
    let node = gio::DBusNodeInfo::for_xml(XML)?;
    let iface = node.lookup_interface(WATCH).expect("status notifier XML");
    let services = Rc::new(RefCell::new(BTreeMap::<String, String>::new()));
    let props = services.clone();
    let calls = services.clone();
    bus.register_object(PATH, &iface)
        .property(move |_, _, _, _, name| match name {
            "RegisteredStatusNotifierItems" => props.borrow().keys().cloned().collect::<Vec<_>>().to_variant(),
            "IsStatusNotifierHostRegistered" => true.to_variant(),
            _ => 0i32.to_variant(),
        })
        .method_call(move |conn, sender, _, _, method, args, inv| {
            let sender = sender.unwrap_or_default();
            if method == "RegisterStatusNotifierHost" {
                inv.return_value(None);
                let _ = conn.emit_signal(None, PATH, WATCH, "StatusNotifierHostRegistered", None);
                return;
            }
            let addr = args.get::<(String,)>().and_then(|(s,)| Address::parse(&s, sender));
            let Some(addr) = addr else {
                inv.return_dbus_error("org.freedesktop.DBus.Error.InvalidArgs", "Invalid item");
                return;
            };
            if addr.service != sender {
                let owner =
                    conn.call_sync(Some(BUS), "/org/freedesktop/DBus", BUS, "GetNameOwner", Some(&(&addr.service,).to_variant()), None, DBusCallFlags::NO_AUTO_START, 500, gio::Cancellable::NONE);
                if !owner.ok().and_then(|v| v.get::<(String,)>()).is_some_and(|(name,)| name == sender) {
                    inv.return_dbus_error("org.freedesktop.DBus.Error.AccessDenied", "Register your own service");
                    return;
                }
            }
            let id = addr.id();
            let new = calls.borrow_mut().insert(id.clone(), sender.into()).is_none();
            inv.return_value(None);
            if new {
                let _ = conn.emit_signal(None, PATH, WATCH, "StatusNotifierItemRegistered", Some(&(id,).to_variant()));
            }
        })
        .build()?;
    Ok(bus.subscribe_to_signal(Some(BUS), Some(BUS), Some("NameOwnerChanged"), None, None, DBusSignalFlags::NONE, move |sig| {
        let Some((name, old, _)) = sig.parameters.get::<(String, String, String)>() else { return };
        if old.is_empty() {
            return;
        }
        services.borrow_mut().retain(|id, owner| {
            if old == *owner && (name == old || id.split('/').next() == Some(&name)) {
                let _ = sig.connection.emit_signal(None, PATH, WATCH, "StatusNotifierItemUnregistered", Some(&(id,).to_variant()));
                false
            } else {
                true
            }
        });
    }))
}

fn run(tx: Sender<Event>, trial: bool) -> Result<(), glib::Error> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    let host = Rc::new(Host { tx, items: Default::default() });
    let data = host.clone();
    let _changes = bus.subscribe_to_signal(Some(WATCH), Some(WATCH), None, Some(PATH), None, DBusSignalFlags::NONE, move |sig| {
        let Some((service,)) = sig.parameters.get::<(String,)>() else { return };
        let Some(addr) = Address::parse(&service, "") else { return };
        match sig.signal_name {
            "StatusNotifierItemRegistered" => data.register(sig.connection, addr),
            "StatusNotifierItemUnregistered" => data.unregister(&addr.id()),
            _ => {}
        }
    });
    let data = host.clone();
    let _watch = gio::bus_watch_name_on_connection(
        &bus,
        WATCH,
        gio::BusNameWatcherFlags::NONE,
        move |bus, _, owner| {
            if bus.unique_name().as_deref() == Some(owner) {
                return;
            }
            let names = (WATCH, "RegisteredStatusNotifierItems").to_variant();
            let data = data.clone();
            let connection = bus.clone();
            bus.call(Some(owner), PATH, PROP, "Get", Some(&names), None, DBusCallFlags::NO_AUTO_START, 1200, gio::Cancellable::NONE, move |r| {
                if let Some(ids) = r.ok().and_then(|v| v.get::<(Variant,)>()).and_then(|(v,)| v.get::<Vec<String>>()) {
                    for id in ids {
                        if let Some(addr) = Address::parse(&id, "") {
                            data.register(&connection, addr);
                        }
                    }
                }
            });
        },
        move |_, _| {
            host.items.borrow_mut().clear();
            host.publish();
        },
    );
    let _owned = if trial {
        None
    } else {
        let lost = watcher(&bus)?;
        let owner = gio::bus_own_name_on_connection(
            &bus,
            WATCH,
            gio::BusNameOwnerFlags::NONE,
            |bus, _| {
                let _ = bus.emit_signal(None, PATH, WATCH, "StatusNotifierHostRegistered", None);
            },
            |_, _| {},
        );
        Some((lost, owner))
    };
    glib::MainLoop::new(Some(&glib::MainContext::ref_thread_default()), false).run();
    Ok(())
}
pub fn start(tx: Sender<Event>, trial: bool) {
    std::thread::spawn(move || {
        let context = glib::MainContext::new();
        if let Ok(Err(e)) = context.with_thread_default(|| run(tx, trial)) {
            eprintln!("Smooth tray: {e}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn valid_registry_paths() {
        assert_eq!(Address::parse("/Item", ":1.30").unwrap().id(), ":1.30/Item");
        assert_eq!(Address::parse("org.example.Tray", "").unwrap().id(), "org.example.Tray/StatusNotifierItem");
        assert!(Address::parse("bad/path", "").is_none());
        assert!(Address::parse("org.example/..", "").is_none());
        assert!(gio::DBusNodeInfo::for_xml(XML).unwrap().lookup_interface(WATCH).is_some());
    }
    #[test]
    fn argb_premultiplied_and_validated() {
        let p = vec![(1i32, 1i32, vec![128u8, 255, 128, 0]), (48, 48, vec![1; 3])].to_variant();
        assert_eq!(pixmap(&p).unwrap().bgra, [0, 64, 128, 128]);
    }
    #[test]
    fn nested_menu_skips_disabled_items() {
        let row = |id: i32, enabled: bool| (id, Props::from([("label".into(), "_Preferences".to_variant()), ("enabled".into(), enabled.to_variant())]), Vec::<Variant>::new()).to_variant();
        let node = (0i32, Props::new(), vec![row(44, true), row(45, false)]).to_variant();
        let mut rows = vec![];
        read_menu(&node, "", 0, &mut rows);
        assert_eq!(rows, vec![("Preferences".into(), 44)]);
    }
}
