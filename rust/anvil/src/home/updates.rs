//! Check the installed channel outside the compositor event loop.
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

#[derive(Debug)]
pub(super) enum Dialog {
    Checking(u64),
    Current,
    Available { revision: String, install: bool },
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

fn buttons(layout: Layout, dialog: &Dialog) -> Vec<(Rect, &'static str)> {
    let center = DESIGN_WIDTH / 2.0;
    let y = layout.height / 2.0 + layout.y(52.);
    let w = 252.;
    let h = layout.y(80.);
    if matches!(dialog, Dialog::Available { .. }) {
        vec![
            (Rect(center - w - 12., y, w, h), "Cancel"),
            (Rect(center + 12., y, w, h), "Update"),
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

    pub(super) fn press_update(&mut self, sym: Keysym) -> HomeAction {
        match sym {
            Keysym::Escape => self.dismiss_update(false),
            Keysym::Return | Keysym::KP_Enter | Keysym::space => {
                let install = matches!(self.update_dialog, Some(Dialog::Available { install: true, .. }));
                self.dismiss_update(install)
            }
            Keysym::Left | Keysym::Right => {
                if let Some(Dialog::Available { install, .. }) = &mut self.update_dialog {
                    *install = sym == Keysym::Right;
                    self.changed();
                }
                HomeAction::None
            }
            _ => HomeAction::None,
        }
    }

    pub(super) fn click_update(&mut self, x: f64, y: f64) -> HomeAction {
        let Some(dialog) = &self.update_dialog else {
            return HomeAction::None;
        };
        let layout = Layout {
            height: self.view_height,
        };
        let selected = buttons(layout, dialog)
            .iter()
            .position(|(rect, _)| rect.contains(x * DESIGN_WIDTH, y * layout.height));
        match selected {
            Some(index) => self.dismiss_update(index == 1),
            None => HomeAction::None,
        }
    }

    fn dismiss_update(&mut self, install: bool) -> HomeAction {
        let dialog = self.update_dialog.take();
        self.changed();
        if let Some(Dialog::Available { revision, .. }) = dialog.filter(|_| install) {
            HomeAction::Command {
                program: "foot".into(),
                arguments: vec![
                    "--hold".into(),
                    self.root
                        .join("bin/ps5-wc-updates")
                        .to_string_lossy()
                        .into_owned(),
                    "apply".into(),
                    revision,
                ],
                hide_home: true,
            }
        } else {
            HomeAction::None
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
            Dialog::Failed(message) => (*message, None),
        };
        cr.set_source_rgba(0., 0., 0., 0.58);
        cr.paint()?;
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
        let selection = usize::from(matches!(dialog, Dialog::Available { install: true, .. }));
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
        let HomeAction::Command {
            program, arguments, ..
        } = home.press_update(Keysym::Return)
        else {
            panic!("confirming Update should launch the installer");
        };
        assert_eq!(program, "foot");
        assert_eq!(arguments[2], "apply");
        assert_eq!(arguments[3], "a".repeat(40));

        home.update_dialog = Some(Dialog::Current);
        assert!(matches!(home.press_update(Keysym::Return), HomeAction::None));
        assert!(home.update_dialog.is_none());
    }
}
