// SPDX-License-Identifier: GPL-3.0-only
// Smooth owns layout and state. This adapter owns only GNOME objects and their lifetimes.
import Clutter from 'gi://Clutter';
import Cogl from 'gi://Cogl';
import GdkPixbuf from 'gi://GdkPixbuf';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import {PickPixel} from 'resource:///org/gnome/shell/ui/screenshot.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const masks = Clutter.ModifierType;
const modifiers = flags => ({
    shift: !!(flags & masks.SHIFT_MASK),
    ctrl: !!(flags & masks.CONTROL_MASK),
    alt: !!(flags & masks.MOD1_MASK),
});
const inside = (r, x, y) => x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h;
const userMode = () => Main.sessionMode.currentMode === 'user' && !Main.sessionMode.isLocked;
const layout = () => Main.layoutManager;

export default class Smooth extends Extension {
    enable() {
        this._dir = GLib.build_filenamev([GLib.get_user_runtime_dir(), 'smooth-linux']);
        this._socket = this._dir + '/control.sock';
        this._layers = new Map();
        this._signals = [];
        this._wins = new Map();
        this._sources = new Map();
        this._notes = new Map();
        this._nextId = 0;
        this._struts = [];
        this._edges = [];
        this._alive = true;
        // The binary may start after Shell, or be restarted after a crash.
        GLib.mkdir_with_parents(this._dir, 0o700);
        this._watch = Gio.File.new_for_path(this._dir).monitor_directory(Gio.FileMonitorFlags.NONE, null);
        this._watch.connect('changed', (_, file, _other, event) => {
            if (file.get_path() === this._dir + '/restore' && event === Gio.FileMonitorEvent.CREATED) {
                this._retried = true;
                this._disconnect();
                return;
            }
            if (file.get_path() === this._socket && event === Gio.FileMonitorEvent.CREATED)
                this._connect();
        });
        this._connect();
    }

    disable() {
        this._alive = false;
        this._watch?.cancel();
        this._watch = null;
        this._disconnect();
    }

    _listen(obj, signal, callback, list = this._signals) {
        list.push([obj, obj.connect(signal, callback)]);
    }

    _clear(list) {
        for (const [obj, id] of list.splice(0)) {
            if (!(obj instanceof GObject.Object) || GObject.signal_handler_is_connected(obj, id))
                obj.disconnect(id);
        }
    }

    _connect() {
        if (!this._alive || this._cancel || !userMode() ||
            GLib.file_test(this._dir + '/restore', GLib.FileTest.EXISTS))
            return;
        const token = this._cancel = new Gio.Cancellable();
        const client = new Gio.SocketClient();
        client.connect_async(Gio.UnixSocketAddress.new(this._socket), token, (obj, res) => {
            try {
                const socket = obj.connect_finish(res);
                if (token.is_cancelled()) {
                    socket.close(null);
                    return;
                }
                this._connection = socket;
                this._reader = new Gio.DataInputStream({base_stream: socket.get_input_stream()});
                this._writer = socket.get_output_stream();
                this._queue = [];
                this._writing = false;
                this._listen(Main.extensionManager, 'extension-state-changed', (_, ext) => {
                    if (ext.uuid === 'dash-to-panel@jderose9.github.com') {
                        this._apply();
                        this._hello();
                    }
                });
                const prefs = new Gio.Settings({schema_id: 'org.gnome.desktop.interface'});
                const background = new Gio.Settings({schema_id: 'org.gnome.desktop.background'});
                for (const settings of [prefs, background])
                    this._listen(settings, 'changed', () => this._send({type: 'look'}));
                this._listen(layout(), 'monitors-changed', () => this._hello());
                this._listen(global.display, 'in-fullscreen-changed', () => this._hello());
                for (const name of ['notify::focus-window', 'window-created', 'restacked'])
                    this._listen(global.display, name, () => this._scheduleWindows());
                this._listen(global.workspace_manager, 'active-workspace-changed', () => this._scheduleWindows());
                this._listen(Main.overview, 'showing', () => {
                    if (this._grab)
                        this._send({type: 'dismiss'});
                    this._modal(false);
                    this._visibility();
                });
                this._listen(Main.overview, 'hidden', () => {
                    this._visibility();
                    this._apply();
                });
                this._listen(global.stage, 'captured-event', (_, e) => this._input(e));
                this._hello();
                this._read(token);
            } catch (e) {
                if (token.is_cancelled())
                    return;
                if (this._connection)
                    console.error('Smooth connection', e);
                this._disconnect();
            }
        });
    }

