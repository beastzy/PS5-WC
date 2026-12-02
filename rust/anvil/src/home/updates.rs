//! Check and install updates outside the compositor event loop.
mod installer;
mod password;
use std::{process::Command, thread, time::Duration};

use cairo::Context;

use super::{
    channel,
    native::{label, Align},
    rounded,
    visual::Rect,
    AnvilState, Backend, Event, Home, HomeAction, Keysym, Layout, Overlay, Page, DESIGN_WIDTH,
};

pub(super) fn install<B: Backend + 'static>(state: &mut AnvilState<B>) {
    let root = &state.home.root;
    if std::env::var("CONSOLE_DE_WAYLAND_MODE").as_deref() != Ok("native")
        || !root.join("state/update-source.json").is_file()
    {
        return;
    }
    let helper = root.join("bin/ps5-wc-updates");
    let (send, receive) = channel::<String>();
    if state
        .handle
        .insert_source(receive, |event, _, state| {
            if let Event::Msg(message) = event {
                state.home.record_notification(&message);
            }
        })
        .is_err()
    {
        return;
    }
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(30));
        let mut last_notice = String::new();
        loop {
            let result = Command::new(&helper).args(["check", "--quiet"]).output();
            let success = result.as_ref().is_ok_and(|out| out.status.success());
            if let Ok(out) = result {
                if success {
                    let message = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                    if !message.is_empty() && message != last_notice && send.send(message.clone()).is_err() {
                        break;
                    }
                    last_notice = message;
                }
            }
            // Retry a transient network failure without polling on the frame path.
            thread::sleep(Duration::from_secs(if success { 6 * 3600 } else { 15 * 60 }));
        }
    });
}

const LOGIN_MANAGER_HELPER: &str = "/usr/libexec/ps5-wc-login-manager-beta";

pub(super) enum Operation {
    Update(String),
    LoginManager(&'static str),
}

pub(super) fn open_login_manager<B: Backend + 'static>(state: &mut AnvilState<B>) {
    let Ok(requested) = std::env::var("PS5_WC_LOGIN_MANAGER") else {
        return;
    };
    let result = Command::new(LOGIN_MANAGER_HELPER).arg("current").output();
    let current = result.ok().filter(|output| output.status.success()).and_then(|output| {
        match output.stdout.as_slice() {
            b"GDM\n" => Some("GDM"),
            b"SDDM\n" => Some("SDDM"),
            _ => None,
        }
    });
    let dialog = match (requested.as_str(), current) {
        ("GDM", Some("GDM")) | ("SDDM", Some("SDDM")) =>
            Dialog::Failed("This login manager is already selected for the next boot."),
        ("GDM" | "next", Some("SDDM")) => Dialog::Switch { manager: "GDM", confirm: false },
        ("SDDM" | "next", Some("GDM")) => Dialog::Switch { manager: "SDDM", confirm: false },
        _ => Dialog::Failed("Switching requires GDM and SDDM and a standard systemd setup."),
    };
    let home = &mut state.home;
    home.intro.done = true;
    home.intro.notices = true;
    home.page = Page::Settings;
    home.category = 1;
    home.update_dialog = Some(dialog);
    home.changed();
}

#[derive(Debug)]
pub(super) enum Dialog {
    Checking(u64),
    Current,
    Available {
        revision: String,
        install: bool,
    },
    Switch {
        manager: &'static str,
        confirm: bool,
    },
    Running {
        progress: u8,
        switching: bool,
        password: Option<password::Password>,
    },
    Installed {
        reboot: bool,
        switching: bool,
    },
    Failed(&'static str),
}

pub(crate) fn check<B: Backend + 'static>(state: &mut AnvilState<B>) {
    let Some(Dialog::Checking(request)) = state.home.update_dialog else {
        return;
    };
    let root = &state.home.root;
    if !root.join("state/update-source.json").is_file() {
        state.home.update_dialog = Some(Dialog::Failed("No update branch is configured."));
        state.home.changed();
        return;
    }

    let helper = root.join("bin/ps5-wc-updates");
    let (send, receive) = channel();
    if state
        .handle
        .insert_source(receive, move |event, _, state| {
            if let Event::Msg(result) = event {
                if !matches!(state.home.update_dialog, Some(Dialog::Checking(id)) if id == request) {
                    return;
                }
                state.home.update_dialog = Some(result);
                state.home.changed();
            }
        })
        .is_err()
    {
        state.home.update_dialog = Some(Dialog::Failed("Could not start the update check."));
        state.home.changed();
        return;
    }

