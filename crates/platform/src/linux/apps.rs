//! XDG application IDs are the identities shared with GNOME Shell. Let GIO
//! implement Exec field codes, terminal wrapping and D-Bus activation.
use super::{
    image::{self, Pixels},
    util,
};
pub use crate::records::apps::App;
use gio::prelude::*;
use smooth_core::removal::Remove;
use std::{
    collections::HashSet,
    io::{Error, ErrorKind, Result},
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub fn list() -> Vec<App> {
    let mut apps: Vec<_> = gio::AppInfo::all()
        .into_iter()
        .filter(|a| a.should_show())
        .filter_map(|a| {
            let id = a.id()?.to_string();
            if id == "smooth-linux.desktop" {
                return None;
            }
            let file = a.downcast_ref::<gio::DesktopAppInfo>()?.filename()?;
            Some(App { id, name: a.display_name().to_string(), target: file.to_string_lossy().into_owned(), remove: Remove::List, ..Default::default() })
        })
        .collect();
    let mut ids: HashSet<_> = apps.iter().map(|a| a.id.clone()).collect();
    for root in [glib::user_data_dir().join("Steam"), glib::home_dir().join(".steam/steam"), glib::home_dir().join(".var/app/com.valvesoftware.Steam/data/Steam")] {
        for game in steam_games(&root) {
            if ids.insert(game.id.clone()) {
                apps.push(game);
            }
        }
    }
    apps.sort_by_cached_key(|a| a.name.to_lowercase());
    apps
}

fn field<'a>(vdf: &'a str, key: &str) -> Option<&'a str> {
    vdf.lines().find_map(|line| {
        let mut columns = line.split('"');
        (columns.nth(1)?.eq_ignore_ascii_case(key)).then(|| columns.nth(1)).flatten()
    })
}

fn steam_games(root: &Path) -> Vec<App> {
    let mut dirs = vec![root.join("steamapps")];
    if let Ok(vdf) = std::fs::read_to_string(dirs[0].join("libraryfolders.vdf")) {
        dirs.extend(vdf.lines().filter_map(|l| field(l, "path")).map(Path::new).filter(|p| p.is_absolute()).map(|p| p.join("steamapps")));
    }
    dirs.sort();
    dirs.dedup();
    let mut games = vec![];
    for dir in dirs {
        let Ok(files) = dir.read_dir() else { continue };
        for f in files.flatten() {
            let file = f.path();
            let Some(id) = file.file_name().and_then(|n| n.to_str()).and_then(|s| s.strip_prefix("appmanifest_")).and_then(|s| s.strip_suffix(".acf")).and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if !f.file_type().is_ok_and(|t| t.is_file()) || !f.metadata().is_ok_and(|m| m.len() <= 1024 * 1024) {
                continue;
            }
            let Ok(data) = std::fs::read_to_string(file) else { continue };
            let Some(name) = field(&data, "name") else { continue };
            if name.starts_with("Steam Linux Runtime") || name.starts_with("Proton ") || name.starts_with("Steamworks Common") {
                continue;
            }
            let place = field(&data, "installdir").filter(|s| !s.contains('/') && *s != "..").map(|s| dir.join("common").join(s).to_string_lossy().into_owned()).unwrap_or_default();
            games.push(App { id: format!("steam:{id}"), name: name.into(), place, remove: Remove::Steam(id.to_string()), ..Default::default() });
        }
    }
    games
}

pub fn taskbar_pins() -> Vec<String> {
    util::settings("org.gnome.shell").map(|s| s.strv("favorite-apps").iter().filter(|id| gio::DesktopAppInfo::new(id).is_some()).map(ToString::to_string).collect()).unwrap_or_default()
}

fn uri(url: &str) -> Result<()> {
    gio::AppInfo::launch_default_for_uri(url, None::<&gio::AppLaunchContext>).map_err(Error::other)
}

/// Applications may offer a dedicated new-window action, e.g. when the
/// normal launcher would raise an existing window instead.
pub fn new_window(id: &str) -> Result<()> {
    if let Some(app) = gio::DesktopAppInfo::new(id) {
        if let Some(action) = app.list_actions().iter().find(|a| a.eq_ignore_ascii_case("new-window")) {
            app.launch_action(action, None::<&gio::AppLaunchContext>);
            return Ok(());
        }
    }
    launch(id)
}

pub fn launch(id: &str) -> Result<()> {
    if let Some(n) = id.strip_prefix("steam:").and_then(|s| s.parse::<u32>().ok()) {
        return uri(&format!("steam://rungameid/{n}"));
    }
    let app = gio::DesktopAppInfo::new(id).ok_or_else(|| Error::new(ErrorKind::NotFound, format!("Unknown desktop application {id}")))?;
    app.launch(&[], None::<&gio::AppLaunchContext>).map_err(Error::other)
}

