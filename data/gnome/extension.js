import Gio from 'gi://Gio';
import St from 'gi://St';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';

const APP = 'io.github.rhinoceraptor.Iris';

// Wayland leaves toplevel placement to the compositor. Let GTK render the
// controls and keep camera frames inside Iris, even when the panel is open.
export default class IrisPanel extends Extension {
    enable() {
        this._indicator = new PanelMenu.Button(0, 'Iris', true);
        const button = new St.Button({
            accessible_name: 'Iris camera controls',
            can_focus: true,
            child: new St.Icon({
                gicon: new Gio.FileIcon({file: this.dir.get_child('iris.svg')}),
                icon_size: 22,
            }),
        });
        button.connect('clicked', () => {
            this._actions?.activate_action('compact', null);
        });
        this._indicator.add_child(button);
        Main.panel.addToStatusArea(this.uuid, this._indicator);
        this._indicator.hide();

        this._watch = Gio.bus_watch_name(Gio.BusType.SESSION, APP,
            Gio.BusNameWatcherFlags.NONE, (bus, name, owner) => {
                this._actions = Gio.DBusActionGroup.get(bus, owner,
                    '/io/github/rhinoceraptor/Iris');
                this._actions.list_actions();
                this._indicator.show();
            }, () => {
                this._actions = null;
                this._indicator.hide();
            });
        this._map = global.window_manager.connect('map', (_wm, actor) => {
            const win = actor.meta_window;
            if (win?.get_gtk_application_id() !== APP ||
                win.get_title() !== 'Iris Quick Controls')
                return;

            const [left, top] = this._indicator.get_transformed_position();
            const [width, height] = this._indicator.get_transformed_size();
            const monitor = Main.layoutManager.primaryMonitor;
            const area = Main.layoutManager.getWorkAreaForMonitor(monitor.index);
            const rect = win.get_frame_rect();
            const x = Math.max(area.x, Math.min(left + width / 2 - rect.width / 2,
                area.x + area.width - rect.width - 6));
            const y = Math.max(area.y, top + height);
            win.move_frame(true, Math.round(x), Math.round(y));
            win.activate(global.get_current_time());
        });
        // Tell Iris to suppress its fallback StatusNotifierItem.
        this._owner = Gio.bus_own_name(Gio.BusType.SESSION, APP + '.Panel',
            Gio.BusNameOwnerFlags.NONE, null, null, null);
    }

    disable() {
        Gio.bus_unown_name(this._owner);
        Gio.bus_unwatch_name(this._watch);
        global.window_manager.disconnect(this._map);
        this._indicator.destroy();
        this._indicator = null;
        this._actions = null;
    }
}