    thread::spawn(move || {
        let result = Command::new(helper).args(["check", "--revision-only"]).output();
        let dialog = match result {
            Ok(output) if output.status.success() => {
                let revision = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                if revision.is_empty() {
                    Dialog::Current
                } else if matches!(revision.len(), 40 | 64) && revision.bytes().all(|c| c.is_ascii_hexdigit())
                {
                    Dialog::Available {
                        revision,
                        install: false,
                    }
                } else {
                    Dialog::Failed("The update server returned an invalid response.")
                }
            }
            _ => Dialog::Failed("Could not check for updates. Try again."),
        };
        let _ = send.send(dialog);
    });
}

pub(crate) fn apply<B: Backend + 'static>(state: &mut AnvilState<B>, revision: String) {
    run(state, Operation::Update(revision));
}

pub(crate) fn switch<B: Backend + 'static>(state: &mut AnvilState<B>, manager: &'static str) {
    run(state, Operation::LoginManager(manager));
}

fn run<B: Backend + 'static>(state: &mut AnvilState<B>, operation: Operation) {
    let switching = matches!(operation, Operation::LoginManager(_));
    let (send, receive) = channel();
    if state
        .handle
        .insert_source(receive, move |event, _, state| {
            let Event::Msg(message) = event else { return };
            let Some(Dialog::Running { progress, password, .. }) = &mut state.home.update_dialog else {
                return;
            };
            match message {
                installer::Event::Progress(value) => *progress = (*progress).max(value),
                installer::Event::Password(connection, canceled) => {
                    *password = Some(password::Password::new(connection, canceled));
                }
                installer::Event::Finished(true, _) => {
                    state.home.update_dialog = Some(Dialog::Installed { reboot: false, switching });
                }
                installer::Event::Finished(false, true) => {
                    state.home.update_dialog = Some(Dialog::Failed(if switching { "Switch canceled." } else { "Update canceled." }));
                }
                installer::Event::Finished(false, false) => {
                    state.home.update_dialog = Some(Dialog::Failed(if switching {
                        "Could not switch. See state/login-manager.log."
                    } else {
                        "Update failed. See state/update.log."
                    }));
                }
            }
            state.home.changed();
        })
        .is_err()
    {
        state.home.update_dialog = Some(Dialog::Failed("Could not start the updater."));
        state.home.changed();
        return;
    }
    installer::run(state.home.root.clone(), operation, send);
}

fn buttons(layout: Layout, dialog: &Dialog) -> Vec<(Rect, &'static str)> {
    let center = DESIGN_WIDTH / 2.0;
    let y = layout.height / 2.0 + layout.y(52.);
    let w = 252.;
    let h = layout.y(80.);
    if matches!(dialog, Dialog::Running { .. }) {
        return Vec::new();
    }
    let pair = match dialog {
        Dialog::Available { .. } => Some(("Cancel", "Update")),
        Dialog::Switch { .. } => Some(("Cancel", "Switch")),
        Dialog::Installed { .. } => Some(("No", "Reboot")),
        _ => None,
    };
    if let Some((left, right)) = pair {
        vec![
            (Rect(center - w - 12., y, w, h), left),
            (Rect(center + 12., y, w, h), right),
        ]
    } else {
        let label = if matches!(dialog, Dialog::Checking(_)) {
            "Cancel"
        } else {
            "OK"
        };
        vec![(Rect(center - w / 2., y, w, h), label)]
    }
}

impl Home {
    pub(super) fn update_dialog_visible(&self) -> bool {
        self.page == Page::Settings && self.overlay == Overlay::None && self.update_dialog.is_some()
    }

    pub(super) fn press_update_password(&mut self, sym: Keysym, controller: bool) -> Option<HomeAction> {
        if !self.update_dialog_visible() {
            return None;
        }
        let Some(Dialog::Running {
            password: Some(password),
            ..
        }) = &mut self.update_dialog
        else {
            return None;
        };
        let action = password.press(
            sym,
            controller,
            Layout {
                height: self.view_height,
            },
        );
        self.password_action(action);
        Some(HomeAction::None)
    }

