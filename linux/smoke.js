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
    await waitFor(() => pill()?.actor.visible && pill().actor.content, 'No pill');
    const {x, y, w, h} = pill().layer;
    for (const kind of ['down', 'up'])
        ext()._send({type: 'pointer', kind, x: x + w / 2, y: y + h / 2, button: 1});
    await waitFor(() => pill()?.layer.h > 100 && ext()._grab, 'Home did not open');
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
    console.log('SMOOTH_OK preview, home, escape, start, calculator, unchanged GNOME panel');
}
