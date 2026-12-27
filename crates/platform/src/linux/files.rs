//! A bounded home-directory search, intended for a worker. Hidden directories
//! and symlinks are deliberately skipped. No background index is maintained.
pub use crate::records::files::Hit;
use gio::prelude::*;
use std::{
    collections::VecDeque,
    path::Path,
    time::{Duration, Instant},
};

/// Read the GNOME recent view on a worker. GVfs handles XBEL parsing and
/// excludes private bookmarks. Never fall back to scanning the user's data.
pub fn recent(max: usize) -> Vec<(String, String)> {
    let Some(privacy) = super::util::settings("org.gnome.desktop.privacy") else { return vec![] };
    let days = privacy.int("recent-files-max-age");
    if max == 0 || days == 0 || !privacy.boolean("remember-recent-files") {
        return vec![];
    }
    let cutoff = if days < 0 { 0 } else { super::util::now() - i64::from(days) * 86400 };
    let attrs = "standard::name,standard::target-uri,standard::is-hidden,recent::modified";
    let Ok(files) = gio::File::for_uri("recent:///").enumerate_children(attrs, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE) else { return vec![] };
    let entries = std::iter::from_fn(|| files.next_file(gio::Cancellable::NONE).ok().flatten());
    recent_entries(entries.take(4096), cutoff, max)
}

fn recent_entries(entries: impl Iterator<Item = gio::FileInfo>, cutoff: i64, max: usize) -> Vec<(String, String)> {
    let mut local = vec![];
    for entry in entries {
        let modified = entry.attribute_int64("recent::modified");
        if modified < cutoff || (entry.has_attribute("standard::is-hidden") && entry.is_hidden()) {
            continue;
        }
        let Some(uri) = entry.attribute_string("standard::target-uri") else { continue };
        let Ok((path, None)) = glib::filename_from_uri(&uri) else { continue };
        if path.is_absolute() && !path.iter().any(|part| part.as_encoded_bytes().starts_with(b".")) {
            local.push((std::cmp::Reverse(modified), path));
        }
    }
    local.sort_unstable();
    let mut seen = std::collections::HashSet::new();
    local
        .into_iter()
        .filter_map(|(_, path)| {
            if !seen.insert(path.clone()) || !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                return None;
            }
            Some((path.file_name()?.to_str()?.to_owned(), path.to_str()?.to_owned()))
        })
        .take(max)
        .collect()
}

pub fn search(query: &str, max: usize) -> Vec<Hit> {
    find(&glib::home_dir(), query, max)
}
fn find(root: &Path, query: &str, max: usize) -> Vec<Hit> {
    let lower = query.to_lowercase();
    let names: Vec<_> = lower.split_whitespace().collect();
    if names.is_empty() || max == 0 {
        return vec![];
    }
    let start = Instant::now();
    let mut todo = VecDeque::from([root.to_path_buf()]);
    let mut found = vec![];
    let mut budget = 10_000;
    while let Some(dir) = todo.pop_front() {
        if start.elapsed() > Duration::from_millis(125) {
            break;
        }
        let Ok(contents) = dir.read_dir() else { continue };
        for e in contents.flatten() {
            if budget == 0 || found.len() >= max || start.elapsed() > Duration::from_millis(125) {
                return found;
            }
            budget -= 1;
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() {
                todo.push_back(e.path());
            } else if !kind.is_file() {
                continue;
            }
            let key = name.to_lowercase();
            if names.iter().all(|n| key.contains(n)) {
                found.push(Hit { name, path: e.path().to_string_lossy().into_owned(), folder: kind.is_dir() });
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recent_respects_age_locality_hidden_paths_and_limit() {
        let root = glib::mkdtemp(std::env::temp_dir().join("smooth-recent-XXXXXX")).unwrap();
        std::fs::create_dir(root.join(".hidden")).unwrap();
        for name in ["one", "new file", ".hidden/private", "old"] {
            std::fs::write(root.join(name), b"").unwrap();
        }
        let entries = [("one", 3), ("old", 1), ("new file", 5), (".hidden/private", 6), ("one", 2), ("missing", 7), ("remote", 8)].into_iter().map(|(name, stamp)| {
            let info = gio::FileInfo::new();
            let uri = glib::filename_to_uri(root.join(if name == "remote" { "one" } else { name }), (name == "remote").then_some("example.org")).unwrap();
            info.set_attribute_string("standard::target-uri", &uri);
            info.set_attribute_int64("recent::modified", stamp);
            info
        });
        let names = |max| recent_entries(entries.clone(), 2, max).into_iter().map(|(n, _)| n).collect::<Vec<_>>();
        assert_eq!(names(6), ["new file", "one"]);
        assert_eq!(names(1), ["new file"]);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn matches_all_words_in_any_order() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/linux");
        assert!(find(&here, "  ", 3).is_empty());
        let v = find(&here, ".RS app", 1);
        assert_eq!(v[0].name, "apps.rs");
    }
}
