# Smooth for GNOME Wayland

This port targets Fedora 45 on x86-64 with GNOME Shell 51 and Wayland. It shares the upstream Rust workspace, layouts, widgets, search, configuration and translations with Windows. Rust paints the UI with Cairo and Pango. The bundled JavaScript extension uses GNOME Shell objects for panel placement, live windows, input, clipboard, notifications, screen capture and blur. It declares support for Shell 51 only. Other desktop environments need their own integration.

## Install for your account

Use a normal GNOME session and run the commands as your desktop user. The installer embeds the extension. No extra download or system service is required.

From this repository, after building, run

```sh
target/release/smooth --install
```

Alternatively, from the directory containing the release archives and checksums, run

```sh
sha256sum --check SHA256SUMS
tar -xzf smooth-linux-x86_64.tar.gz
./smooth-linux-x86_64/smooth --install
```

The checksum list covers both the binary and source archives. The installer writes the following files under your home directory, respecting the XDG data and configuration directories.

- `~/.local/bin/smooth`
- `~/.local/share/applications/smooth-linux.desktop`
- `~/.local/share/gnome-shell/extensions/smooth@smooth-linux.local/{metadata.json,extension.js}`
- `~/.local/share/smooth/installation.json` for tracking installed files

It refuses to replace unrelated or modified files. Sign out and back in after installing or upgrading so GNOME discovers the extension and loads the new JavaScript.

## Preview beside Dash to Panel

```sh
gnome-extensions enable smooth@smooth-linux.local
~/.local/bin/smooth --try
```

The process runs in the foreground. The extension waits for it and stays idle when it stops. Preview leaves the current panel, reserved space and global shortcuts with GNOME. Click the pill for Home, the app grid for Start or the status area for Quick Settings. Right-click the bar for Settings. Running `~/.local/bin/smooth` again opens Settings for the existing instance.

