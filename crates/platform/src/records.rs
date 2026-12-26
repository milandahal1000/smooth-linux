//! Shared platform data models. Native backends fill in these records.

pub mod apps {
    use smooth_core::removal::Remove;
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct App {
        /// The name Windows knows it by, valid under `shell:AppsFolder`; a `steam:` link for games.
        pub id: String,
        pub name: String,
        /// The program behind the shortcut, if there is one.
        pub target: String,
        /// The folder of a package or a game.
        pub place: String,
        pub remove: Remove,
    }
}

pub mod audio {
    #[derive(Clone, Debug, PartialEq, Default)]
    pub struct Device {
        pub id: String,
        pub name: String,
        pub headphones: bool,
    }
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        /// Program path, or empty for system sounds.
        pub exe: String,
        pub volume: f32,
        pub muted: bool,
        pub playing: bool,
    }
    #[derive(Clone, Debug, PartialEq, Default)]
    pub struct Sound {
        pub volume: f32,
        pub muted: bool,
        /// Id of the output in use; empty when there is none.
        pub device: String,
        pub devices: Vec<Device>,
        pub sessions: Vec<Session>,
    }
    pub const BANDS: usize = 5;
}

pub mod files {
    #[derive(Clone, Debug, PartialEq)]
    pub struct Hit {
        pub name: String,
        pub path: String,
        pub folder: bool,
    }
}

pub mod image {
    /// Premultiplied BGRA.
    #[derive(Clone, PartialEq)]
    pub struct Pixels {
        pub w: u32,
        pub h: u32,
        pub bgra: Vec<u8>,
    }
    impl std::fmt::Debug for Pixels {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{}x{}", self.w, self.h)
        }
    }

    impl Pixels {
        pub fn rgba(&self) -> Vec<u8> {
            self.bgra.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]).collect()
        }
        /// Shrink by averaging; used for colour extraction and blurring.
        pub fn shrink(&self, w: u32, h: u32) -> Pixels {
            let (w, h) = (w.clamp(1, self.w.max(1)), h.clamp(1, self.h.max(1)));
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for y in 0..h {
                let (y0, y1) = (y * self.h / h, ((y + 1) * self.h / h).max(y * self.h / h + 1));
                for x in 0..w {
                    let (x0, x1) = (x * self.w / w, ((x + 1) * self.w / w).max(x * self.w / w + 1));
                    let mut s = [0u32; 4];
                    for yy in y0..y1 {
                        for p in self.bgra[((yy * self.w + x0) * 4) as usize..((yy * self.w + x1) * 4) as usize].as_chunks::<4>().0 {
                            for i in 0..4 {
                                s[i] += p[i] as u32;
                            }
                        }
                    }
                    let n = (y1 - y0) * (x1 - x0);
                    out.extend(s.map(|v| (v / n) as u8));
                }
            }
            Pixels { w, h, bgra: out }
        }
        /// Three box passes: close to a Gaussian and fast.
        pub fn blur(&mut self, radius: usize) {
            let (w, h) = (self.w as usize, self.h as usize);
            if w == 0 || h == 0 || radius == 0 {
                return;
            }
            let mut tmp = vec![0u8; self.bgra.len()];
            let pass = |src: &[u8], dst: &mut [u8], n: usize, lines: usize, step: usize, line: usize| {
                for l in 0..lines {
                    let at = |i: isize| l * line + (i.clamp(0, n as isize - 1) as usize) * step;
                    for c in 0..4 {
                        let r = radius as isize;
                        let mut sum: u32 = (-r..=r).map(|i| src[at(i) + c] as u32).sum();
                        for i in 0..n as isize {
                            dst[at(i) + c] = (sum / (2 * r as u32 + 1)) as u8;
                            sum = sum + src[at(i + r + 1) + c] as u32 - src[at(i - r) + c] as u32;
                        }
                    }
                }
            };
            for _ in 0..3 {
                pass(&self.bgra, &mut tmp, w, h, 4, w * 4);
                pass(&tmp, &mut self.bgra, h, w, w * 4, 4);
            }
        }
    }
}

