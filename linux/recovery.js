// Run only through smoke.sh in the disposable GNOME Shell.
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';
import Shell from 'gi://Shell';
import St from 'gi://St';
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

async function waitFor(predicate, message) {
    for (let i = 0; i < 70; i++) {
        await Scripting.sleep(100);
        if (predicate())
            return;
    }
    throw new Error(message);
}

export async function run() {
    Main.overview.hide();
    const ext = () => Main.extensionManager.lookup('smooth@smooth-linux.local')?.stateObj;
    const box = Main.layoutManager.panelBox;
    const ready = () => ext()?._savedPanel && !box.visible && ext()._struts.length;
    const restored = () => box.visible && !ext()?._savedPanel && !ext()?._struts.length &&
        !ext()?._layers.size && !ext()?._grab && !ext()?._keySignals.length;
    const executable = GLib.getenv('SMOOTH_TEST_BINARY');
    const profile = GLib.getenv('SMOOTH_HOME');
    if (!executable || !profile?.startsWith('/tmp/smooth-gnome-') || profile !== GLib.get_user_runtime_dir() + '/data')
        throw new Error('Use smoke.sh in an isolated session');
    const run = (...options) => Gio.Subprocess.new([executable, ...options], Gio.SubprocessFlags.NONE);
    const capture = async name => {
        if (GLib.getenv('SMOOTH_CAPTURE') !== '1')
            return;
        // Icons decode asynchronously, independently of the keyboard grab.
        await Scripting.sleep(name === 'start' ? 3200 : 900);
        const file = Gio.File.new_for_path(GLib.get_user_runtime_dir() + '/' + name + '.png');
        const stream = file.create(Gio.FileCreateFlags.PRIVATE, null);
        try {
            await new Shell.Screenshot().screenshot(false, stream);
        } finally {
            stream.close(null);
        }
    };
    const child = run();
    await waitFor(ready, 'Panel replacement failed');
    if (!ext()._keySignals.length)
        throw new Error('Shortcut handlers missing');
    // Supply only the conflict signal, without installing or enabling another
    // extension. Smooth must yield both the panel and the keyboard together.
    const manager = Main.extensionManager;
    const lookup = manager.lookup;
    try {
        manager.lookup = uuid => uuid === 'dash-to-panel@jderose9.github.com'
            ? {enabled: true}
            : lookup.call(manager, uuid);
        ext()._hello();
        await waitFor(() => box.visible && !ext()._struts.length && !ext()._keySignals.length && ext()._layers.size,
            'Panel conflict was ignored');
    } finally {
        manager.lookup = lookup;
    }
    ext()._hello();
    await waitFor(ready, 'Did not resume after panel conflict');
    const keyboard = global.stage.context.get_backend().get_default_seat()
        .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    const send = (key, pressed) => keyboard.notify_keyval(GLib.get_monotonic_time(),
        key, pressed ? Clutter.KeyState.PRESSED : Clutter.KeyState.RELEASED);
    const tap = key => {send(key, true); send(key, false);};
    if (GLib.getenv('SMOOTH_CAPTURE') === '1')
        await Scripting.sleep(5500); // Let headless GNOME finish its startup banners.
    tap(Clutter.KEY_Super_L);
    await waitFor(() => ext()._grab && ext()._layers.get('0-Pill')?.layer.label === 'Start', 'Super did not open Start');
    await capture('start');
    St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, '23*7');
    send(Clutter.KEY_Control_L, true);
    tap(Clutter.KEY_v);
    send(Clutter.KEY_Control_L, false);
    await waitFor(() => ext()._layers.get('0-Pill')?.layer.spots.some(s => s.label.includes('161')),
        'Ctrl+V did not paste into Start');
    tap(Clutter.KEY_Escape);
    await waitFor(() => !ext()._grab, 'Escape key did not close Start');
    send(Clutter.KEY_Super_L, true);
    tap(Clutter.KEY_a);
    send(Clutter.KEY_Super_L, false);
    await waitFor(() => ext()._grab, 'Quick settings did not receive keyboard focus');
    await capture('quick');
    child.force_exit();
    await waitFor(restored, 'SIGKILL did not restore panel, shortcuts and keyboard focus');
    await Scripting.sleep(650);
    GLib.file_set_contents(profile + '/config.toml',
        '[feeds]\nclipboard = false\n[home]\nnotifications = false\n[alerts]\nin_pill = false\ncodes = false\n');
    const second = run();
    await waitFor(ready, 'Failed to reconnect after crash');
    if (ext()._clipSignals || ext()._noteSignals)
        throw new Error('Disabled clipboard or notification handling is still connected');
    run('--restore');
    await waitFor(restored, 'Emergency restore failed');
    await new Promise(resolve => second.wait_async(null, resolve));
    console.log('SMOOTH_OK panel, simulated conflict, shortcuts, paste, settings, SIGKILL, restart, privacy and --restore');
}
