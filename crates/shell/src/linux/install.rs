//! A per-user install. Only files whose saved checksum still matches are
//! replaced or removed. The manifest never supplies paths to the installer.
use super::{bridge, feeds};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
};

const UUID: &str = "smooth@smooth-linux.local";
const JS: &str = include_str!("../../../../linux/extension/extension.js");
const META: &str = include_str!("../../../../linux/extension/metadata.json");
const DESKTOP: &str = "smooth-linux.desktop";

struct Paths {
    exe: PathBuf,
    desktop: PathBuf,
    startup: PathBuf,
    extension: PathBuf,
    manifest: PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Manifest {
    // A slot holds both old and new checksums until the update finishes.
    smooth_linux_v1: [Vec<String>; 4],
}

fn checksum(data: &[u8]) -> String {
    glib::compute_checksum_for_data(glib::ChecksumType::Sha256, data).expect("SHA256 is built into GLib").to_string()
}

fn conflict(p: &Path) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, format!("Keeping unrelated or modified file {}", p.display()))
}
fn contents(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match path.symlink_metadata() {
        Ok(m) if m.is_file() => fs::read(path).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
        _ => Err(conflict(path)),
    }
}

fn replace(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let dir = path.parent().ok_or_else(|| io::Error::other("Missing install directory"))?;
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().recursive(true).mode(if mode == 0o600 { 0o700 } else { 0o755 }).create(dir)?;
    let tmp = dir.join(format!(".smooth-{}", glib::uuid_string_random()));
    let mut f = fs::OpenOptions::new().create_new(true).write(true).mode(mode).open(&tmp)?;
    let result = f.write_all(bytes).and_then(|_| f.sync_all()).and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

impl Paths {
    fn new(home: PathBuf, data: PathBuf, config: PathBuf) -> Self {
        Self {
            exe: home.join(".local/bin/smooth"),
            desktop: data.join("applications").join(DESKTOP),
            startup: config.join("autostart").join(DESKTOP),
            extension: data.join("gnome-shell/extensions").join(UUID),
            manifest: data.join("smooth/installation.json"),
        }
    }
    fn current() -> Self {
        Self::new(glib::home_dir(), glib::user_data_dir(), glib::user_config_dir())
    }
    fn paths(&self) -> [PathBuf; 4] {
        [self.exe.clone(), self.desktop.clone(), self.extension.join("extension.js"), self.extension.join("metadata.json")]
    }
    fn entry(&self) -> io::Result<String> {
        let path = self.exe.to_str().filter(|s| !s.chars().any(char::is_control)).ok_or_else(|| io::Error::other("Unsupported path for a desktop entry"))?;
        // Desktop strings and the Exec argument syntax each interpret escapes.
        let mut arg = String::new();
        for c in path.chars() {
            if matches!(c, '"' | '$' | '`' | '\\') {
                arg.push('\\');
            }
            if c == '%' {
                arg.push('%');
            }
            arg.push(c);
        }
        let arg = arg.replace('\\', "\\\\");
        Ok(format!("[Desktop Entry]\nType=Application\nName=Smooth\nComment=Floating desktop bar for GNOME\nExec=\"{arg}\"\nIcon=preferences-desktop-symbolic\nCategories=Utility;\nOnlyShowIn=GNOME;\nTerminal=false\nX-Smooth-Linux=true\n"))
    }
    fn manifest(&self) -> io::Result<Option<Manifest>> {
        if self.extension.is_symlink() {
            return Err(conflict(&self.extension));
        }
        contents(&self.manifest)?.map(|bytes| serde_json::from_slice(&bytes).map_err(|_| conflict(&self.manifest))).transpose()
    }
    fn deploy(&self, exe: &[u8]) -> io::Result<()> {
        let desktop = self.entry()?;
        let data = [exe, desktop.as_bytes(), JS.as_bytes(), META.as_bytes()];
        let paths = self.paths();
        let old = self.manifest()?;
        if old.is_none() && self.extension.exists() && self.extension.read_dir()?.next().is_some() {
            return Err(conflict(&self.extension));
        }
        let mut manifest = old.unwrap_or_default();
        for (i, path) in paths.iter().enumerate() {
            let checks = &mut manifest.smooth_linux_v1[i];
            let existing = contents(path)?.map(|v| checksum(&v));
            if existing.as_ref().is_some_and(|s| !checks.contains(s)) {
                return Err(conflict(path));
            }
            *checks = existing.into_iter().chain(std::iter::once(checksum(data[i]))).collect();
        }
        replace(&self.manifest, &serde_json::to_vec(&manifest)?, 0o600)?;
        for (i, path) in paths.iter().enumerate() {
            replace(path, data[i], if i == 0 { 0o755 } else { 0o644 })?;
            manifest.smooth_linux_v1[i] = vec![checksum(data[i])];
        }
        replace(&self.manifest, &serde_json::to_vec(&manifest)?, 0o600)
    }
    fn startup(&self, on: bool) -> io::Result<()> {
        let entry = self.entry()?;
        let existing = contents(&self.startup)?;
        if existing.as_deref().is_some_and(|s| s != entry.as_bytes()) {
            return Err(conflict(&self.startup));
        }
        if on {
            let manifest = self.manifest()?.ok_or_else(|| io::Error::other("Run smooth --install before enabling automatic start"))?;
            if !contents(&self.exe)?.is_some_and(|data| manifest.smooth_linux_v1[0].contains(&checksum(&data))) {
                return Err(conflict(&self.exe));
            }
            replace(&self.startup, entry.as_bytes(), 0o644)
        } else if existing.is_some() {
            fs::remove_file(&self.startup)
        } else {
            Ok(())
        }
    }
    fn remove(&self, manifest: &Manifest) -> io::Result<()> {
        if let Err(e) = self.startup(false) {
            eprintln!("{e}");
        }
        for (path, checks) in self.paths().iter().zip(&manifest.smooth_linux_v1) {
            match contents(path) {
                Ok(Some(v)) if checks.contains(&checksum(&v)) => fs::remove_file(path)?,
                Ok(None) => {}
                Ok(Some(_)) => eprintln!("{}", conflict(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => eprintln!("{e}"),
                Err(e) => return Err(e),
            }
        }
        let _ = fs::remove_dir(&self.extension); // succeeds only if empty
        fs::remove_file(&self.manifest)
    }
}

pub(super) fn autostart() -> bool {
    let p = Paths::current();
    matches!((p.entry(),contents(&p.startup)),(Ok(s),Ok(Some(bytes))) if bytes==s.as_bytes())
}
pub(super) fn set_autostart(on: bool) -> io::Result<()> {
    Paths::current().startup(on)
}
pub(super) fn install() -> io::Result<()> {
    let p = Paths::current();
    p.deploy(&fs::read(std::env::current_exe()?)?)?;
    println!("Installed {}. Sign out and back in so GNOME loads the extension files.\nThen run gnome-extensions enable {UUID}\nPreview with ~/.local/bin/smooth --try", p.exe.display());
    Ok(())
}
pub(super) fn uninstall() -> io::Result<()> {
    let p = Paths::current();
    let Some(manifest) = p.manifest()? else {
        println!("Smooth is not installed.");
        return Ok(());
    };
    if let Ok(dir) = bridge::dir() {
        if let Err(e) = bridge::control(&dir, "restore") {
            if !matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) {
                return Err(e);
            }
        }
    }
    let enabled = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
        && Command::new("gnome-extensions").args(["list", "--enabled"]).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).lines().any(|s| s == UUID));
    if enabled && !Command::new("gnome-extensions").args(["disable", UUID]).status()?.success() {
        return Err(io::Error::other("Disable Smooth in GNOME Extensions before removing it"));
    }
    if let Err(e) = feeds::disconnect_claude() {
        eprintln!("Could not disconnect the Claude status line. {e}");
    }
    p.remove(&manifest)?;
    println!("Removed Smooth. Settings and personal data were preserved.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> (PathBuf, Paths) {
        let dir = glib::mkdtemp(std::env::temp_dir().join("smooth test-XXXXXX")).unwrap();
        let p = Paths::new(dir.clone(), dir.join("share"), dir.join("config"));
        (dir, p)
    }
    #[test]
    fn installs_updates_and_preserves_modified_files() {
        let (dir, p) = sample();
        assert!(p.startup(true).is_err());
        p.deploy(b"1").unwrap();
        p.startup(true).unwrap();
        p.deploy(b"2").unwrap();
        assert_eq!(fs::read(&p.exe).unwrap(), b"2");
        assert_eq!(fs::read_to_string(&p.startup).unwrap(), p.entry().unwrap());
        let custom = p.extension.join("local.txt");
        fs::write(&custom, b"mine").unwrap();
        fs::write(&p.desktop, b"user edits").unwrap();
        assert!(p.deploy(b"3").is_err());
        assert_eq!(fs::read(&p.exe).unwrap(), b"2");
        p.remove(&p.manifest().unwrap().unwrap()).unwrap();
        assert_eq!(fs::read(&p.desktop).unwrap(), b"user edits");
        assert!(custom.exists() && !p.exe.exists() && !p.startup.exists() && !p.manifest.exists());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn refuses_name_collisions_and_symlinks() {
        let (dir, p) = sample();
        fs::create_dir_all(p.exe.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(dir.join("unrelated"), &p.exe).unwrap();
        assert!(p.deploy(b"binary").is_err());
        assert!(!p.manifest.exists() && p.exe.is_symlink());
        fs::remove_dir_all(dir).unwrap();
    }
}
