//! Only a private, local, owner-accessible Unix socket is used. No session bus
//! service exposes window control or the contents of the clipboard.
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::Duration;

pub fn dir() -> io::Result<PathBuf> {
    let root = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute()).ok_or_else(|| io::Error::other("XDG_RUNTIME_DIR must be an absolute path in a user session"))?;
    let path = root.join("smooth-linux");
    match fs::DirBuilder::new().mode(0o700).create(&path) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let meta = path.symlink_metadata()?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err(io::Error::other("Smooth needs a private runtime directory (mode 0700)"));
    }
    Ok(path)
}
pub fn control(path: &Path, command: &str) -> io::Result<()> {
    // GNOME watches this directory independently of our event loop. Even a
    // stopped or wedged process must be unable to keep ownership of the panel.
    if command == "restore" {
        let marker = path.join("restore");
        let _ = fs::remove_file(&marker);
        File::create_new(marker)?;
    }
    let mut s = UnixStream::connect(path.join("control.sock"))?;
    writeln!(s, "{}", json!({"type":"control","command":command}))
}
pub struct Server {
    _lock: File,
    socket: PathBuf,
    pub listener: UnixListener,
}
impl Server {
    pub fn bind(dir: &Path) -> io::Result<Self> {
        let lock = File::options().create(true).write(true).truncate(false).open(dir.join("instance"))?;
        lock.try_lock().map_err(|_| io::Error::new(io::ErrorKind::AddrInUse, "Smooth is running"))?;
        let _ = fs::remove_file(dir.join("restore"));
        let socket = dir.join("control.sock");
        if socket.exists() {
            fs::remove_file(&socket)?;
        }
        let listener = UnixListener::bind(&socket)?;
        Ok(Self { _lock: lock, socket, listener })
    }
    pub fn listen(&self, tx: Sender<Event>) -> io::Result<()> {
        let listener = self.listener.try_clone()?;
        std::thread::spawn(move || {
            for (id, s) in listener.incoming().enumerate() {
                let Ok(s) = s else { break };
                let tx = tx.clone();
                std::thread::spawn(move || {
                    if let Err(e) = read(id, s, &tx) {
                        eprintln!("Smooth connection: {e}");
                    }
                    let _ = tx.send(Event::Closed(id));
                });
            }
        });
        Ok(())
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
    }
}
pub enum Event {
    Wallpaper(u64, smooth_platform::image::Pixels),
    Pictures(Vec<(String, smooth_platform::image::Pixels)>),
    Levels([f32; smooth_platform::audio::BANDS]),
    Catalog(Vec<smooth_platform::apps::App>, Vec<String>, Vec<(String, String)>),
    Icon(String, String),
    Media(Box<super::media::Snapshot>),
    Tray(super::tray::Update),
    System(Box<super::system::Snapshot>),
    Files(String, Vec<smooth_platform::files::Hit>),
    Connected(usize, UnixStream),
    Closed(usize),
    Message(usize, Value),
    Control(String),
}
fn read(id: usize, s: UnixStream, tx: &Sender<Event>) -> io::Result<()> {
    s.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut r = BufReader::new(s);
    let mut first = true;
    loop {
        let mut line = String::new();
        if r.by_ref().take(2 * 1024 * 1024).read_line(&mut line)? == 0 {
            break;
        }
        if !line.ends_with('\n') {
            return Err(io::Error::other("oversized frame"));
        }
        let m: Value = serde_json::from_str(&line)?;
        if first {
            if m["type"] == "control" {
                let _ = tx.send(Event::Control(m["command"].as_str().unwrap_or_default().into()));
                break;
            }
            if m["type"] != "hello" || m["version"] != 1 {
                return Err(io::Error::other("incompatible extension protocol"));
            }
            if tx.send(Event::Connected(id, r.get_ref().try_clone()?)).is_err() {
                break;
            }
            first = false;
        }
        if tx.send(Event::Message(id, m)).is_err() {
            break;
        }
    }
    Ok(())
}
pub fn send(s: &mut UnixStream, v: &Value) -> io::Result<()> {
    let mut b = serde_json::to_vec(v)?;
    b.push(b'\n');
    s.write_all(&b)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versioned_handshake_and_control() {
        for (payload, valid) in
            [(json!({"type":"hello","version":1}), true), (json!({"type":"hello","version":2}), false), (json!({"type":"pointer"}), false), (json!({"type":"control","command":"restore"}), true)]
        {
            let (mut a, b) = UnixStream::pair().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            send(&mut a, &payload).unwrap();
            drop(a);
            assert_eq!(read(1, b, &tx).is_ok(), valid);
            assert_eq!(rx.try_recv().is_ok(), valid);
        }
    }
}
