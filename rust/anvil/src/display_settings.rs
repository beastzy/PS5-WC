//! Native output mode changes with confirmation and automatic rollback.
use crate::{state::Backend, AnvilState};
use smithay::{
    output::{Mode, Output},
    reexports::calloop::timer::{TimeoutAction, Timer},
};
use std::{fs, io, path::Path};

#[derive(Clone, Debug)]
pub(crate) struct Display {
    pub name: String,
    pub modes: Vec<Mode>,
    pub current: Mode,
    pub vrr: Option<bool>,
}

#[derive(Debug)]
pub(crate) struct Pending {
    output: Output,
    previous: Mode,
    serial: u64,
}

pub(crate) fn store(root: &Path, name: &str, text: &str) -> io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let directory = root.join("state");
    fs::create_dir_all(&directory)?;
    let path = directory.join(name);
    let temporary = directory.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

pub(crate) fn saved(root: &Path, name: &str) -> Option<(i32, i32, i32, bool)> {
    fs::read_to_string(root.join("state/displays.conf"))
        .ok()?
        .lines()
        .find_map(|line| {
            let values: Vec<_> = line.split('\t').collect();
            match values.as_slice() {
                [output, width, height, refresh, vrr] if *output == name => Some((
                    width.parse().ok()?,
                    height.parse().ok()?,
                    refresh.parse().ok()?,
                    *vrr == "1",
                )),
                _ => None,
            }
        })
}

