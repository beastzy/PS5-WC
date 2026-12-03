//! Check and install updates outside the compositor event loop.
mod installer;
mod password;
use std::{process::Command, thread, time::Duration};

use cairo::{Context, LinearGradient};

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
pub(super) enum Screen {
    Checking(u64),
    Current,
    Available {
        revision: String,
        install: bool,
    },
    Running {
        progress: u8,
        password: Option<password::Password>,
    },
    Installed {
        reboot: bool,
    },
    Failed(&'static str),
}

impl Screen {
    pub(super) fn content_half_height(&self) -> f64 {
        if matches!(self, Self::Running { password: Some(_), .. }) {
            420.
        } else {
            170.
        }
    }
}

pub(crate) fn check<B: Backend + 'static>(state: &mut AnvilState<B>) {
    let Some(Screen::Checking(request)) = state.home.update_screen else {
        return;
    };
    let root = &state.home.root;
    if !root.join("state/update-source.json").is_file() {
        state.home.update_screen = Some(Screen::Failed("No update branch is configured."));
        state.home.changed();
        return;
    }

    let helper = root.join("bin/ps5-wc-updates");
    let (send, receive) = channel();
    if state
        .handle
        .insert_source(receive, move |event, _, state| {
            if let Event::Msg(result) = event {
                if !matches!(state.home.update_screen, Some(Screen::Checking(id)) if id == request) {
                    return;
                }
                state.home.update_screen = Some(result);
                state.home.changed();
            }
        })
        .is_err()
    {
        state.home.update_screen = Some(Screen::Failed("Could not start the update check."));
        state.home.changed();
        return;
    }

    thread::spawn(move || {
        let result = Command::new(helper).args(["check", "--revision-only"]).output();
        let dialog = match result {
            Ok(output) if output.status.success() => {
                let revision = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                if revision.is_empty() {
                    Screen::Current
                } else if matches!(revision.len(), 40 | 64) && revision.bytes().all(|c| c.is_ascii_hexdigit())
                {
                    Screen::Available {
                        revision,
                        install: false,
                    }
                } else {
                    Screen::Failed("The update server returned an invalid response.")
                }
            }
            _ => Screen::Failed("Could not check for updates. Try again."),
        };
        let _ = send.send(dialog);
    });
}

pub(crate) fn apply<B: Backend + 'static>(state: &mut AnvilState<B>, revision: String) {
    let (send, receive) = channel();
    if state
        .handle
        .insert_source(receive, |event, _, state| {
            let Event::Msg(message) = event else { return };
            let Some(Screen::Running { progress, password }) = &mut state.home.update_screen else {
                return;
            };
            match message {
                installer::Event::Progress(value) => *progress = (*progress).max(value),
                installer::Event::Password(connection, canceled) => {
                    *password = Some(password::Password::new(connection, canceled));
                }
                installer::Event::Finished(true, _) => {
                    state.home.update_screen = Some(Screen::Installed { reboot: false });
                }
                installer::Event::Finished(false, true) => {
                    state.home.update_screen = Some(Screen::Failed("Update canceled."));
                }
                installer::Event::Finished(false, false) => {
                    state.home.update_screen = Some(Screen::Failed("Update failed. See state/update.log."));
                }
            }
            state.home.changed();
        })
        .is_err()
    {
        state.home.update_screen = Some(Screen::Failed("Could not start the updater."));
        state.home.changed();
        return;
    }
    installer::run(state.home.root.clone(), revision, send);
}

fn buttons(layout: Layout, dialog: &Screen) -> Vec<(Rect, &'static str)> {
    let center = DESIGN_WIDTH / 2.0;
    let y = layout.height / 2.0 + layout.y(52.);
    let w = 252.;
    let h = layout.y(80.);
    if matches!(dialog, Screen::Running { .. }) {
        return Vec::new();
    }
    let pair = match dialog {
        Screen::Available { .. } => Some(("Cancel", "Update")),
        Screen::Installed { .. } => Some(("No", "Reboot")),
        _ => None,
    };
    if let Some((left, right)) = pair {
        vec![
            (Rect(center - w - 12., y, w, h), left),
            (Rect(center + 12., y, w, h), right),
        ]
    } else {
        let label = if matches!(dialog, Screen::Checking(_)) {
            "Cancel"
        } else {
            "OK"
        };
        vec![(Rect(center - w / 2., y, w, h), label)]
    }
}