pub mod media {
    use crate::image::Pixels;
    use std::sync::Arc;
    use std::time::Instant;
    #[derive(Clone, Debug)]
    pub struct Track {
        pub app: String,
        pub title: String,
        pub artist: String,
        pub cover: Option<Arc<Pixels>>,
        pub playing: bool,
        /// Seconds at the moment `at`.
        pub position: f64,
        pub duration: f64,
        pub at: Instant,
        pub can_next: bool,
        pub can_prev: bool,
        pub can_seek: bool,
        /// How many apps offer something to play.
        pub sources: usize,
    }
    impl Track {
        pub fn now(&self) -> f64 {
            let p = self.position + if self.playing { self.at.elapsed().as_secs_f64() } else { 0.0 };
            if self.duration > 0.0 {
                p.min(self.duration)
            } else {
                p
            }
        }
    }
    impl PartialEq for Track {
        fn eq(&self, o: &Self) -> bool {
            let same_cover = match (&self.cover, &o.cover) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (a, b) => a.is_none() && b.is_none(),
            };
            same_cover
                && (&self.app, &self.title, &self.artist, self.playing, self.duration, self.can_next, self.can_prev, self.can_seek, self.sources)
                    == (&o.app, &o.title, &o.artist, o.playing, o.duration, o.can_next, o.can_prev, o.can_seek, o.sources)
                && (self.now() - o.now()).abs() < 1.5
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Cmd {
        /// Sessions came or went; look again.
        Sessions,
        /// Something about the current one changed.
        Changed,
        /// Title or cover changed.
        Song,
        Toggle,
        Next,
        Prev,
        Seek(f64),
        /// Follow the next app that has something to play.
        Other,
        Players,
        Preview(u64, Button),
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Button {
        Previous,
        Play,
        Pause,
        Next,
    }

    /// Window previews need only the transport state, even for players that are not current.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Player {
        pub key: u64,
        pub app: String,
        pub playing: bool,
        pub can_play_pause: bool,
        pub can_prev: bool,
        pub can_next: bool,
    }
}

pub mod net {
    #[derive(Clone, Debug, PartialEq, Default)]
    pub struct Wifi {
        pub ssid: String,
        /// 0–100.
        pub signal: u32,
        pub secure: bool,
        pub known: bool,
        pub connected: bool,
        /// What Windows calls it; not always the name of the network.
        pub profile: String,
    }
    #[derive(Clone, Debug, PartialEq, Default)]
    pub struct Bluetooth {
        pub name: String,
        pub connected: bool,
        pub battery: Option<u8>,
    }
    #[derive(Clone, Debug, PartialEq, Default)]
    pub struct Net {
        pub online: bool,
        /// Name of the connection; the network's name on Wi-Fi.
        pub name: String,
        pub wireless: bool,
        /// 0–4.
        pub bars: u8,
        /// `None`: this computer has no such radio.
        pub wifi: Option<bool>,
        pub bluetooth: Option<bool>,
        pub networks: Vec<Wifi>,
        /// Windows wants the location permission before it lists networks.
        pub blocked: bool,
        /// The network that could not be joined last time.
        pub failed: Option<String>,
        pub devices: Vec<Bluetooth>,
    }
}

pub mod notify {
    use smooth_core::toast::Face;
    #[derive(Clone, Debug, PartialEq)]
    pub struct Note {
        pub id: u32,
        pub app: String,
        pub aumid: String,
        pub title: String,
        pub body: String,
        /// Seconds since 1970, UTC.
        pub at: i64,
        pub face: Option<Face>,
        /// Where a click leads, when the notification says so itself.
        pub link: Option<String>,
    }
}

pub mod power {
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Battery {
        pub percent: u8,
        pub charging: bool,
        pub plugged: bool,
        pub saver: bool,
        pub minutes: Option<u32>,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Mode {
        Efficiency,
        Balanced,
        Performance,
    }
    #[derive(Clone, Debug, PartialEq)]
    pub struct Plan {
        pub id: u128,
        pub name: String,
        pub active: bool,
    }
    /// One screen whose brightness can be changed, 0–1.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Screen {
        pub monitor: isize,
        pub level: f32,
    }
}

pub mod privacy {
    #[derive(Clone, Debug, PartialEq, Default)]
    pub struct InUse {
        /// Program paths or app ids.
        pub microphone: Vec<String>,
        pub camera: Vec<String>,
    }
}

pub mod stats {
    #[derive(Clone, Debug, PartialEq, Default)]
    pub struct Disk {
        pub letter: char,
        pub label: String,
        pub free: u64,
        pub total: u64,
        /// How much of the time the drive it is on was at work, 0–1.
        pub busy: f32,
    }
    #[derive(Clone, Debug, PartialEq, Default)]
    pub struct Stats {
        /// 0–1.
        pub cpu: f32,
        pub mem_used: u64,
        pub mem_total: u64,
        pub disks: Vec<Disk>,
        /// Bytes per second.
        pub down: f64,
        pub up: f64,
    }
    #[derive(Clone, Debug, PartialEq)]
    pub struct Process {
        pub exe: String,
        pub cpu: f32,
        pub memory: u64,
    }
}

pub mod util {
    /// Choices the user made in Windows that the shell follows.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct SystemLook {
        pub dark: bool,
        pub transparency: bool,
        pub animations: bool,
        pub h24: bool,
        pub polish: bool,
        /// The accent colour of Windows as `0xrrggbb`. Programs with moving wallpapers can keep it in step with the picture.
        pub accent: Option<u32>,
    }
}

pub mod wins {
    #[derive(Clone, Debug, PartialEq)]
    pub struct Win {
        pub hwnd: isize,
        pub title: String,
        /// The app's own id if it has one.
        pub aumid: String,
        pub exe: String,
        pub pid: u32,
        pub minimized: bool,
        pub monitor: isize,
    }
}
