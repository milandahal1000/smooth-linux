//! GNOME background choices from XDG data roots.
use super::util::settings;
use gio::prelude::*;
use std::path::{Path, PathBuf};

pub fn current(dark: bool) -> Option<PathBuf> {
    let s = settings("org.gnome.desktop.background")?;
    let key = if dark { "picture-uri-dark" } else { "picture-uri" };
    gio::File::for_uri(&s.string(key)).path()
}

fn collect(root: &Path, depth: u32, out: &mut Vec<String>) {
    let Ok(dir) = root.read_dir() else { return };
    for f in dir.flatten().take(512) {
        let path = f.path();
        if f.file_type().is_ok_and(|ft| ft.is_dir()) && depth > 0 {
            collect(&path, depth - 1, out);
        } else if matches!(path.extension().and_then(|v| v.to_str()), Some("jpg" | "jpeg" | "png" | "webp" | "jxl" | "svg")) {
            out.push(path.to_string_lossy().into_owned());
        }
    }
}

pub fn choices(max: usize) -> Vec<String> {
    let mut out = vec![];
    for dir in std::iter::once(glib::user_data_dir()).chain(glib::system_data_dirs()) {
        collect(&dir.join("backgrounds"), 2, &mut out);
    }
    out.sort();
    out.dedup();
    out.truncate(max);
    out
}

pub fn set(path: &str) -> std::io::Result<()> {
    let s = settings("org.gnome.desktop.background").ok_or_else(|| std::io::Error::other("GNOME background settings unavailable"))?;
    let uri = gio::File::for_path(path).uri();
    s.delay();
    s.set_string("picture-uri", &uri).map_err(std::io::Error::other)?;
    s.set_string("picture-uri-dark", &uri).map_err(std::io::Error::other)?;
    s.apply();
    Ok(())
}
