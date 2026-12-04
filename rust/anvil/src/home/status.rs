use std::{
    process::Command,
    thread,
    time::{Duration, Instant},
};

use cairo::Context;
use smithay::reexports::calloop::channel::{channel, Event};

use crate::{state::Backend, AnvilState};

use super::{
    visual::{carousel_easing, hub_panel_gradient, paint_hub_panel, Layout, Rect},
    Home,
};

const FADE: f64 = 0.45;
const HOLD: f64 = 4.0;
const END: f64 = FADE * 2.0 + HOLD;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum CaptureNotice {
    ScreenshotSaved,
    ScreenshotFailed,
    RecordingStarted,
    RecordingSaving,
    RecordingSaved,
    RecordingFailed,
}

impl CaptureNotice {
    pub(super) const WIDTH: f64 = 516.0;
    pub(super) const HEIGHT: f64 = 90.0;

    pub(super) fn paint(self, cr: &Context, x: f64, y: f64) -> Result<(), cairo::Error> {
        use super::native::{label, Align};
        use CaptureNotice::*;
        let (text, accent) = match self {
            ScreenshotSaved => ("Screenshot saved", (0.36, 0.90, 0.66)),
            RecordingSaved => ("Recording saved", (0.36, 0.90, 0.66)),
            RecordingStarted => ("Recording started", (1.0, 0.31, 0.33)),
            RecordingSaving => ("Saving recording…", (0.86, 0.88, 0.94)),
            ScreenshotFailed => ("Screenshot failed", (1.0, 0.69, 0.40)),
            RecordingFailed => ("Recording failed", (1.0, 0.69, 0.40)),
        };
        let rect @ Rect(left, top, width, height) =
            Rect(x + 1.5, y + 1.5, Self::WIDTH - 3., Self::HEIGHT - 3.);
        super::rounded(cr, left, top, width, height, 43.);
        hub_panel_gradient(cr, rect)?;
        cr.fill_preserve()?;
        cr.set_line_width(2.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.23);
        cr.stroke()?;
        let cx = x + 54.0;
        let cy = y + Self::HEIGHT / 2.0;
        cr.set_source_rgb(accent.0, accent.1, accent.2);
        cr.arc(cx, cy, 16.0, 0.0, std::f64::consts::TAU);
        cr.fill()?;
        cr.set_source_rgb(0.08, 0.09, 0.11);
        cr.set_line_width(3.0);
        match self {
            ScreenshotSaved | RecordingSaved => {
                cr.move_to(cx - 8.0, cy);
                cr.line_to(cx - 2.0, cy + 6.0);
                cr.line_to(cx + 8.0, cy - 6.0);
                cr.stroke()?;
            }
            ScreenshotFailed | RecordingFailed => {
                cr.move_to(cx, cy - 9.0);
                cr.line_to(cx, cy + 2.0);
                cr.stroke()?;
                cr.arc(cx, cy + 7.0, 1.8, 0.0, std::f64::consts::TAU);
                cr.fill()?;
            }
            RecordingSaving => {
                cr.rectangle(cx - 6.0, cy - 6.0, 12.0, 12.0);
                cr.fill()?;
            }
            RecordingStarted => (),
        }
        label(cr, text, (x + 91.0, cy + 12.0), 36.0, 550, (1.0, 1.0, 1.0), Align::Left);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct VolumeNotice {
    pub(super) percent: u8,
    pub(super) muted: bool,
}

impl VolumeNotice {
    pub(super) const WIDTH: f64 = 366.0;
    pub(super) const HEIGHT: f64 = 72.0;

    pub(super) fn paint(self, cr: &Context, x: f64, y: f64) -> Result<(), cairo::Error> {
        use super::native::{label, Align};

        paint_hub_panel(cr, Rect(x + 1., y + 1., Self::WIDTH - 2., Self::HEIGHT - 2.), 26.)?;
        let icon_y = y + Self::HEIGHT / 2.;
        let icon_x = x + 22.;
        cr.set_source_rgb(0.96, 0.97, 0.99);
        cr.move_to(icon_x, icon_y - 5.);
        cr.rel_line_to(7., 0.);
        cr.rel_line_to(9., -8.);
        cr.rel_line_to(0., 26.);
        cr.rel_line_to(-9., -8.);
        cr.rel_line_to(-7., 0.);
        cr.close_path();
        cr.fill()?;
        cr.set_line_width(2.5);
        if self.muted {
            cr.move_to(icon_x + 23., icon_y - 5.);
            cr.rel_line_to(10., 10.);
            cr.move_to(icon_x + 33., icon_y - 5.);
            cr.rel_line_to(-10., 10.);
        } else {
            cr.arc(icon_x + 13., icon_y, 12., -0.7, 0.7);
            cr.new_sub_path();
            cr.arc(icon_x + 13., icon_y, 18., -0.7, 0.7);
        }
        cr.stroke()?;

        let bar_x = x + 68.;
        let bar_width = 187.;
        super::rounded(cr, bar_x, icon_y - 2.5, bar_width, 5., 2.5);
        cr.set_source_rgba(1., 1., 1., 0.23);
        cr.fill()?;
        if !self.muted && self.percent > 0 {
            let fill = bar_width * f64::from(self.percent) / 100.;
            super::rounded(cr, bar_x, icon_y - 2.5, fill, 5., (fill / 2.).min(2.5));
            cr.set_source_rgb(0.95, 0.96, 0.99);
            cr.fill()?;
        }
        let value = if self.muted { "Muted".into() } else { format!("{}%", self.percent) };
        label(cr, &value, (x + Self::WIDTH - 24., icon_y + 8.), 24., 550, (0.96, 0.97, 0.99), Align::Right);
        Ok(())
    }
}

#[derive(Debug, Default)]
pub(super) struct Status {
    pub(super) mic: Option<bool>,
    pub(super) controller: bool,
    pub(super) battery: Option<u8>,
    pub(super) revision: u64,
    popup: Option<Popup>,
    capture: Option<(CaptureNotice, Instant)>,
    volume: Option<(VolumeNotice, Instant)>,
}

#[derive(Debug)]
struct Popup {
    started: Instant,
    controller: bool,
    microphone: bool,
    id: u64,
}

impl Status {
    pub(super) fn show_volume(&mut self, notice: VolumeNotice) {
        self.volume = Some((notice, Instant::now()));
    }

    pub(super) fn volume_at(&self, now: Instant) -> Option<(VolumeNotice, f64)> {
        let (notice, start) = self.volume?;
        let elapsed = now.saturating_duration_since(start).as_secs_f64();
        (elapsed < 1.8).then(|| (notice, ((1.8 - elapsed) / 0.20).min(1.0)))
    }

    pub(super) fn show_capture(&mut self, notice: CaptureNotice) {
        self.capture = Some((notice, Instant::now()));
    }

    pub(super) fn capture_at(&self, now: Instant) -> Option<(CaptureNotice, f64)> {
        let (notice, start) = self.capture?;
        let t = now.saturating_duration_since(start).as_secs_f64();
        (t < 2.8).then(|| (notice, (t / 0.12).min((2.8 - t) / 0.20).min(1.0)))
    }

    pub(super) fn show(&mut self, controller: bool, microphone: bool, now: Instant) {
        // Preserve the other status card if the two updates arrived together.
        let recent = self
            .popup
            .as_ref()
            .filter(|popup| now.saturating_duration_since(popup.started).as_secs_f64() < FADE);
        self.revision = self.revision.wrapping_add(1);
        self.popup = Some(Popup {
            started: now,
            controller: controller || recent.is_some_and(|popup| popup.controller),
            microphone: microphone || recent.is_some_and(|popup| popup.microphone),
            id: self.revision,
        });
    }

    pub(super) fn opacity(&self, now: Instant) -> Option<(f64, u64)> {
        let popup = self.popup.as_ref()?;
        let elapsed = now.saturating_duration_since(popup.started).as_secs_f64();
        if elapsed >= END {
            return None;
        }
        let alpha = if elapsed < FADE {
            carousel_easing(elapsed / FADE)
        } else if elapsed > FADE + HOLD {
            1.0 - carousel_easing((elapsed - FADE - HOLD) / FADE)
        } else {
            1.0
        };
        Some((alpha, popup.id))
    }

    pub(super) fn moving(&self, now: Instant) -> bool {
        self.popup.as_ref().is_some_and(|popup| {
            let elapsed = now.saturating_duration_since(popup.started).as_secs_f64();
            elapsed < FADE || (FADE + HOLD..END).contains(&elapsed)
        })
    }
}

impl Home {
    pub(super) fn paint_peripherals(&mut self, cr: &Context, layout: Layout) -> Result<(), cairo::Error> {
        let Some(popup) = &self.status.popup else {
            return Ok(());
        };
        const WIDTH: f64 = 230.4;
        const SCALE: f64 = WIDTH / 256.0;
        let x = 2880.0 - 46.08 - WIDTH;
        let mut y = layout.y(207.0);
        let controller = popup.controller && self.status.controller;
        let microphone = popup.microphone;
        let battery = self.status.battery;
        if controller {
            paint_hub_panel(cr, Rect(x, y, WIDTH, 144. * SCALE), 24. * SCALE)?;
            let (gx, gy) = if battery.is_some() {
                (59.0, 47.0)
            } else {
                (93.0, 49.0)
            };
            self.icon(
                cr,
                "ui/status_notice_controller_icon.png",
                (x + gx * SCALE, y + gy * SCALE, 70.0 * SCALE, 46.0 * SCALE),
            )?;
            if let Some(battery) = battery {
                self.icon(
                    cr,
                    "ui/status_notice_battery_outline.png",
                    (x + 139.0 * SCALE, y + 65.0 * SCALE, 53.0 * SCALE, 34.0 * SCALE),
                )?;
                cr.set_source_rgb(1.0, 1.0, 1.0);
                for bar in [153.0, 164.0, 175.0]
                    .into_iter()
                    .take((usize::from(battery) * 3).div_ceil(100))
                {
                    cr.rectangle(x + bar * SCALE, y + 74.0 * SCALE, 7.0 * SCALE, 16.0 * SCALE);
                }
                cr.fill()?;
            }
            y += 144.0 * SCALE + layout.y(12.6);
        }
        if microphone {
            let inset = 53. * SCALE;
            paint_hub_panel(cr, Rect(x + inset, y, WIDTH - inset, 144. * SCALE), 24. * SCALE)?;
            self.icon(
                cr,
                "ui/status_notice_microphone_icon.png",
                (x + 132.0 * SCALE, y + 40.0 * SCALE, 44.0 * SCALE, 64.0 * SCALE),
            )?;
            if self.status.mic != Some(true) {
                let radius = 10.8 * SCALE;
                let nx = x + (154.0 + 44.0 * 0.78) * SCALE;
                let ny = y + (72.0 + 64.0 * 0.60) * SCALE;
                cr.set_source_rgba(0.95, 0.08, 0.12, 0.98);
                cr.set_line_width(4.0 * SCALE);
                cr.arc(nx, ny, radius, 0.0, std::f64::consts::TAU);
                cr.stroke()?;
                cr.move_to(nx - radius * 0.68, ny - radius * 0.68);
                cr.line_to(nx + radius * 0.68, ny + radius * 0.68);
                cr.stroke()?;
            }
        }
        Ok(())
    }
}

fn microphone_enabled() -> bool {
    let read = |tool: &str, args: &[&str]| {
        let output = Command::new("timeout")
            .args(["1.2s", tool])
            .args(args)
            .output()
            .ok()?;
        output
            .status
            .success()
            .then_some(String::from_utf8_lossy(&output.stdout).to_lowercase())
    };
    if let Some(volume) = read("wpctl", &["get-volume", "@DEFAULT_AUDIO_SOURCE@"]) {
        return !volume.contains("[muted]");
    }
    read("pactl", &["get-source-mute", "@DEFAULT_SOURCE@"]).is_some_and(|answer| answer.contains("mute: no"))
}

pub(super) fn monitor<B: Backend + 'static>(state: &AnvilState<B>) {
    let (send, receive) = channel();
    if let Err(error) = state.handle.insert_source(receive, |event, _, state| {
        if let Event::Msg(enabled) = event {
            state.home.update_microphone(enabled);
        }
    }) {
        tracing::warn!(%error, "Cannot monitor microphone state");
        return;
    }
    thread::spawn(move || loop {
        if send.send(microphone_enabled()).is_err() {
            return;
        }
        thread::sleep(Duration::from_secs(2));
    });
}
