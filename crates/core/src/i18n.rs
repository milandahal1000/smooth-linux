//! English is the source language; the key is the English text itself.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

static POLISH: AtomicBool = AtomicBool::new(false);

pub fn set_polish(on: bool) {
    POLISH.store(on, Ordering::Relaxed);
}
pub fn polish() -> bool {
    POLISH.load(Ordering::Relaxed)
}

fn table() -> &'static HashMap<&'static str, &'static str> {
    static T: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    T.get_or_init(|| include_str!("pl.txt").lines().filter_map(|l| l.split_once(" = ")).collect())
}

pub fn tr(en: &'static str) -> &'static str {
    // Shared views name platform actions with their original English keys.
    #[cfg(target_os = "linux")]
    let en = match en {
        "Start with Windows" => "Start at login",
        "The Windows taskbar hides while this runs" => "Hide the GNOME panel while Smooth runs",
        "Like Windows" => "Like GNOME",
        "As in Windows" => "As in GNOME",
        "Windows key and Alt+Tab" => "Super and Alt+Tab",
        "The Windows key opens Start and search" => "Super opens Start and search",
        "Windows settings" => "GNOME Settings",
        "Windows Update" => "Software updates",
        "Animation effects are switched off in Windows, so everything appears at once here too." => "Animations are disabled in GNOME Settings.",
        "Uses the index Windows already keeps" => "Search visible files in your home folder",
        "Windows is not sharing notifications" => "Notifications are unavailable",
        "Allow access in Windows settings" => "Check notification settings",
        "Windows shows its own banners too" => "GNOME also displays notification banners",
        "Taken over from Windows" => "GNOME shortcuts",
        "Windows key" => "Super key",
        "Start, Win+1–9, Win+A, Win+B, Win+S" => "Start, Super+1–9, Super+A",
        "The pill shows the volume instead of the Windows bubble" => "Show volume changes in the pill",
        "Passwords from password managers are always skipped" => "Apps must mark sensitive clipboard data as private",
        "GitHub is asked for new versions, unless you switch that off. The rest only if you switch it on: weather (Open-Meteo), calendars at the addresses you add, public contributions from GitHub. Web searches open in your browser." => "Weather, calendars and GitHub activity use the network when configured. Web searches open in your browser.",
        "Free software under the GPL 3.0 licence. An independent project, not connected with Microsoft." => "Free software under the GPL 3.0 licence.",
        "The Windows taskbar comes back at once" => "Restore the GNOME panel",
        "Windows hides the network list" => "Network list unavailable",
        "Allow location access for desktop apps" => "Check Wi-Fi settings",
        "Task Manager" => "System Monitor",
        "Paste" => "Copy",
        "Cast" => "Displays",
        _ => en,
    };
    if polish() {
        table().get(en).copied().unwrap_or(en)
    } else {
        en
    }
}
pub fn known(en: &str) -> bool {
    table().contains_key(en)
}

/// `n` of something, with Polish plural forms: `plural(5, "app", "apps", ["aplikacja", "aplikacje", "aplikacji"])`.
pub fn plural(n: u64, one: &str, many: &str, pl: [&str; 3]) -> String {
    let word = if polish() {
        match (n, n % 10, n % 100) {
            (1, ..) => pl[0],
            (_, 2..=4, t) if !(12..=14).contains(&t) => pl[1],
            _ => pl[2],
        }
    } else if n == 1 {
        one
    } else {
        many
    };
    format!("{n} {word}")
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const MONTHS_PL: [&str; 12] = ["stycznia", "lutego", "marca", "kwietnia", "maja", "czerwca", "lipca", "sierpnia", "września", "października", "listopada", "grudnia"];
const MONTHS_PL_NOM: [&str; 12] = ["Styczeń", "Luty", "Marzec", "Kwiecień", "Maj", "Czerwiec", "Lipiec", "Sierpień", "Wrzesień", "Październik", "Listopad", "Grudzień"];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const DAYS_PL: [&str; 7] = ["poniedziałek", "wtorek", "środa", "czwartek", "piątek", "sobota", "niedziela"];
const SHORT_PL: [&str; 7] = ["pon.", "wt.", "śr.", "czw.", "pt.", "sob.", "niedz."];

pub fn weekday(w: usize) -> &'static str {
    if polish() {
        DAYS_PL[w % 7]
    } else {
        DAYS[w % 7]
    }
}
pub fn weekday_short(w: usize) -> &'static str {
    if polish() {
        SHORT_PL[w % 7]
    } else {
        &DAYS[w % 7][..3]
    }
}
pub fn month(m: u8) -> &'static str {
    let i = (m.max(1) as usize - 1) % 12;
    if polish() {
        MONTHS_PL_NOM[i]
    } else {
        MONTHS[i]
    }
}
/// Polish names of days are written small, but not at the beginning of a line.
pub fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}
/// `Thursday, December 24` / `czwartek, 24 grudnia`.
pub fn long_date(d: crate::date::Date) -> String {
    let i = (d.m.max(1) as usize - 1) % 12;
    if polish() {
        format!("{}, {} {}", weekday(d.weekday()), d.d, MONTHS_PL[i])
    } else {
        format!("{}, {} {}", weekday(d.weekday()), MONTHS[i], d.d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plurals_and_dates() {
        let p = ["plik", "pliki", "plików"];
        let f = |n| plural(n, "file", "files", p);
        assert_eq!((f(1), f(2)), ("1 file".into(), "2 files".into()));
        set_polish(true);
        assert_eq!((0..7).map(|d| capital(weekday(d))).collect::<String>(), "PoniedziałekWtorekŚrodaCzwartekPiątekSobotaNiedziela");
        assert_eq!([f(1), f(3), f(5), f(12), f(22)], ["1 plik", "3 pliki", "5 plików", "12 plików", "22 pliki"].map(String::from));
        assert_eq!(long_date(crate::date::Date::new(2026, 12, 24)), "czwartek, 24 grudnia");
        set_polish(false);
        assert_eq!(long_date(crate::date::Date::new(2026, 12, 24)), "Thursday, December 24");
    }
}