    fn password_action(&mut self, action: password::Action) {
        if let Some(Dialog::Running { password, .. }) = &mut self.update_dialog {
            match action {
                password::Action::Cancel | password::Action::Unlock => {
                    if let Some(prompt) = password.take() {
                        prompt.finish(matches!(action, password::Action::Cancel));
                    }
                }
                password::Action::Edit => {}
                password::Action::Ignore => return,
            }
            self.changed();
        }
    }

    pub(super) fn press_update(&mut self, sym: Keysym) -> HomeAction {
        if let Some(action) = self.press_update_password(sym, false) {
            return action;
        }
        if matches!(self.update_dialog, Some(Dialog::Running { .. })) {
            return HomeAction::None;
        }
        match sym {
            Keysym::Escape => self.dismiss_update(false),
            Keysym::Return | Keysym::KP_Enter | Keysym::space => {
                let confirmed = matches!(
                    self.update_dialog,
                    Some(Dialog::Available { install: true, .. } | Dialog::Switch { confirm: true, .. } | Dialog::Installed { reboot: true, .. })
                );
                self.dismiss_update(confirmed)
            }
            Keysym::Left | Keysym::Right => {
                if let Some(Dialog::Available { install, .. } | Dialog::Switch { confirm: install, .. } | Dialog::Installed { reboot: install, .. }) =
                    &mut self.update_dialog
                {
                    *install = sym == Keysym::Right;
                    self.changed();
                }
                HomeAction::None
            }
            _ => HomeAction::None,
        }
    }

    pub(super) fn click_update(&mut self, x: f64, y: f64) -> HomeAction {
        let layout = Layout {
            height: self.view_height,
        };
        let (x, y) = (x * DESIGN_WIDTH, y * layout.height);
        if let Some(Dialog::Running {
            password: Some(password),
            ..
        }) = &mut self.update_dialog
        {
            let action = password.click(layout, x, y);
            self.password_action(action);
            return HomeAction::None;
        }
        let Some(dialog) = &self.update_dialog else {
            return HomeAction::None;
        };
        let selected = buttons(layout, dialog)
            .iter()
            .position(|(rect, _)| rect.contains(x, y));
        match selected {
            Some(index) => self.dismiss_update(index == 1),
            None => HomeAction::None,
        }
    }

    fn dismiss_update(&mut self, confirm: bool) -> HomeAction {
        let dialog = self.update_dialog.take();
        self.changed();
        match dialog.filter(|_| confirm) {
            Some(Dialog::Available { revision, .. }) => {
                self.update_dialog = Some(Dialog::Running {
                    progress: 0,
                    password: None,
                    switching: false,
                });
                HomeAction::InstallUpdate(revision)
            }
            Some(Dialog::Switch { manager, .. }) => {
                self.update_dialog = Some(Dialog::Running {
                    progress: 0,
                    password: None,
                    switching: true,
                });
                HomeAction::SwitchLoginManager(manager)
            }
            Some(Dialog::Installed { .. }) => HomeAction::run("systemctl", &["reboot"]),
            _ => HomeAction::None,
        }
    }

