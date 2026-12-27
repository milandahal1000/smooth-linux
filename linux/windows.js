// Run only in the headless GNOME Shell created by windows.sh.
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';
import Clutter from 'gi://Clutter';
import GLib from 'gi://GLib';

async function waitFor(predicate, message) {
    for (let i = 0; i < 50; i++) {
        await Scripting.sleep(100);
        if (predicate())
            return;
    }
    throw new Error(message);
}

export async function run() {
    if (!GLib.getenv('SMOOTH_HOME')?.startsWith('/tmp/smooth-windows-'))
        throw new Error('Run via windows.sh in an isolated session');
    Main.overview.hide();
    const ext = () => Main.extensionManager.lookup('smooth@smooth-linux.local')?.stateObj;
    await waitFor(() => ext()?._ready && !Main.overview.visible, 'Smooth did not appear');
    for (const width of [400, 520])
        await Scripting.createTestWindow({width, height: 300});
    await Scripting.waitTestWindows();
    await waitFor(() => ext()._snapshot.length === 2 && global.display.focus_window, 'Expected two application windows');
    const keyboard = global.stage.context.get_backend().get_default_seat()
        .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    const send = (key, pressed) => keyboard.notify_keyval(GLib.get_monotonic_time(),
        key, pressed ? Clutter.KeyState.PRESSED : Clutter.KeyState.RELEASED);
    const tap = key => { send(key, true); send(key, false); };
    const clones = () => [...ext()._layers.values()].filter(r => r.clone?.source && r.actor.visible);
    const focus = () => global.display.focus_window?.get_stable_sequence();
    const first = focus();
    const second = ext()._snapshot.find(w => w.id !== first).id;
    // A preview can be reached across a short gap without taking focus.
    const apps = () => ext()._layers.get('0-Apps')?.layer;
    const running = () => apps()?.spots.find(s => /, \d+ windows?$/.test(s.label));
    try {
        await waitFor(running, 'No running application on the bar');
    } catch (error) {
        console.error('App labels', JSON.stringify(apps()?.spots.map(s => s.label)));
        throw error;
    }
    const app = running();
    const motion = (kind, x, y) => ext()._send({type: 'pointer', kind, x, y});
    motion('move', apps().x + app.x + app.w / 2, apps().y + app.y + app.h / 2);
    await waitFor(() => clones().length > 0, 'Hover did not show a live preview');
    const panel = ext()._layers.get('0-panel').layer;
    motion('leave', panel.x + panel.w / 2, panel.y + panel.h + 1);
    motion('move', panel.x + panel.w / 2, panel.y + 3);
    await Scripting.sleep(700);
    if (ext()._grab || focus() !== first || clones().length === 0)
        throw new Error('Hover stole input or closed over the preview');
    motion('leave', 0, 0);
    await waitFor(() => clones().length === 0, 'Preview remained after leaving');
    send(Clutter.KEY_Alt_L, true);
    tap(Clutter.KEY_Tab);
    await waitFor(() => ext()._grab && clones().length === 2, 'Alt+Tab did not display live previews');
    send(Clutter.KEY_Alt_L, false);
    await waitFor(() => !ext()._grab && focus() === second, 'Alt release did not activate the other window');
    send(Clutter.KEY_Alt_L, true);
    tap(Clutter.KEY_Tab);
    await waitFor(() => ext()._grab && clones().length === 2, 'Could not reopen switcher');
    tap(Clutter.KEY_z);
    tap(Clutter.KEY_z);
    await waitFor(() => ext()._grab && clones().length === 0, 'Switcher did not filter while Alt held');
    tap(Clutter.KEY_BackSpace);
    tap(Clutter.KEY_BackSpace);
    await waitFor(() => clones().length === 2, 'Backspace did not restore previews');
    tap(Clutter.KEY_Escape);
    send(Clutter.KEY_Alt_L, false);
    await waitFor(() => !ext()._grab && focus() === second, 'Escape did not preserve focus');
    await Scripting.destroyTestWindows();
    await waitFor(() => ext()._snapshot.length === 0, 'Unmanaged windows were retained');
    console.log('SMOOTH_OK real Wayland windows, hover focus, Alt+Tab, live previews, activation, filtering, Escape');
}
