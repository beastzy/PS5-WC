import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as ModalDialog from 'resource:///org/gnome/shell/ui/modalDialog.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';

const HELPER = '/usr/libexec/ps5-wc-login-manager-beta';
const SOCKET = '/run/ps5-wc-login-manager-gdm.sock';
const PANEL_STYLE = 'background-gradient-direction: vertical; ' +
    'background-gradient-start: #373839; background-gradient-end: #14191e;';

export default class LoginManagerSwitch extends Extension {
    enable() {
        if (!Main.sessionMode.isGreeter || !GLib.file_test(SOCKET, GLib.FileTest.EXISTS))
            return;

        this._button = new PanelMenu.Button(0, 'Change Login Manager');
        this._button.add_child(new St.Icon({
            icon_name: 'system-switch-user-symbolic',
            style_class: 'system-status-icon',
        }));
        this._button.menu.box.set_style(PANEL_STYLE);
        for (const manager of ['GDM', 'SDDM'])
            this._button.menu.addAction(manager, () => this._confirm(manager));
        Main.panel.addToStatusArea('ps5-wc-login-manager', this._button);
    }

    disable() {
        this._pending?.cancel();
        this._pending = null;
        this._dialog?.destroy();
        this._dialog = null;
        this._button?.destroy();
        this._button = null;
    }

    _message(title, description, buttons) {
        this._dialog?.destroy();
        this._dialog = new ModalDialog.ModalDialog();
        this._dialog.dialogLayout.set_style(PANEL_STYLE);
        this._dialog.contentLayout.add_child(new St.Label({text: title}));
        this._dialog.contentLayout.add_child(new St.Label({text: description}));
        this._dialog.setButtons(buttons);
        this._dialog.open();
    }

    _confirm(manager) {
        if (this._pending)
            return;
        this._message(
            `Switch to ${manager}?`,
            'Restart to open the selected login manager.',
            [
                {label: 'Cancel', action: () => this._dialog.close()},
                {label: 'Switch and Restart', action: () => this._switch(manager)},
            ]);
    }

    _switch(manager) {
        this._dialog.close();
        const pending = new Gio.Cancellable();
        this._pending = pending;
        try {
            const process = Gio.Subprocess.new([HELPER, 'request', manager], Gio.SubprocessFlags.STDERR_PIPE);
            process.communicate_utf8_async(null, pending, (proc, result) => {
                if (pending.is_cancelled())
                    return;
                try {
                    proc.communicate_utf8_finish(result);
                    if (!proc.get_successful())
                        throw new Error('The greeter switch service did not accept the request.');
                } catch (error) {
                    this._failed(error);
                    return;
                }
                this._restart(pending);
            });
        } catch (error) {
            this._failed(error);
        }
    }

    _restart(pending) {
        Gio.DBus.system.call(
            'org.freedesktop.login1', '/org/freedesktop/login1', 'org.freedesktop.login1.Manager',
            'Reboot', new GLib.Variant('(b)', [false]), null, Gio.DBusCallFlags.NONE, 5000, pending,
            (bus, result) => {
                if (pending.is_cancelled())
                    return;
                this._pending = null;
                try {
                    bus.call_finish(result);
                } catch (error) {
                    logError(error);
                    this._message('Login manager changed', 'Restart from the power menu to use it.',
                        [{label: 'OK', action: () => this._dialog.close()}]);
                }
            });
    }

    _failed(error) {
        this._pending = null;
        logError(error);
        this._message('Could not change the login manager', 'The current login manager is still selected.',
            [{label: 'OK', action: () => this._dialog.close()}]);
    }
}
