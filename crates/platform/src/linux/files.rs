//! A bounded home-directory search, intended for a worker. Hidden directories
//! and symlinks are deliberately skipped. No background index is maintained.
pub use crate::records::files::Hit;
use std::{
    collections::VecDeque,
    path::Path,
    time::{Duration, Instant},
};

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
    fn matches_all_words_in_any_order() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/linux");
        assert!(find(&here, "  ", 3).is_empty());
        let v = find(&here, ".RS app", 1);
        assert_eq!(v[0].name, "apps.rs");
    }
}
