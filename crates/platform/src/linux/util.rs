pub use crate::records::util::SystemLook;
use gio::prelude::*;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn data_dir() -> PathBuf {
    std::env::var_os("SMOOTH_HOME").map_or_else(|| glib::user_data_dir().join("smooth"), PathBuf::from)
}

pub fn config_dir() -> PathBuf {
    std::env::var_os("SMOOTH_HOME").map_or_else(|| glib::user_config_dir().join("smooth"), PathBuf::from)
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// The shared date routines count wall-clock seconds. Use the offset *at*
/// this instant so local events stay correct over daylight-saving boundaries.
pub fn to_local(utc: i64) -> i64 {
    glib::DateTime::from_unix_local(utc).map_or(utc, |d| utc + d.utc_offset().as_seconds())
}
pub fn local_now() -> i64 {
    to_local(now())
}

pub fn file_stem(path: &str) -> String {
    Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn settings(name: &str) -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(name, true)?;
    Some(gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None))
}

pub fn system_look() -> SystemLook {
    let prefs = settings("org.gnome.desktop.interface");
    let value = |key: &str| prefs.as_ref().and_then(|s| s.settings_schema()?.has_key(key).then(|| s.string(key)));
    let accent = match value("accent-color").as_deref() {
        Some("blue") => Some(0x3584e4),
        Some("teal") => Some(0x2190a4),
        Some("green") => Some(0x3a944a),
        Some("yellow") => Some(0xc88800),
        Some("orange") => Some(0xed5b00),
        Some("red") => Some(0xe62d42),
        Some("pink") => Some(0xd56199),
        Some("purple") => Some(0x9141ac),
        Some("slate") => Some(0x6f8396),
        _ => None,
    };
    SystemLook {
        dark: value("color-scheme").as_deref() == Some("prefer-dark"),
        transparency: !settings("org.gnome.desktop.a11y.interface").is_some_and(|s| s.boolean("high-contrast")),
        animations: prefs.as_ref().is_none_or(|s| s.boolean("enable-animations")),
        h24: value("clock-format").as_deref() != Some("12h"),
        polish: glib::language_names().first().is_some_and(|s| s.starts_with("pl")),
        accent,
    }
}
