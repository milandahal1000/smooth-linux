// Run only through smoke.sh in the disposable GNOME Shell.
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';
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
    if (!executable || !GLib.getenv('SMOOTH_HOME')?.startsWith('/tmp/'))
        throw new Error('Use smoke.sh in an isolated session');
    const run = (...options) => Gio.Subprocess.new([executable, ...options], Gio.SubprocessFlags.NONE);
    const child = run();
    await waitFor(ready, 'Panel replacement failed');
    if (!ext()._keySignals.length)
        throw new Error('Shortcut handlers missing');
    const keyboard = global.stage.context.get_backend().get_default_seat()
        .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    const send = (key, pressed) => keyboard.notify_keyval(GLib.get_monotonic_time(),
        key, pressed ? Clutter.KeyState.PRESSED : Clutter.KeyState.RELEASED);
    const tap = key => {send(key, true); send(key, false);};
    tap(Clutter.KEY_Super_L);
    await waitFor(() => ext()._grab && ext()._layers.get('0-Pill')?.layer.label === 'Start', 'Super did not open Start');
    tap(Clutter.KEY_Escape);
    await waitFor(() => !ext()._grab, 'Escape key did not close Start');
    send(Clutter.KEY_Super_L, true);
    tap(Clutter.KEY_a);
    send(Clutter.KEY_Super_L, false);
    await waitFor(() => ext()._grab, 'Quick settings did not receive keyboard focus');
    child.force_exit();
    await waitFor(restored, 'SIGKILL did not restore panel, shortcuts and keyboard focus');
    await Scripting.sleep(650);
    const second = run();
    await waitFor(ready, 'Failed to reconnect after crash');
    run('--restore');
    await waitFor(restored, 'Emergency restore failed');
    await new Promise(resolve => second.wait_async(null, resolve));
    console.log('SMOOTH_OK panel, shortcuts, settings, SIGKILL, restart and --restore');
}