    _disconnect() {
        this._cancel?.cancel();
        this._cancel = null;
        this._writer = this._reader = null;
        this._connection?.close_async(GLib.PRIORITY_DEFAULT, null, null);
        this._connection = null;
        this._queue = [];
        this._restore();
        this._clear(this._signals);
        for (const signals of this._wins.values())
            this._clear(signals);
        this._wins.clear();
        for (const name of ['_windowsIdle', '_watchdog', '_retry']) {
            if (this[name])
                GLib.Source.remove(this[name]);
            this[name] = 0;
        }
        // Retry a connect race between bind() and listen(). Otherwise rely on
        // the file monitor so that an installed but unused bridge stays asleep.
        if (this._alive && GLib.file_test(this._socket, GLib.FileTest.EXISTS) && !this._retried) {
            this._retried = true;
            this._retry = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 500, () => {
                this._retry = 0;
                this._connect();
                return GLib.SOURCE_REMOVE;
            });
        }
    }

    _read(token) {
        this._reader.read_line_async(GLib.PRIORITY_DEFAULT, token, (input, res) => {
            if (token.is_cancelled())
                return;
            try {
                const [line] = input.read_line_finish_utf8(res);
                if (line === null) {
                    this._disconnect();
                    return;
                }
                this._receive(JSON.parse(line));
                if (!token.is_cancelled())
                    this._read(token);
            } catch (e) {
                console.error('Smooth bridge', e);
                this._disconnect();
            }
        });
    }

    _send(msg) {
        if (!this._writer || !userMode())
            return;
        if (msg.kind === 'move' && this._queue.at(-1)?.kind === 'move')
            this._queue.pop();
        this._queue.push(msg);
        if (this._queue.length > 256)
            this._disconnect();
        else if (!this._writing)
            this._flush();
    }

    _flush() {
        const token = this._cancel;
        const bytes = new TextEncoder().encode(JSON.stringify(this._queue.shift()) + '\n');
        this._writing = true;
        this._writer.write_all_async(bytes, GLib.PRIORITY_DEFAULT, token, (stream, res) => {
            if (token.is_cancelled())
                return;
            try {
                stream.write_all_finish(res);
                this._writing = false;
                if (this._queue.length)
                    this._flush();
            } catch {
                this._disconnect();
            }
        });
    }

    _receive(msg) {
        if (!userMode())
            return;
        switch (msg.type) {
        case 'ping':
            if (this._watchdog)
                GLib.Source.remove(this._watchdog);
            this._watchdog = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 20, () => {
                this._watchdog = 0;
                this._disconnect();
                return GLib.SOURCE_REMOVE;
            });
            this._send({type: 'pong'});
            break;
        case 'scene':
            this._scene(msg);
            break;
        case 'levels':
            for (const {bands, actor} of this._layers.values()) {
                if (actor.visible)
                    bands.forEach((band, i) => band.ease({
                        scale_y: 0.16 + msg.values[i] * 0.84,
                        duration: 100, mode: Clutter.AnimationMode.EASE_OUT_QUAD,
                    }));
            }
            break;
        case 'window':
            this._window(msg);
            break;
        case 'clipboard':
            this._copy(msg);
            break;
        case 'pick-color':
            this._modal(false);
            this._pickColor();
            break;
        case 'screenshot':
            this._modal(false);
            Main.screenshotUI.open().catch(e => console.error('Smooth screenshot', e));
            break;
        case 'notification':
            if (msg.action === 'dismiss')
                this._notes.get(msg.id)?.destroy();
            else if (msg.action === 'open')
                this._notes.get(msg.id)?.activate();
            break;
        case 'restore':
            this._restore();
            break;
        }
    }

    _hello() {
        this._retried = false;
        this._geometry = '';
        const conflict = !!Main.extensionManager.lookup('dash-to-panel@jderose9.github.com')?.enabled;
        const monitors = layout().monitors.map(m => {
            const work = layout().getWorkAreaForMonitor(m.index);
            return {
                x: m.x, y: m.y, w: m.width, h: m.height, scale: m.geometry_scale,
                primary: m.index === layout().primaryIndex, fullscreen: m.inFullscreen,
                conflict, top: work.y - m.y, bottom: m.y + m.height - work.y - work.height,
            };
        });
        const animations = St.Settings.get().enable_animations;
        this._send({type: 'hello', version: 1, monitors, windows: this._windows(), animations});
    }

    _scheduleWindows() {
        if (this._windowsIdle)
            return;
        this._windowsIdle = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 50, () => {
            this._windowsIdle = 0;
            const windows = this._windows();
            const key = JSON.stringify(windows);
            if (key !== this._lastWindows) {
                this._lastWindows = key;
                this._send({type: 'windows', windows});
                this._visibility();
            }
            return GLib.SOURCE_REMOVE;
        });
    }

    _windows() {
        const wins = global.display.get_tab_list(Meta.TabList.NORMAL_ALL_MRU, null)
            .filter(w => !w.is_skip_taskbar());
        for (const [w, signals] of this._wins) {
            if (!wins.includes(w)) {
                this._clear(signals);
                this._wins.delete(w);
            }
        }
        const tracker = Shell.WindowTracker.get_default();
        this._snapshot = wins.map(w => {
            if (!this._wins.has(w)) {
                const signals = [];
                this._wins.set(w, signals);
                for (const signal of ['notify::title', 'notify::minimized', 'notify::urgent',
                    'notify::demands-attention', 'position-changed', 'size-changed', 'unmanaged'])
                    this._listen(w, signal, () => this._scheduleWindows(), signals);
            }
            const r = w.get_frame_rect();
            return {
                id: w.get_stable_sequence(), pid: w.get_pid(),
                app: tracker.get_window_app(w)?.get_id() ?? w.get_wm_class() ?? 'unknown',
                title: w.get_title() ?? '', monitor: w.get_monitor(), focused: w.has_focus(),
                minimized: w.minimized, urgent: w.urgent || w.demands_attention,
                x: r.x, y: r.y, w: r.width, h: r.height,
            };
        });
        return this._snapshot;
    }

    _find(id) {
        return [...this._wins.keys()].find(w => w.get_stable_sequence() === id);
    }

    _window(msg) {
        const w = this._find(msg.id);
        if (!w)
            return;
        switch (msg.action) {
        case 'toggle':
            if (w.has_focus()) {
                w.minimize();
                return;
            }
            // fall through
        case 'focus':
            this._modal(false);
            Main.activateWindow(w);
            break;
        case 'minimize': w.minimize(); break;
        case 'close': w.delete(global.get_current_time()); break;
        case 'move':
            if (layout().monitors[msg.monitor])
                w.move_to_monitor(msg.monitor);
            if (Number.isFinite(msg.x) && Number.isFinite(msg.y) && w.allows_move())
                w.move_frame(true, Math.round(msg.x), Math.round(msg.y));
            break;
        }
    }

    _scene(scene) {
        if (!Array.isArray(scene.layers) || scene.layers.length > 512)
            throw new Error('Invalid scene');
        this._current = scene;
        if (scene.layers.length === 0) {
            this._restore();
            return;
        }
        this._subscriptions();
        const keep = new Set();
        for (const layer of scene.layers) {
            if (![layer.x, layer.y, layer.w, layer.h].every(Number.isFinite) ||
                layer.w <= 0 || layer.h <= 0 || layer.w > 16384 || layer.h > 16384)
                continue;
            keep.add(layer.id);
            let record = this._layers.get(layer.id);
            if (record && record.layer.window !== layer.window) {
                record.actor.destroy();
                this._layers.delete(layer.id);
                record = null;
            }
            if (!record) {
                const actor = new St.Widget({name: 'smooth-layer', clip_to_allocation: !!layer.window});
                actor.set_pivot_point(0.5, 0.5);
                layout().addChrome(actor, {affectsStruts: false, trackFullscreen: false});
                // St paints the CSS shadow over the widget's own content.
                // Keep our pixels above it, and clip only the inner surface.
                const surface = new Clutter.Actor({clip_to_allocation: true});
                actor.add_child(surface);
                record = {actor, surface, layer, valid: false};
                this._layers.set(layer.id, record);
            }
            const {actor} = record;
            const controls = JSON.stringify([layer.spots, layer.wave]);
            if (record.spots !== controls) {
                record.spots = controls;
                for (const child of actor.get_children()) {
                    if (child !== record.surface)
                        child.destroy();
                }
                record.bands = [];
                if (layer.wave) {
                    const wave = layer.wave;
                    const step = wave.w / 5;
                    for (let i = 0; i < 5; i++) {
                        const band = new St.Widget({x: wave.x + step * i, y: wave.y,
                            width: step * 0.66, height: wave.h, reactive: false,
                            style: 'border-radius: 3px; background-color: ' + wave.color + ';'});
                        band.set_pivot_point(0.5, 0.5);
                        band.scale_y = [0.45, 0.8, 1.0, 0.6, 0.3][i];
                        actor.add_child(band);
                        record.bands.push(band);
                    }
                }
                for (const spot of layer.spots ?? []) {
                    if (!spot.label || spot.y + spot.h <= 0 || spot.y >= layer.h)
                        continue;
                    const control = new St.Button({x: spot.x, y: spot.y, width: spot.w, height: spot.h,
                        accessible_name: [spot.label, spot.detail].filter(Boolean).join(' — '),
                        reactive: false, can_focus: false});
                    control.connect('clicked', () => {
                        const x = record.layer.x + spot.x + spot.w / 2;
                        const y = record.layer.y + spot.y + spot.h / 2;
                        for (const kind of ['down', 'up'])
                            this._send({type: 'pointer', kind, x, y, button: 1});
                    });
                    actor.add_child(control);
                }
            }
            record.layer = layer;
            actor.reactive = layer.reactive !== false;
            actor.accessible_name = layer.label ?? '';
            actor.set_size(layer.w, layer.h);
            record.surface.set_size(layer.w, layer.h);
            if (record.valid && (actor.x !== layer.x || actor.y !== layer.y))
                actor.ease({x: layer.x, y: layer.y, duration: scene.animations === false ? 0 : scene.duration ?? 160, mode: Clutter.AnimationMode.EASE_OUT_CUBIC});
            else
                actor.set_position(layer.x, layer.y);
            layout().uiGroup.set_child_below_sibling(actor, global.top_window_group);
            if (layer.blur !== record.blur) {
                record.surface.remove_effect_by_name('backdrop');
                if (layer.blur)
                    record.surface.add_effect_with_name('backdrop', new Shell.BlurEffect({mode: Shell.BlurMode.BACKGROUND, radius: 24, brightness: 1}));
                record.blur = layer.blur;
            }
            const shadow = layer.sprite || layer.window ? '' : 'box-shadow: 0 3px 12px rgba(0,0,0,0.24);';
            actor.style = `border-radius: ${layer.radius ?? 0}px; ${shadow}`;
            if (layer.window) {
                const source = this._find(layer.window)?.get_compositor_private();
                if (!record.clone && source) {
                    record.clone = new Clutter.Clone({source});
                    actor.add_child(record.clone);
                }
                if (source && record.clone) {
                    const scale = Math.min(layer.w / source.width, layer.h / source.height);
                    const w = source.width * scale;
                    const h = source.height * scale;
                    record.clone.set_size(w, h);
                    record.clone.set_position((layer.w - w) / 2, (layer.h - h) / 2);
                }
                record.valid = true;
            } else {
                // Paths live under the session's private runtime directory. Never
                // resolve an arbitrary URI, including over a network mount.
                if (typeof layer.path !== 'string' || !layer.path.startsWith(this._dir + '/') ||
                    layer.path.includes('/../') || !layer.path.endsWith('.png'))
                    throw new Error('Invalid layer path');
                if (record.path !== layer.path)
                    this._picture(record, layer);
            }
        }
        for (const [id, {actor}] of this._layers) {
            if (!keep.has(id)) {
                actor.destroy();
                this._layers.delete(id);
            }
        }
        this._visibility();
        this._apply();
    }

    _picture(record, layer) {
        const token = this._cancel;
        const stale = () => token.is_cancelled() || record.layer !== layer ||
            this._layers.get(layer.id) !== record;
        // Decoding and I/O both happen off the compositor thread.
        Gio.File.new_for_path(layer.path).read_async(GLib.PRIORITY_DEFAULT, token, (file, result) => {
            try {
                const stream = file.read_finish(result);
                GdkPixbuf.Pixbuf.new_from_stream_async(stream, token, (_, res) => {
                    stream.close_async(GLib.PRIORITY_DEFAULT, null, null);
                    if (stale())
                        return;
                    try {
                        const image = GdkPixbuf.Pixbuf.new_from_stream_finish(res);
                        const content = St.ImageContent.new_with_preferred_size(image.width, image.height);
                        const format = image.has_alpha ? Cogl.PixelFormat.RGBA_8888 : Cogl.PixelFormat.RGB_888;
                        content.set_bytes(global.stage.context.get_backend().get_cogl_context(),
                            image.read_pixel_bytes(), format, image.width, image.height, image.rowstride);
                        record.path = layer.path;
                        record.surface.content = content;
                        if (!record.valid) {
                            record.valid = true;
                            this._visibility();
                            this._apply();
                        }
                    } catch (e) {
                        console.error('Smooth image', e);
                        this._disconnect();
                    }
                });
            } catch (e) {
                if (!stale()) {
                    console.warn('Smooth layer', e);
                    this._disconnect();
                }
            }
        });
    }

    _apply() {
        if (!this._current || !this._layers.size || [...this._layers.values()].some(r => !r.valid))
            return;
        const scene = this._current;
        const conflict = Main.extensionManager.lookup('dash-to-panel@jderose9.github.com')?.enabled;
        if (conflict && scene.replace && !this._conflict)
            this._send({type: 'conflict'});
        this._conflict = conflict;
        const replace = scene.replace && !conflict;
        const full = scene.games && layout().monitors[global.display.get_current_monitor()]?.inFullscreen;
        this._keys(conflict || full ? [] : scene.shortcuts ?? []);
        this._panel(replace);
        const reserve = replace && (!scene.hide || scene.hide === 'never') ? scene.reserve : 0;
        const active = [...new Set(scene.layers.map(l => l.monitor ?? layout().primaryIndex))];
        const geometry = JSON.stringify([reserve, active, scene.edge, scene.hide]);
        if (this._geometry !== geometry) {
            this._geometry = geometry;
            this._clearGeometry();
            for (const index of active) {
                const m = layout().monitors[index];
                if (!m)
                    continue;
                const auto = scene.hide && scene.hide !== 'never';
                if (!auto && !reserve)
                    continue;
                const h = auto ? 2 : Math.min(reserve, m.height / 3);
                const y = m.y + (scene.edge === 'top' ? 0 : m.height - h);
                const strip = new St.Widget({x: m.x, y, width: m.width, height: h, reactive: !!auto});
                layout().addChrome(strip, {affectsStruts: !auto});
                if (auto) {
                    strip.connect('enter-event', () => {
                        this._revealed = index;
                        this._visibility();
                        return Clutter.EVENT_PROPAGATE;
                    });
                    this._edges.push([index, strip]);
                } else {
                    this._struts.push(strip);
                }
            }
        }
        this._visibility();
        this._modal(!!scene.keyboard && !Main.overview.visible);
        if (!this._ready) {
            this._ready = true;
            this._send({type: 'ready'});
        }
    }

    _visibility() {
        const scene = this._current;
        if (!scene)
            return;
        const hide = new Set();
        if (scene.hide && scene.hide !== 'never' && !scene.keyboard) {
            for (const {layer} of this._layers.values()) {
                const index = layer.monitor ?? layout().primaryIndex;
                if (this._revealed === index || !layer.bar)
                    continue;
                const covered = this._snapshot.some(w => !w.minimized && w.monitor === index &&
                    w.x < layer.x + layer.w && w.x + w.w > layer.x && w.y < layer.y + layer.h && w.y + w.h > layer.y);
                if (scene.hide === 'always' || covered)
                    hide.add(index);
            }
        }
        for (const [index, actor] of this._edges)
            actor.visible = hide.has(index) && !Main.overview.visible && !layout().monitors[index]?.inFullscreen;
        for (const {actor, layer, valid} of this._layers.values()) {
            const index = layer.monitor ?? layout().primaryIndex;
            const allowed = !layout().monitors[index]?.inFullscreen || scene.keyboard;
            actor.visible = valid && !Main.overview.visible && allowed && (!layer.bar || !hide.has(index));
        }
        const wave = [...this._layers.values()].some(({actor, layer}) => actor.visible && !!layer.wave);
        if (wave !== this._waveVisible) {
            this._waveVisible = wave;
            this._send({type: 'wave', visible: wave});
        }
    }

    _clearGeometry() {
        for (const strip of this._struts.splice(0))
            strip.destroy();
        for (const [, strip] of this._edges.splice(0))
            strip.destroy();
        this._revealed = null;
    }

    _panel(replace) {
        const box = layout().panelBox;
        if (replace && !this._savedPanel) {
            this._savedPanel = {visible: box.visible};
            layout().untrackChrome(box);
            box.hide();
        } else if (!replace && this._savedPanel) {
            box.visible = this._savedPanel.visible;
            layout().trackChrome(box, {affectsStruts: true, trackFullscreen: true});
            this._savedPanel = null;
        }
    }

    _modal(wanted) {
        if (wanted && !this._grab) {
            this._grab = Main.pushModal(global.stage);
        } else if (!wanted && this._grab) {
            const grab = this._grab;
            this._grab = null;
            Main.popModal(grab);
        }
    }

    _input(e) {
        if (!this._current || !userMode() || Main.overview.visible)
            return Clutter.EVENT_PROPAGATE;
        const t = Clutter.EventType;
        const type = e.type();
        if (type === t.KEY_PRESS || type === t.KEY_RELEASE) {
            const symbol = e.get_key_symbol();
            // A fast Alt+Tab can release Alt before the switcher's first frame.
            if (type === t.KEY_RELEASE && this._waitingAlt && (symbol === Clutter.KEY_Alt_L || symbol === Clutter.KEY_Alt_R)) {
                this._waitingAlt = false;
                this._send({type: 'key', key: Clutter.keyval_name(symbol), text: '', pressed: false});
                return Clutter.EVENT_PROPAGATE;
            }
            if (this._chord === symbol) {
                if (type === t.KEY_RELEASE)
                    this._chord = null;
                return Clutter.EVENT_STOP;
            }
            if (!this._grab || global.stage.get_grab_actor() !== global.stage)
                return Clutter.EVENT_PROPAGATE;
            if (type === t.KEY_PRESS && symbol === Clutter.KEY_v && modifiers(e.get_state()).ctrl) {
                const token = this._cancel;
                const grab = this._grab;
                St.Clipboard.get_default().get_text(St.ClipboardType.CLIPBOARD, (_, text) => {
                    if (grab === this._grab && !token.is_cancelled() && userMode() && text)
                        this._send({type: 'key', key: 'Paste', text: text.slice(0, 4000), pressed: true});
                });
                return Clutter.EVENT_STOP;
            }
            const key = Clutter.keyval_name(symbol);
            const unicode = e.get_key_unicode();
            let text = typeof unicode === 'string' ? unicode : unicode > 31 ? String.fromCodePoint(unicode) : '';
            if (text.codePointAt(0) < 32 || text.codePointAt(0) === 127)
                text = '';
            this._send({type: 'key', key, text, pressed: type === t.KEY_PRESS, ...modifiers(e.get_state())});
            return Clutter.EVENT_STOP;
        }
        const kind = type === t.BUTTON_PRESS || type === t.TOUCH_BEGIN ? 'down'
            : type === t.BUTTON_RELEASE || type === t.TOUCH_END ? 'up'
                : type === t.SCROLL ? 'scroll' : type === t.MOTION || type === t.TOUCH_UPDATE ? 'move' : null;
        if (!kind)
            return Clutter.EVENT_PROPAGATE;
        const [x, y] = e.get_coords();
        if (this._revealed != null) {
            const m = layout().monitors[this._revealed];
            if (!m || x < m.x || x >= m.x + m.width ||
                Math.abs(y - m.y - (this._current.edge === 'top' ? 0 : m.height)) > 80) {
                this._revealed = null;
                this._visibility();
            }
        }
        const hit = [...this._layers.values()].reverse().find(r =>
            r.layer.reactive !== false && inside(r.layer, x, y) && r.actor.visible);
        if (this._current.magnify && (hit || this._hover)) {
            for (const {actor, layer} of this._layers.values()) {
                if (!layer.sprite || !actor.visible)
                    continue;
                const distance = Math.hypot(layer.x + layer.w / 2 - x, layer.y + layer.h / 2 - y);
                const strength = hit ? Math.max(0, 1 - distance / 64) : 0;
                const scale = 1 + strength * ((kind === 'down' || this._pressed && kind !== 'up') ? -0.18 : 0.38);
                if (actor.scale_x !== scale || actor.get_transition('scale-x')) {
                    const sign = this._current.edge === 'top' ? 1 : -1;
                    actor.ease({scale_x: scale, scale_y: scale, translation_y: sign * strength * 4,
                        duration: this._current.animations === false ? 0 : 130, mode: Clutter.AnimationMode.EASE_OUT_QUAD});
                }
            }
        }
        if (!hit && !this._pressed) {
            if (kind === 'down' && this._current.keyboard)
                this._send({type: 'dismiss'});
            if (this._hover) {
                this._send({type: 'pointer', kind: 'leave', x, y});
                this._hover = false;
            }
            return Clutter.EVENT_PROPAGATE;
        }
        let delta = 0;
        if (kind === 'scroll') {
            const dir = e.get_scroll_direction();
            delta = dir === Clutter.ScrollDirection.SMOOTH ? e.get_scroll_delta()[1]
                : dir === Clutter.ScrollDirection.UP ? -1 : 1;
        }
        this._pressed = kind === 'down' || (this._pressed && kind !== 'up');
        this._hover = !!hit;
        const button = type === t.BUTTON_PRESS || type === t.BUTTON_RELEASE ? e.get_button() : 1;
        this._send({type: 'pointer', kind, x, y, button, delta, ...modifiers(e.get_state())});
        return Clutter.EVENT_STOP;
    }

    _keys(keys) {
        const signature = JSON.stringify(keys);
        if (signature === this._keySet)
            return;
        this._keySet = signature;
        const display = global.display;
        if (this._keySignals)
            this._clear(this._keySignals);
        for (const id of this._extraKeys?.keys() ?? []) {
            display.ungrab_accelerator(id);
            Main.wm.allowKeybinding(Meta.external_binding_name_for_action(id), Shell.ActionMode.NONE);
        }
        this._extraKeys = new Map();
        this._chord = null;
        this._waitingAlt = false;
        this._keySignals = [];
        if (this._overlayId && GObject.signal_handler_is_connected(display, this._overlayId))
            GObject.signal_handler_unblock(display, this._overlayId);
        this._overlayId = null;
        if (!keys.length)
            return;
        const send = (key, shift = false) => this._send({type: 'shortcut', key, shift,
            monitor: display.get_current_monitor()});
        const accelerator = (combo, key, shift) => {
            const id = display.grab_accelerator(combo, Meta.KeyBindingFlags.IGNORE_AUTOREPEAT);
            if (id === Meta.KeyBindingAction.NONE)
                return; // Already assigned by another extension or the user.
            this._extraKeys.set(id, [key, shift]);
            Main.wm.allowKeybinding(Meta.external_binding_name_for_action(id), Shell.ActionMode.NORMAL);
        };
        if (keys.includes('apps')) {
            for (let n = 1; n <= 9; n++)
                accelerator('<Super><Shift>' + n, String(n), true);
        }
        if (keys.includes('tray'))
            accelerator('<Super>b', 'tray', false);
        if (this._extraKeys.size) {
            this._listen(display, 'accelerator-activated', (_display, id) => {
                if (this._extraKeys.has(id) && userMode() && Main.actionMode === Shell.ActionMode.NORMAL)
                    send(...this._extraKeys.get(id));
            }, this._keySignals);
        }
        if (keys.includes('start')) {
            this._overlayId = GObject.signal_handler_find(display, {signalId: 'overlay-key'});
            if (this._overlayId)
                GObject.signal_handler_block(display, this._overlayId);
            this._listen(display, 'overlay-key', () => {
                if (!userMode())
                    return;
                if (Main.overview.visible)
                    Main.overview.hide();
                else if (Main.actionMode === Shell.ActionMode.NORMAL)
                    send('start');
            }, this._keySignals);
        }
        // Filter only the requested chords. Keep the shell's existing handlers,
        // their alternative accelerators and the user's GSettings untouched.
        this._listen(global.window_manager, 'filter-keybinding', (wm, binding) => {
            const pass = () => Main.wm._filterKeybinding(wm, binding);
            if (Main.actionMode !== Shell.ActionMode.NORMAL || !userMode())
                return pass();
            const event = Clutter.get_current_event();
            if (event?.type() !== Clutter.EventType.KEY_PRESS)
                return pass();
            const symbol = Clutter.keyval_to_lower(event.get_key_symbol());
            const name = binding.get_name();
            const flags = modifiers(event.get_state());
            let key;
            if (flags.alt && [Clutter.KEY_Tab, Clutter.KEY_ISO_Left_Tab].includes(symbol) && name.startsWith('switch-applications'))
                key = 'switcher';
            else if (name === 'toggle-message-tray' && symbol === Clutter.KEY_v)
                key = 'clips';
            else if (name === 'toggle-application-view' && symbol === Clutter.KEY_a)
                key = 'quick';
            else if (keys.includes('apps') && /^switch-to-application-[1-9]$/.test(name)) {
                this._chord = event.get_key_symbol();
                send(name.at(-1), false);
                return true;
            }
            if (!key || !keys.includes(key))
                return pass();
            this._chord = event.get_key_symbol();
            this._waitingAlt = key === 'switcher';
            send(key, flags.shift);
            return true;
        }, this._keySignals);
    }

    async _pickColor() {
        const token = this._cancel;
        const picker = this._picker = new PickPixel(new Shell.Screenshot());
        try {
            const color = await picker.pickAsync();
            if (color && !token.is_cancelled() && userMode()) {
                const text = '#' + [color.red, color.green, color.blue]
                    .map(c => c.toString(16).padStart(2, '0')).join('');
                this._send({type: 'picked', text});
            }
        } catch (e) {
            if (!token.is_cancelled())
                console.warn('Smooth colour picker cancelled', e);
        } finally {
            if (this._picker === picker)
                this._picker = null;
        }
    }

    _copy(msg) {
        const cb = St.Clipboard.get_default();
        const type = St.ClipboardType.CLIPBOARD;
        // Setting the owner emits owner-changed synchronously. The binary
        // already knows about this item, including whether it is a login code.
        const set = fn => {
            this._copying = true;
            try {
                fn();
            } finally {
                this._copying = false;
            }
        };
        if (typeof msg.text === 'string') {
            set(() => cb.set_text(type, msg.text));
        } else if (Array.isArray(msg.files)) {
            const uris = msg.files.filter(f => typeof f === 'string' && f.startsWith('/'))
                .map(f => Gio.File.new_for_path(f).get_uri());
            if (uris.length) {
                const bytes = new GLib.Bytes(new TextEncoder().encode(uris.join('\r\n') + '\r\n'));
                set(() => cb.set_content(type, 'text/uri-list', bytes));
            }
        } else if (typeof msg.png === 'string' && msg.png.startsWith(this._dir + '/') &&
            /^clipboard-[0-9a-f-]{36}\.png$/.test(msg.png.slice(this._dir.length + 1))) {
            const token = this._cancel;
            Gio.File.new_for_path(msg.png).load_bytes_async(token, (file, result) => {
                try {
                    const [bytes] = file.load_bytes_finish(result);
                    if (!token.is_cancelled() && userMode())
                        set(() => global.display.get_selection().set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, Meta.SelectionSourceMemory.new('image/png', bytes)));
                } catch {
                    if (!token.is_cancelled())
                        console.warn('Smooth could not load the selected image');
                } finally {
                    file.delete_async(GLib.PRIORITY_DEFAULT, null, null);
                }
            });
        }
    }

    _capture(owner) {
        const formats = owner.get_mimetypes();
        if (formats.some(m => /secret|password|sensitive|private|application\/x-kde-onlyReplaceEmpty/i.test(m)))
            return;
        const filesType = ['text/uri-list', 'x-special/gnome-copied-files'].find(m => formats.includes(m));
        const format = filesType ?? ['image/png', 'text/plain;charset=utf-8', 'text/plain', 'UTF8_STRING']
            .find(m => formats.includes(m));
        if (!format)
            return;
        const image = format === 'image/png';
        const limit = image ? 32 * 1024 * 1024 : 262144;
        const generation = this._clipSignals;
        const valid = () => generation === this._clipSignals && userMode();
        const output = Gio.MemoryOutputStream.new_resizable();
        // One byte over the limit distinguishes a complete item from a
        // truncated transfer, without allocating an entire untrusted offer.
        const token = this._readingSelection = new Gio.Cancellable();
        global.display.get_selection().transfer_async(Meta.SelectionType.SELECTION_CLIPBOARD,
            format, limit + 1, output, token, (selection, result) => {
                try {
                    selection.transfer_finish(result);
                    if (token.is_cancelled() || !valid() || !owner.is_active())
                        return;
                    output.close(null);
                    const bytes = output.steal_as_bytes();
                    if (!bytes.get_size() || bytes.get_size() > limit)
                        return;
                    if (image) {
                        const file = Gio.File.new_for_path(this._dir + '/clipboard-' + GLib.uuid_string_random() + '.png');
                        file.replace_contents_bytes_async(bytes, null, false, Gio.FileCreateFlags.PRIVATE, this._cancel, (f, res) => {
                            try {
                                f.replace_contents_finish(res);
                                if (!valid()) {
                                    f.delete_async(GLib.PRIORITY_DEFAULT, null, null);
                                } else {
                                    const shot = GLib.get_monotonic_time() - (this._shotAt ?? 0) < 1000000;
                                    this._send({type: 'clipboard', png: f.get_path(), shot});
                                }
                            } catch {
                                console.warn('Smooth could not transfer an image');
                            }
                        });
                        return;
                    }
                    const text = new TextDecoder('utf-8', {fatal: true}).decode(bytes.get_data());
                    if (filesType) {
                        const files = text.split(/\r?\n/).filter(s => s.startsWith('file:///'))
                            .map(s => Gio.File.new_for_uri(s).get_path()).filter(Boolean);
                        if (files.length)
                            this._send({type: 'clipboard', files});
                    } else {
                        this._send({type: 'clipboard', text});
                    }
                } catch {
                    // Sources can disappear, change owners or refuse a transfer.
                } finally {
                    if (this._readingSelection === token)
                        this._readingSelection = null;
                }
            });
    }

    _subscriptions() {
        const scene = this._current;
        if (scene?.clipboard && !this._clipSignals) {
            this._clipSignals = [];
            this._listen(global.display.get_selection(), 'owner-changed', (_, type, owner) => {
                if (type !== Meta.SelectionType.SELECTION_CLIPBOARD)
                    return;
                this._readingSelection?.cancel();
                if (owner && !this._copying && userMode())
                    this._capture(owner);
            }, this._clipSignals);
            this._listen(Main.screenshotUI, 'screenshot-taken', () => {
                this._shotAt = GLib.get_monotonic_time();
            }, this._clipSignals);
        } else if (!scene?.clipboard && this._clipSignals) {
            this._readingSelection?.cancel();
            this._clear(this._clipSignals);
            this._clipSignals = null;
        }
        if (scene?.notifications && !this._noteSignals) {
            this._noteSignals = [];
            const watch = (_, source) => {
                if (this._sources.has(source))
                    return;
                const signals = [];
                this._sources.set(source, signals);
                this._listen(source, 'notification-added', (s, note) => {
                    const id = ++this._nextId;
                    this._notes.set(id, note);
                    this._send({type: 'notification', id, app: s.title, title: note.title, body: note.body ?? ''});
                }, signals);
                this._listen(source, 'notification-removed', (_s, note) => {
                    for (const [id, n] of this._notes) {
                        if (n === note) {
                            this._notes.delete(id);
                            this._send({type: 'dismissed', id});
                        }
                    }
                }, signals);
            };
            this._listen(Main.messageTray, 'source-added', watch, this._noteSignals);
            this._listen(Main.messageTray, 'source-removed', (_, src) => {
                this._clear(this._sources.get(src) ?? []);
                this._sources.delete(src);
            }, this._noteSignals);
            for (const source of Main.messageTray.getSources())
                watch(null, source);
        } else if (!scene?.notifications && this._noteSignals) {
            this._clear(this._noteSignals);
            this._noteSignals = null;
            for (const signals of this._sources.values())
                this._clear(signals);
            this._sources.clear();
            this._notes.clear();
        }
    }

    _restore() {
        this._waveVisible = false;
        this._picker?._grabHelper.ungrab();
        this._current = null;
        this._ready = this._pressed = this._hover = false;
        this._geometry = this._lastWindows = '';
        this._modal(false);
        this._panel(false);
        this._clearGeometry();
        this._keys([]);
        this._subscriptions();
        for (const {actor} of this._layers.values())
            actor.destroy();
        this._layers.clear();
    }
}