    pub(super) fn paint_update_dialog(&self, cr: &Context, layout: Layout) -> Result<(), cairo::Error> {
        let Some(dialog) = &self.update_dialog else {
            return Ok(());
        };
        let center = DESIGN_WIDTH / 2.;
        let mid = layout.height / 2.;
        let (title, subtitle) = match dialog {
            Dialog::Checking(_) => ("Checking for updates…", None),
            Dialog::Current => ("Your system is up to date", None),
            Dialog::Available { .. } => ("Update available", Some("Do you want to install the update?")),
            Dialog::Switch { manager, .. } => (
                if *manager == "GDM" { "Switch to GDM?" } else { "Switch to SDDM?" },
                Some("The new login manager starts on the next reboot."),
            ),
            Dialog::Running { switching: true, .. } => ("Switching login manager…", None),
            Dialog::Running { progress, .. } => {
                let status = match progress {
                    0..=21 => "Checking the installed branch",
                    22..=41 => "Downloading the update",
                    42..=64 => "Installing dependencies",
                    65..=89 => "Building PS5-WC",
                    _ => "Finishing installation",
                };
                ("Updating", Some(status))
            }
            Dialog::Installed { switching: true, .. } => ("Login manager changed", Some("Reboot now?")),
            Dialog::Installed { .. } => ("Update installed", Some("Reboot now?")),
            Dialog::Failed(message) => (*message, None),
        };
        cr.set_source_rgba(0., 0., 0., 0.58);
        cr.paint()?;
        if let Dialog::Running {
            password: Some(password),
            ..
        } = dialog
        {
            return password.paint(cr, layout);
        }
        rounded(
            cr,
            center - 575.,
            mid - layout.y(165.),
            1150.,
            layout.y(330.),
            26.,
        );
        cr.set_source_rgb(0.12, 0.14, 0.18);
        cr.fill_preserve()?;
        cr.set_source_rgba(1., 1., 1., 0.19);
        cr.set_line_width(2.);
        cr.stroke()?;
        label(
            cr,
            title,
            (center, mid - layout.y(46.)),
            48.,
            600,
            (1., 1., 1.),
            Align::Center,
        );
        if let Some(subtitle) = subtitle {
            label(
                cr,
                subtitle,
                (center, mid + layout.y(13.)),
                34.,
                400,
                (0.81, 0.84, 0.9),
                Align::Center,
            );
        }
        if let Dialog::Running { progress, switching: false, .. } = dialog {
            let width = 860.;
            let height = layout.y(20.);
            let x = center - width / 2.;
            let y = mid + layout.y(78.);
            rounded(cr, x, y, width, height, height / 2.);
            cr.set_source_rgb(0.29, 0.32, 0.38);
            cr.fill()?;
            if *progress > 0 {
                rounded(cr, x, y, width * f64::from(*progress) / 100., height, height / 2.);
                cr.set_source_rgb(0.94, 0.96, 1.0);
                cr.fill()?;
            }
        }
        let selection = usize::from(matches!(
            dialog,
            Dialog::Available { install: true, .. } | Dialog::Switch { confirm: true, .. } | Dialog::Installed { reboot: true, .. }
        ));
        for (index, (Rect(x, y, w, h), caption)) in buttons(layout, dialog).into_iter().enumerate() {
            rounded(cr, x, y, w, h, h / 2.);
            let (fill, ink) = if index == selection {
                ((0.94, 0.95, 0.98), (0.1, 0.12, 0.17))
            } else {
                ((0.21, 0.23, 0.29), (1., 1., 1.))
            };
            cr.set_source_rgb(fill.0, fill.1, fill.2);
            cr.fill()?;
            label(
                cr,
                caption,
                (x + w / 2., y + h / 2. + 12.),
                34.,
                600,
                ink,
                Align::Center,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_login_manager_requires_confirmation() {
        let mut home = Home::new();
        home.page = Page::Settings;
        let dialog = || Dialog::Switch { manager: "SDDM", confirm: false };
        home.update_dialog = Some(dialog());
        assert!(matches!(home.press_update(Keysym::Return), HomeAction::None));
        assert!(home.update_dialog.is_none());

        home.update_dialog = Some(dialog());
        home.press_update(Keysym::Right);
        assert!(matches!(home.press_update(Keysym::Return), HomeAction::SwitchLoginManager("SDDM")));
        assert!(matches!(home.update_dialog, Some(Dialog::Running { switching: true, .. })));
    }

    #[test]
    fn update_prompt_checks_and_requires_explicit_confirmation() {
        let mut home = Home::new();
        home.category = 1;
        home.setting = 4;
        assert!(matches!(home.activate_setting(1), HomeAction::CheckUpdates));
        assert!(matches!(home.update_dialog, Some(Dialog::Checking(_))));
        assert!(matches!(home.press_update(Keysym::Escape), HomeAction::None));
        assert!(home.update_dialog.is_none());

        let available = || Dialog::Available {
            revision: "a".repeat(40),
            install: false,
        };
        home.update_dialog = Some(available());
        assert!(matches!(home.press_update(Keysym::Return), HomeAction::None));
        assert!(home.update_dialog.is_none());

        home.update_dialog = Some(available());
        assert!(matches!(home.press_update(Keysym::Right), HomeAction::None));
        let HomeAction::InstallUpdate(revision) = home.press_update(Keysym::Return) else {
            panic!("confirming Update should launch the installer");
        };
        assert_eq!(revision, "a".repeat(40));

        home.update_dialog = Some(Dialog::Current);
        assert!(matches!(home.press_update(Keysym::Return), HomeAction::None));
        assert!(home.update_dialog.is_none());
    }
}
