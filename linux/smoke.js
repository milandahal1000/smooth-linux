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
    if (!Main.layoutManager.panelBox.visible)
        throw new Error('Preview took over the panel');
    console.log('SMOOTH_OK preview, home, escape, unchanged GNOME panel');
}