impl<B: Backend + 'static> AnvilState<B> {
    pub(crate) fn console_displays(&self) -> Vec<Display> {
        self.space
            .outputs()
            .filter_map(|output| {
                Some(Display {
                    name: output.name(),
                    modes: output.modes(),
                    current: output.current_mode()?,
                    vrr: self.backend_data.output_vrr(output),
                })
            })
            .collect()
    }

    pub(crate) fn preview_console_display(&mut self, name: &str, mode: Mode) {
        if self.pending_display.is_some() {
            self.finish_console_display(false);
        }
        let Some(output) = self
            .space
            .outputs()
            .find(|output| output.name() == name)
            .cloned()
        else {
            self.home.show_error("The display was disconnected.".into());
            return;
        };
        if !output.modes().contains(&mode) {
            self.home
                .show_error("The display does not advertise this mode.".into());
            return;
        }
        let Some(previous) = output.current_mode() else {
            return;
        };
        if let Err(error) = self.backend_data.set_output_mode(&output, mode) {
            self.home.show_error(error);
            return;
        }
        output.change_current_state(Some(mode), None, None, None);
        self.backend_data.reset_buffers(&output);
        crate::shell::fixup_positions(&mut self.space, self.pointer.current_location());
        self.display_serial = self.display_serial.wrapping_add(1);
        let serial = self.display_serial;
        self.pending_display = Some(Pending {
            output,
            previous,
            serial,
        });
        self.home.display_confirm(name.into());
        if let Err(error) = self.handle.insert_source(
            Timer::from_duration(std::time::Duration::from_secs(15)),
            move |_, _, state| {
                if state
                    .pending_display
                    .as_ref()
                    .is_some_and(|pending| pending.serial == serial)
                {
                    state.finish_console_display(false);
                }
                TimeoutAction::Drop
            },
        ) {
            self.finish_console_display(false);
            self.home
                .show_error(format!("Could not start display confirmation: {error}"));
        }
    }

    pub(crate) fn finish_console_display(&mut self, keep: bool) {
        let Some(pending) = self.pending_display.take() else {
            return;
        };
        let connected = self.space.outputs().any(|output| *output == pending.output);
        if connected && !keep {
            if let Err(error) = self
                .backend_data
                .set_output_mode(&pending.output, pending.previous)
            {
                self.home
                    .show_error(format!("Could not restore the display mode: {error}"));
            } else {
                pending
                    .output
                    .change_current_state(Some(pending.previous), None, None, None);
                self.backend_data.reset_buffers(&pending.output);
                crate::shell::fixup_positions(&mut self.space, self.pointer.current_location());
            }
        }
        self.home.display_reverted();
        if keep && connected {
            self.save_console_displays();
        }
        let displays = self.console_displays();
        self.home.refresh_displays(displays);
    }

    pub(crate) fn set_console_vrr(&mut self, name: &str, enabled: bool) {
        let Some(output) = self
            .space
            .outputs()
            .find(|output| output.name() == name)
            .cloned()
        else {
            return;
        };
        match self.backend_data.set_output_vrr(&output, enabled) {
            Ok(()) => {
                self.backend_data.reset_buffers(&output);
                self.save_console_displays();
            }
            Err(error) => self.home.show_error(error),
        }
        let displays = self.console_displays();
        self.home.refresh_displays(displays);
    }

    fn save_console_displays(&mut self) {
        use std::fmt::Write;
        let mut saved: std::collections::BTreeMap<String, String> =
            fs::read_to_string(self.home.root.join("state/displays.conf"))
                .unwrap_or_default()
                .lines()
                .filter_map(|line| {
                    line.split_once('\t')
                        .map(|(name, _)| (name.to_owned(), line.to_owned()))
                })
                .collect();
        for display in self.console_displays() {
            let mut text = String::new();
            let _ = writeln!(
                text,
                "{}\t{}\t{}\t{}\t{}",
                display.name,
                display.current.size.w,
                display.current.size.h,
                display.current.refresh,
                u8::from(display.vrr == Some(true))
            );
            saved.insert(display.name, text.trim_end().to_owned());
        }
        let text = saved.into_values().collect::<Vec<_>>().join("\n");
        if let Err(error) = store(&self.home.root, "displays.conf", &text) {
            self.home
                .show_error(format!("Could not save display settings: {error}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::{
        input::keyboard::LedState,
        output::{PhysicalProperties, Subpixel},
        reexports::{
            calloop::EventLoop,
            wayland_server::{Display as WaylandDisplay, protocol::wl_surface::WlSurface},
        },
    };
    #[derive(Default)]
    struct TestBackend {
        applied: Vec<Mode>,
        reject: bool,
    }
    impl Backend for TestBackend {
        fn seat_name(&self) -> String {
            "test".into()
        }
        fn reset_buffers(&mut self, _: &Output) {}
        fn early_import(&mut self, _: &WlSurface) {}
        fn update_led_state(&mut self, _: LedState) {}
        fn set_output_mode(&mut self, _: &Output, mode: Mode) -> Result<(), String> {
            if self.reject {
                Err("Mode rejected by test output".into())
            } else {
                self.applied.push(mode);
                Ok(())
            }
        }
    }
    #[test]
    fn mode_timeout_restores_and_confirmation_persists() {
        let root = std::env::temp_dir().join(format!("ps5-wc-display-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let mut event_loop = EventLoop::try_new().unwrap();
        let mut state = AnvilState::init(
            WaylandDisplay::new().unwrap(),
            event_loop.handle(),
            TestBackend::default(),
            false,
        );
        state.home.root = root.clone();
        let output = Output::new(
            "TEST-1".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Test".into(),
                model: "Virtual".into(),
            },
        );
        let first = Mode {
            size: (1280, 720).into(),
            refresh: 60000,
        };
        let second = Mode {
            size: (1920, 1080).into(),
            refresh: 120000,
        };
        output.add_mode(first);
        output.add_mode(second);
        output.change_current_state(Some(first), None, None, Some((0, 0).into()));
        state.space.map_output(&output, (0, 0));
        state.preview_console_display("TEST-1", second);
        assert_eq!(output.current_mode(), Some(second));
        assert!(saved(&root, "TEST-1").is_none());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(17);
        while state.pending_display.is_some() && std::time::Instant::now() < deadline {
            event_loop
                .dispatch(Some(std::time::Duration::from_millis(100)), &mut state)
                .unwrap();
        }
        assert!(
            state.pending_display.is_none(),
            "Display rollback timer did not fire"
        );
        assert_eq!(output.current_mode(), Some(first));
        assert_eq!(state.backend_data.applied, vec![second, first]);
        state.preview_console_display("TEST-1", second);
        state.finish_console_display(true);
        assert_eq!(saved(&root, "TEST-1"), Some((1920, 1080, 120000, false)));
        state.backend_data.reject = true;
        state.preview_console_display("TEST-1", first);
        assert!(state.pending_display.is_none());
        assert_eq!(output.current_mode(), Some(second));
        fs::remove_dir_all(root).unwrap();
    }
}
