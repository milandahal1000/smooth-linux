# Smooth on Linux

Target system is Fedora 45 x86-64, GNOME Shell 51, Wayland. The port shares the Rust workspace with Windows. The original design and release documentation describe the Windows build.

From the repository root use `linux/cargo test --workspace --locked` or `linux/cargo build --release --locked`. The wrapper creates a rootless Fedora Podman image with the toolchain on first use. It only mounts this repository. Run the built executable on the host. The same Cargo commands work directly with the development packages listed in `linux/Containerfile`.

## Parity checklist

- [x] Portable logic, geometry, spring engine and tests
- [x] Native painting and offline view rendering
- [x] GNOME 51 shell adapter, monitor layout and floating islands
- [x] Apps, search, pinned tasks, live windows and switcher
- [x] System status, quick settings, audio, networking and tray
- [x] Home, media, calendar, timers, widgets and notifications
- [x] Clipboard, stash, images, files and screenshots
- [ ] Panel and shortcut replacement, recovery and conflict handling
- [ ] User installation, configuration, languages and accessibility
- [ ] Isolated integration tests and release packaging