fn settings_panel(key: &str) -> Option<&'static str> {
    Some(match key {
        "display" | "nightlight" => "display",
        "bluetooth" => "bluetooth",
        "network-wifi" => "wifi",
        "network" => "network",
        "personalization-background" | "personalization-colors" => "background",
        "appsfeatures" | "defaultapps" | "startupapps" => "applications",
        "powersleep" => "power",
        "storagesense" | "about" => "about",
        "mousetouchpad" => "mouse",
        "easeofaccess-keyboard" => "keyboard",
        "regionlanguage" => "region",
        "dateandtime" => "datetime",
        "printers" => "printers",
        "yourinfo" => "users",
        "privacy" | "privacy-location" => "privacy",
        "privacy-notifications" | "notifications" => "notifications",
        "easeofaccess" => "universal-access",
        "sound" => "sound",
        _ => return None,
    })
}

/// Resolve shared actions through installed GNOME desktop entries. A user
/// path goes through GIO as a file URI, never through the shell.
pub fn open(url: &str) -> Result<()> {
    if url == "taskmgr.exe" {
        return launch("org.gnome.SystemMonitor.desktop");
    }
    if url == "ms-settings:windowsupdate" {
        return launch("org.gnome.Software.desktop");
    }
    if url == "ms-settings-connectabledevices:devicediscovery" {
        return launch("gnome-display-panel.desktop");
    }
    if let Some(key) = url.strip_prefix("ms-settings:") {
        if let Some(panel) = settings_panel(key) {
            return launch(&format!("gnome-{panel}-panel.desktop")).or_else(|_| launch("org.gnome.Settings.desktop"));
        }
        return launch("org.gnome.Settings.desktop");
    }
    if Path::new(url).is_absolute() {
        return uri(&gio::File::for_path(url).uri());
    }
    if url.starts_with("https://") || url.starts_with("http://") || url.starts_with("mailto:") || url.starts_with("steam://uninstall/") && url["steam://uninstall/".len()..].parse::<u32>().is_ok() {
        return uri(url);
    }
    Err(Error::new(ErrorKind::InvalidInput, "unsupported link"))
}

fn icon_dirs() -> &'static [PathBuf] {
    static DIRS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    DIRS.get_or_init(|| {
        let mut dirs = vec![];
        let roots: Vec<_> = std::iter::once(glib::user_data_dir()).chain(glib::system_data_dirs()).collect();
        let theme = util::settings("org.gnome.desktop.interface").map(|s| s.string("icon-theme").to_string()).unwrap_or_default();
        for name in [theme.as_str(), "hicolor", "Adwaita"] {
            if name.is_empty() || name.contains('/') {
                continue;
            }
            for root in &roots {
                let base = root.join("icons").join(name);
                for size in ["scalable", "64x64", "128x128", "96x96", "256x256", "48x48", "512x512", "32x32", "24x24"] {
                    for category in ["apps", "mimetypes", "places", "devices", "status"] {
                        let dir = base.join(size).join(category);
                        if dir.is_dir() && !dirs.contains(&dir) {
                            dirs.push(dir);
                        }
                    }
                }
            }
        }
        dirs.extend(roots.into_iter().map(|d| d.join("pixmaps")));
        dirs
    })
}
fn theme_icon(name: &str, size: u32) -> Option<Pixels> {
    if name.is_empty() || name.contains('/') {
        return None;
    }
    for dir in icon_dirs() {
        for ext in ["svg", "png", "xpm"] {
            let path = dir.join(format!("{name}.{ext}"));
            if path.is_file() {
                if let Ok(p) = image::load(path.to_str()?, size) {
                    return Some(p);
                }
            }
        }
    }
    None
}
pub fn icon(id: &str, size: i32) -> Option<Pixels> {
    let size = size.clamp(16, 1024) as u32;
    if let Some(n) = id.strip_prefix("steam:").and_then(|s| s.parse::<u32>().ok()) {
        return theme_icon(&format!("steam_icon_{n}"), size).or_else(|| theme_icon("steam", size));
    }
    let icon = if Path::new(id).is_absolute() {
        gio::File::for_path(id).query_info("standard::icon", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).ok()?.icon()?
    } else {
        gio::DesktopAppInfo::new(id)?.icon()?
    };
    if let Some(i) = icon.downcast_ref::<gio::FileIcon>() {
        return image::load(i.file().path()?.to_str()?, size).ok();
    }
    icon.downcast_ref::<gio::ThemedIcon>()?.names().iter().find_map(|name| theme_icon(name, size))
}
pub fn sender_icon(id: &str) -> Option<Pixels> {
    theme_icon(id.trim_end_matches(".desktop"), 64)
}
pub fn preview(path: &str, size: u32) -> Option<Pixels> {
    image::load(path, size).ok().or_else(|| icon(path, size as i32))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vdf_accepts_spaces_and_case() {
        let text = "\t\"appid\"\t\"54\"\n\t\"Name\"\t\"Game title\"";
        assert_eq!(field(text, "name"), Some("Game title"));
        assert_eq!(field(text, "path"), None);
    }
    #[test]
    fn unknown_schemes_are_not_commands() {
        assert!(open("steam://uninstall/not-a-number").is_err());
        assert!(open("x-terminal:unknown").is_err());
        assert_eq!(settings_panel("network-wifi"), Some("wifi"));
    }
}
