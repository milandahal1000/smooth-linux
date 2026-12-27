import GdkPixbuf from 'gi://GdkPixbuf';
import Gio from 'gi://Gio';
import Meta from 'gi://Meta';
import GLib from 'gi://GLib';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

async function waitFor(predicate, message) {
    for (let i = 0; i < 50; i++) {
        await Scripting.sleep(100);
        if (predicate())
            return;
    }
    throw new Error(message);
}

export async function run() {
    Main.overview.hide();
    const ext = () => Main.extensionManager.lookup('smooth@smooth-linux.local')?.stateObj;
    const pill = () => ext()?._layers?.get('0-Pill');
    await waitFor(() => ext()?._ready && !Main.overview.visible && pill()?.actor.visible && pill().surface.content, 'No pill');
    // Headless GNOME can post a screen lock warning in place of Home.
    // Operate on the actual target, including when another toast arrives.
    await waitFor(() => {
        const layer = pill()?.layer;
        if (!layer?.bar)
            return layer?.h > 100 && ext()._grab;
        const button = layer.spots.find(s => ['Home', 'Dismiss'].includes(s.label));
        if (button) {
            const x = layer.x + button.x + button.w / 2;
            const y = layer.y + button.y + button.h / 2;
            for (const kind of ['down', 'up'])
                ext()._send({type: 'pointer', kind, x, y, button: 1});
        }
        return false;
    }, 'Home did not open');
    ext()._send({type: 'key', key: 'Escape', pressed: true});
    await waitFor(() => pill()?.layer.h < 100 && !ext()._grab, 'Escape did not dismiss Home');
    const start = ext()._layers.get('0-Apps').layer;
    for (const kind of ['down', 'up'])
        ext()._send({type: 'pointer', kind, x: start.x + 22, y: start.y + 18, button: 1});
    await waitFor(() => pill()?.layer.label === 'Start', 'Start did not open');
    for (const text of '7*8')
        ext()._send({type: 'key', key: text, text, pressed: true});
    await waitFor(() => pill()?.layer.spots.some(s => s.label.includes('56')), 'Calculator result missing');
    ext()._send({type: 'dismiss'});
    await waitFor(() => !ext()._grab, 'Start did not dismiss');
    if (!Main.layoutManager.panelBox.visible)
        throw new Error('Preview took over the panel');
    await clipboard(ext(), pill);
    console.log('SMOOTH_OK preview, home, escape, start, calculator, clipboard, screenshot, annotation, unchanged GNOME panel');
}

// The wrapper supplies a disposable HOME, session bus and Wayland compositor.
async function clipboard(ext, pill) {
    const cb = St.Clipboard.get_default();
    const type = St.ClipboardType.CLIPBOARD;
    const marker = 'Smooth isolated clipboard test';
    const bytes = text => new GLib.Bytes(new TextEncoder().encode(text));
    const key = (name, ctrl = false) => ext._send({type: 'key', key: name, ctrl, pressed: true});
    const click = (x, y) => {
        for (const kind of ['down', 'up'])
            ext._send({type: 'pointer', kind, button: 1, x, y});
    };
    const contains = label => pill()?.layer.spots?.some(s => s.label.includes(label));
    cb.set_text(type, marker);
    await Scripting.sleep(150);
    ext._send({type: 'shortcut', key: 'clips'});
    await waitFor(() => contains(marker), 'Text did not reach clipboard history');
    key('p', true);
    await waitFor(() => contains('Unpin'), 'Clipboard item was not pinned');
    cb.set_content(type, 'text/uri-list', bytes('file:///tmp/smooth%20test.txt\r\n'));
    await waitFor(() => contains('smooth test.txt'), 'File URI missing');
    key('Escape');
    await waitFor(() => !ext._grab, 'Clipboard did not close');

    const image = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, true, 8, 64, 48);
    image.fill(0x4f88ffff);
    const [, png] = image.save_to_bufferv('png', [], []);
    cb.set_content(type, 'image/png', new GLib.Bytes(png));
    ext._shotAt = GLib.get_monotonic_time();
    await waitFor(() => contains('Screenshot'), 'No screenshot offer');
    const bar = pill().layer;
    click(bar.x + bar.w / 2, bar.y + bar.h / 2);
    await waitFor(() => contains('Draw on it'), 'Screenshot preview missing');
    const shot = pill().layer;
    click(shot.x + shot.w / 2, shot.y + shot.h / 3);
    const editor = () => ext._layers.get('markup');
    await waitFor(() => editor()?.valid, 'Annotation editor missing');
    const {x, y, w, h} = editor().layer;
    for (const [kind, delta] of [['down', -30], ['move', 0], ['up', 30]])
        ext._send({type: 'pointer', kind, x: x + w / 2 + delta, y: y + h / 3, button: 1});
    key('Return');
    await waitFor(() => !editor(), 'Drawing did not finish');
    await Scripting.sleep(250);
    const output = Gio.MemoryOutputStream.new_resizable();
    const copied = await new Promise(resolve => {
        global.display.get_selection().transfer_async(Meta.SelectionType.SELECTION_CLIPBOARD,
            'image/png', 1024, output, null, (selection, res) => {
                selection.transfer_finish(res);
                output.close(null);
                resolve(output.steal_as_bytes());
            });
    });
    if (!copied || copied.equal(new GLib.Bytes(png)))
        throw new Error('Edited screenshot was not copied');
}