**Preview is interactive.** Actions like changing volume or opening an application take effect. Clipboard history and notification handling are enabled by default, including during preview. See [Privacy and storage](#privacy-and-storage) before using it with sensitive data.

For a first look with both features disabled, enable the extension as above and use this command block in place of the ordinary `--try` command. It creates a separate profile in your session's temporary directory.

```sh
(
    set -e
    export SMOOTH_HOME
    SMOOTH_HOME=$(mktemp -d "${XDG_RUNTIME_DIR:?}/smooth-preview.XXXXXXXX")
    cat > "$SMOOTH_HOME/config.toml" <<'EOF'
[feeds]
clipboard = false
[home]
notifications = false
[alerts]
in_pill = false
codes = false
EOF
    ~/.local/bin/smooth --try
)
```

## Switch to Smooth

Stop the preview in a second terminal and wait for the first terminal to return to its prompt.

```sh
~/.local/bin/smooth --quit
```

In the original terminal, disable Dash to Panel if you use it, then launch Smooth in replacement mode.

```sh
gnome-extensions disable dash-to-panel@jderose9.github.com
~/.local/bin/smooth
```

Smooth yields the panel and keyboard shortcuts while Dash to Panel is enabled. Other panel or shortcut extensions can conflict too. Smooth replaces the GNOME panel for the duration of the process and leaves the existing GNOME keybinding preferences in place. Enable **Settings → General → Start at login** only after testing. This creates `~/.config/autostart/smooth-linux.desktop`.

| Control | Action |
| --- | --- |
| Super | Open Start and type to search apps, settings, files, windows, calculations and the web |
| Super + 1–9 | Switch to or launch a pinned app. Add Shift to request a new window |
| Super + A / B / V | Open Quick Settings, tray or clipboard history |
| Alt + Tab | Switch windows. Type while holding Alt to filter, release to activate, Esc to cancel, Delete to request close |
| Right-click / middle-click on an app | Open its menu / request a new window, configurable to close |
| Ctrl + P / Ctrl + Tab in history | Pin the selection / change the filter |
| Enter in history | Copy the selection. Use Ctrl + V in the destination |
| Ctrl + Z / Enter / Esc while drawing | Undo a stroke / copy the edited screenshot / cancel |

Shortcuts rely on GNOME's usual bindings. A different assignment or another extension can keep an accelerator. Adjust takeover in Smooth's shortcut settings. The bar supports top or bottom placement, auto-hide, multiple screens, widget reordering, live window previews and moving windows by dragging previews. Use the scroll wheel for long lists.

With the bar enabled on all screens, `SMOOTH_SCREEN=0,2 ~/.local/bin/smooth` selects GNOME monitor indices 0 and 2. Shortcuts on an excluded display open on the first selected display. If none of the selected monitors are available, Smooth falls back to the primary display.

## Restore, remove or update

For an immediate return to GNOME, run the first command. Run the second only if you previously disabled Dash to Panel and want it back.

```sh
~/.local/bin/smooth --restore
gnome-extensions enable dash-to-panel@jderose9.github.com
```

The extension releases keyboard grabs and panel space on disconnect, extension disable or a missed heartbeat. The restore command also writes a marker the extension watches independently of the Rust process. If necessary, disable the extension directly with `gnome-extensions disable smooth@smooth-linux.local`. Disable **Start at login** for a lasting switch back, or uninstall.

```sh
~/.local/bin/smooth --uninstall
```

Uninstall disables the extension in the current session, removes owned files and preserves personal data and modified files. For an upgrade, stop Smooth, run the new binary with `--install` and sign out and back in. Updates are manual. The Windows updater is disabled on Linux.

## Privacy and storage

- Settings live in `~/.config/smooth/config.toml`. Personal data lives in `~/.local/share/smooth/`, including tasks, calendar entries, timer, optional screen time and `stash/` for local clipboard history and images. Treat these files and private calendar URLs as sensitive. The files are stored locally without encryption.
- **Settings → Privacy → Remember what I copy** controls new clipboard captures. Marked sensitive formats are skipped. Some applications place secrets on the clipboard as ordinary text. Turning history off does not erase earlier entries. Use the stash controls to clear stored items and remove pinned entries individually.
- To start with history disabled, set `clipboard = false` in the `[feeds]` section of the config before launching. For a separate preview profile, launch with `SMOOTH_HOME="$HOME/.local/share/smooth-preview" ~/.local/bin/smooth --try`. This redirects both settings and personal data. It still sees the current session's clipboard unless disabled.
- The extension forwards new notifications while the relevant features are enabled. Smooth can display login codes and notification text. Turn off notifications in Home and disable pill alerts and codes to stop forwarding. The screen time widget records focused application time when included on the bar.
- Frames, transient transfers and the local socket use the private `$XDG_RUNTIME_DIR/smooth-linux/` directory. Only run a copy of the binary and extension you trust.
- Weather uses Open-Meteo, GitHub uses public contribution data, and calendar and custom HTTPS feeds use the addresses you configure. Web searches open in the default browser. T3 Code and Codex sources start disabled. Connecting Claude Code explicitly sets its status line if available. Smooth refuses to replace an existing unrelated command.

## Linux features and differences

| Area | Linux behavior and limits |
| --- | --- |
| Rendering | GNOME supplies the live backdrop blur. Wallpaper and solid modes are available. Font metrics, system icons, motion, shadows and blur edges differ from DirectComposition. English and Polish are available. GNOME's animation and contrast preferences are respected. |
| Apps and files | GIO launches desktop entries, Steam handles games. New-window behavior depends on the app. Search scans visible home-directory names with a time and entry limit. GNOME recent files require GVfs and permission in GNOME privacy settings. No elevated launches. Installed apps opens GNOME Settings, and Steam handles its own removal flow. |
| Windows | Mutter controls activation, minimization, movement and closing. Applications can decline actions. Some minimized or protected windows have limited previews. Smooth requests normal closes and avoids force-killing apps. |
| Clipboard and screenshots | Text, local file links and PNGs are supported. GNOME's screenshot tool supplies images for history and drawing. Selecting or dragging a stash item copies it. Cross-application file drops and automatic keystroke injection are unavailable. |
| System controls | NetworkManager and its secret agent handle Wi-Fi. BlueZ, UPower and power profiles provide hardware state. Audio uses PipeWire's PulseAudio service. GNOME Settings handles pairing, displays, night light and accessibility. GNOME can still show its own volume or notification overlays. |
| Media and privacy indicators | MPRIS players determine the available actions and seeking. Audio and PipeWire graph data supply microphone and camera indicators. Direct device access and some virtual devices may be invisible. These indicators are informational. |
| Tray | StatusNotifierItem and D-Bus menus are supported. Existing watchers are respected. Preview relies on an existing watcher. Legacy XEmbed icons, custom menus and process termination may be unavailable. |
| Optional hardware | `SMOOTH_DDC=1` enables external brightness for uniquely matched DDC/CI displays accessible to your user. `SMOOTH_WAVE=1` enables the music visualizer. It analyzes the default output monitor in memory while the wave is visible, playback is active and animations are enabled. Only five levels are sent to GNOME. |

The runtime requires GNOME Shell 51, GLib/GIO, Cairo, Pango and GdkPixbuf. Most are part of Fedora Workstation. Optional helpers include `pulseaudio-utils` for pactl and parec, `pipewire-utils` for pw-dump, `util-linux` for setpriv, `curl` for feeds, `zenity` for choosing icons and `ddcutil` for external brightness. Missing services or permission restrictions can leave individual controls unavailable.

## Build and test from source

With rootless Podman, run the following from the repository root. The first build downloads the Fedora toolchain image and Rust dependencies. The wrapper mounts this checkout and stores Cargo's cache under `target/`. On a native Rust setup with the development packages in `linux/Containerfile`, substitute `cargo` for `linux/cargo`.

```sh
linux/cargo fmt --all --check
linux/cargo clippy --workspace --all-targets --locked -- -D warnings
linux/cargo test --workspace --locked
linux/cargo build --release --locked
target/release/smooth --render home /tmp/smooth-home.png light pl scale=1.5
```

The render command uses sample data. The following checks run the host binary with temporary profiles. They do not install into your account or enable the extension in your active GNOME session.

```sh
linux/install-test.sh target/release/smooth
linux/protocol-test.py target/release/smooth
SMOOTH_CAPTURE=1 linux/smoke.sh target/release/smooth
linux/windows.sh target/release/smooth
linux/idle-test.py target/release/smooth
linux/package.sh
```

The tests need Python 3, Bash, zip and dbus-run-session. The two GNOME scripts also use GNOME 51's gnome-shell-test-tool, a virtual display and software rendering. The optional capture writes the isolated session's Start and Quick Settings screenshots under `out/gnome/`. The packaging script uses Git HEAD for the corresponding source archive. Run it from the committed checkout matching the release build. Both archives and SHA-256 checksums go in `out/`.

### Validation scope

On Fedora 45 with GNOME 51.2, isolated Shell tests exercise preview, panel takeover, shortcut handling, paste into Start, clipboard formats, drawing on a synthetic screenshot, forced termination, restart, privacy controls, emergency restore, hover focus and switching between two real Wayland test windows. The Dash to Panel conflict is simulated. A separate protocol test simulates two monitors at 125% and 150% scaling with a negative origin, verifies monitor selection and work-area offsets, and checks settings, to-dos and timer persistence. The idle test measures the Rust process on a simulated empty 1920×1080 display after 12 seconds of warm-up. It excludes GNOME rendering, subprocesses and live services.

Physical multi-monitor and DDC hardware, live audio and camera devices, authenticated networks, real account feeds, screen readers and native Windows execution still require environment-specific validation.

Smooth is licensed under GPL-3.0-only. Weather data is provided by [Open-Meteo](https://open-meteo.com) under CC BY 4.0.