pub(super) fn progress_bar(layout: Layout) -> Rect {
    let width = 860.;
    Rect((DESIGN_WIDTH - width) / 2., layout.height / 2. + layout.y(78.) - 2., width, 4.)
}

pub(super) fn paint_progress_sheen(
    cr: &Context,
    Rect(x, y, width, height): Rect,
    phase: f64,
) -> Result<(), cairo::Error> {
    let half_width = (width * 0.25).clamp(12., 116.);
    let center = x - half_width + phase * (width + 2. * half_width);
    let sheen = LinearGradient::new(center - half_width, y, center + half_width, y);
    sheen.add_color_stop_rgba(0., 1., 1., 1., 0.);
    sheen.add_color_stop_rgba(0.33, 1., 1., 1., 0.18);
    sheen.add_color_stop_rgba(0.56, 1., 1., 1., 1.);
    sheen.add_color_stop_rgba(1., 1., 1., 1., 0.);
    rounded(cr, x, y, width, height, height / 2.);
    cr.set_source(sheen)?;
    cr.fill()
}

impl Home {
    pub(super) fn update_screen_visible(&self) -> bool {
        self.page == Page::Settings && self.overlay == Overlay::None && self.update_screen.is_some()
    }

    pub(super) fn update_sheen_progress(&self) -> Option<u8> {
        if self.reduced_motion || !self.update_screen_visible() {
            return None;
        }
        match self.update_screen.as_ref()? {
            Screen::Running { progress, password: None } if *progress > 0 => Some(*progress),
            _ => None,
        }
    }

    pub(super) fn press_update_password(&mut self, sym: Keysym, controller: bool) -> Option<HomeAction> {
        if !self.update_screen_visible() {
            return None;
        }
        let Some(Screen::Running {
            password: Some(password),
            ..
        }) = &mut self.update_screen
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
        if let Some(Screen::Running { password, .. }) = &mut self.update_screen {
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
        if matches!(self.update_screen, Some(Screen::Running { .. })) {
            return HomeAction::None;
        }
        match sym {
            Keysym::Escape => self.dismiss_update(false),
            Keysym::Return | Keysym::KP_Enter | Keysym::space => {
                let confirmed = matches!(
                    self.update_screen,
                    Some(Screen::Available { install: true, .. } | Screen::Installed { reboot: true })
                );
                self.dismiss_update(confirmed)
            }
            Keysym::Left | Keysym::Right => {
                if let Some(Screen::Available { install, .. } | Screen::Installed { reboot: install }) =
                    &mut self.update_screen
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
        if let Some(Screen::Running {
            password: Some(password),
            ..
        }) = &mut self.update_screen
        {
            let action = password.click(layout, x, y);
            self.password_action(action);
            return HomeAction::None;
        }
        let Some(dialog) = &self.update_screen else {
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
        let dialog = self.update_screen.take();
        self.changed();
        match dialog.filter(|_| confirm) {
            Some(Screen::Available { revision, .. }) => {
                self.update_screen = Some(Screen::Running {
                    progress: 0,
                    password: None,
                });
                HomeAction::InstallUpdate(revision)
            }
            Some(Screen::Installed { .. }) => HomeAction::run("systemctl", &["reboot"]),
            _ => HomeAction::None,
        }
    }

    pub(super) fn paint_update_screen(&self, cr: &Context, layout: Layout) -> Result<(), cairo::Error> {
        let Some(dialog) = &self.update_screen else {
            return Ok(());
        };
        let center = DESIGN_WIDTH / 2.;
        let mid = layout.height / 2.;
        let (title, subtitle) = match dialog {
            Screen::Checking(_) => ("Checking for updates…", None),
            Screen::Current => ("Your system is up to date", None),
            Screen::Available { .. } => ("Update available", Some("Do you want to install the update?")),
            Screen::Running { progress, .. } => {
                let status = match progress {
                    0..=21 => "Checking the installed branch",
                    22..=41 => "Downloading the update",
                    42..=64 => "Installing dependencies",
                    65..=89 => "Building PS5-WC",
                    _ => "Finishing installation",
                };
                ("Updating", Some(status))
            }
            Screen::Installed { .. } => ("Update installed", Some("Reboot now?")),
            Screen::Failed(message) => (*message, None),
        };
        if let Screen::Running {
            password: Some(password),
            ..
        } = dialog
        {
            return password.paint(cr, layout);
        }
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
        if let Screen::Running { progress, .. } = dialog {
            let Rect(x, y, width, height) = progress_bar(layout);
            rounded(cr, x, y, width, height, height / 2.);
            cr.set_source_rgba(1., 1., 1., 0.21);
            cr.fill()?;
            if *progress > 0 {
                let filled = width * f64::from(*progress) / 100.;
                rounded(cr, x, y, filled, height, height / 2.);
                let alpha = if self.reduced_motion { 1. } else { 0.76 };
                cr.set_source_rgba(1., 1., 1., alpha);
                cr.fill()?;
            }
            label(
                cr,
                &format!("{progress}%"),
                (x + width, y + height + 36.),
                29.,
                500,
                (0.94, 0.95, 0.98),
                Align::Right,
            );
        }
        let selection = usize::from(matches!(
            dialog,
            Screen::Available { install: true, .. } | Screen::Installed { reboot: true }
        ));
        for (index, (Rect(x, y, w, h), caption)) in buttons(layout, dialog).into_iter().enumerate() {
            rounded(cr, x, y, w, h, h / 2.);
            let (fill, ink) = if index == selection {
                super::focus_sheen::mark(cr, Rect(x, y, w, h), h / 2.);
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
    fn progress_is_a_thin_white_line_over_a_transparent_screen() {
        let mut home = Home::new();
        home.update_screen = Some(Screen::Running { progress: 65, password: None });
        home.reduced_motion = true;
        let mut image = cairo::ImageSurface::create(cairo::Format::ARgb32, 2880, 1800).unwrap();
        let layout = Layout { height: 1800. };
        {
            let cr = Context::new(&image).unwrap();
            home.paint_update_screen(&cr, layout).unwrap();
        }
        let stride = image.stride() as usize;
        let data = image.data().unwrap();
        let pixel = |x: usize, y: usize| {
            let start = y * stride + x * 4;
            u32::from_ne_bytes(data[start..start + 4].try_into().unwrap())
        };
        assert_eq!(pixel(900, 820), 0);
        assert_eq!(pixel(1200, 978), 0xffff_ffff);
        assert_eq!(pixel(1200, 974), 0);
        assert!((1..255).contains(&(pixel(1700, 978) >> 24)));
        assert!((985..1018).any(|y| (1780..1870).any(|x| pixel(x, y) != 0)));
    }

    #[test]
    fn sheen_sweeps_right_and_stays_inside_the_filled_bar() {
        let render = |phase| {
            let mut image = cairo::ImageSurface::create(cairo::Format::ARgb32, 220, 16).unwrap();
            {
                let cr = Context::new(&image).unwrap();
                paint_progress_sheen(&cr, Rect(20., 6., 160., 4.), phase).unwrap();
            }
            let stride = image.stride() as usize;
            let data = image.data().unwrap();
            let alpha = |x: usize, y: usize| {
                let start = y * stride + x * 4;
                (u32::from_ne_bytes(data[start..start + 4].try_into().unwrap()) >> 24) as u8
            };
            [alpha(44, 7), alpha(164, 7), alpha(182, 7), alpha(44, 5)]
        };

        let early = render(0.25);
        let late = render(0.75);
        assert!(early[0] > 200 && early[1] == 0);
        assert!(late[1] > 200 && late[0] == 0);
        assert_eq!(&early[2..], &[0, 0]);
        assert_eq!(&late[2..], &[0, 0]);
    }

    #[test]
    fn update_prompt_checks_and_requires_explicit_confirmation() {
        let mut home = Home::new();
        home.category = 1;
        home.setting = 4;
        assert!(matches!(home.activate_setting(1), HomeAction::CheckUpdates));
        assert!(matches!(home.update_screen, Some(Screen::Checking(_))));
        assert!(matches!(home.press_update(Keysym::Escape), HomeAction::None));
        assert!(home.update_screen.is_none());

        let available = || Screen::Available {
            revision: "a".repeat(40),
            install: false,
        };
        home.update_screen = Some(available());
        assert!(matches!(home.press_update(Keysym::Return), HomeAction::None));
        assert!(home.update_screen.is_none());

        home.update_screen = Some(available());
        assert!(matches!(home.press_update(Keysym::Right), HomeAction::None));
        let HomeAction::InstallUpdate(revision) = home.press_update(Keysym::Return) else {
            panic!("confirming Update should launch the installer");
        };
        assert_eq!(revision, "a".repeat(40));

        home.update_screen = Some(Screen::Current);
        assert!(matches!(home.press_update(Keysym::Return), HomeAction::None));
        assert!(home.update_screen.is_none());
    }
}
