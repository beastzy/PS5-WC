use std::{cell::Cell, rc::Rc, time::Instant};

use cairo::{Context, LinearGradient, UserDataKey};

use super::{rounded, visual::Rect, Home};

const PERIOD: f64 = 4.0;
const SWEEP: f64 = 1.0;

#[derive(Clone, Copy, Debug)]
pub(super) struct Area {
    pub(super) bounds: Rect,
    pub(super) radius: f64,
    pub(super) clip: Rect,
}

impl Area {
    pub(super) fn map(self, origin: (f64, f64), scale: (f64, f64)) -> Self {
        let transform = |Rect(x, y, width, height)| Rect(
            origin.0 + x * scale.0, origin.1 + y * scale.1,
            width * scale.0, height * scale.1,
        );
        Self {
            bounds: transform(self.bounds),
            radius: self.radius * scale.0.min(scale.1),
            clip: transform(self.clip),
        }
    }
}

static FOCUS: UserDataKey<Cell<Option<Area>>> = UserDataKey::new();

pub(super) fn paint_with_focus(
    cr: &Context,
    paint: impl FnOnce(&Context) -> Result<(), cairo::Error>,
) -> Result<Option<Area>, cairo::Error> {
    let focus = Rc::new(Cell::new(None));
    cr.target().set_user_data(&FOCUS, focus.clone())?;
    paint(cr)?;
    Ok(focus.get())
}

// Record the geometry alongside the cached artwork, including any scale or
// clipping applied by its painter. Previews without a collector stay static.
pub(super) fn mark(cr: &Context, bounds: Rect, radius: f64) {
    let Some(target) = cr.target().user_data(&FOCUS) else { return };
    let Ok((left, top, right, bottom)) = cr.clip_extents() else { return };
    let matrix = cr.matrix();
    let area = Area { bounds, radius, clip: Rect(left, top, right - left, bottom - top) };
    target.set(Some(area.map(cr.user_to_device(0., 0.), (matrix.xx(), matrix.yy()))));
}

impl Home {
    pub(super) fn focus_sheen_phase(&self, now: Instant) -> Option<f64> {
        if self.reduced_motion || self.high_contrast || !self.intro.done
            || self.notice.is_some() || !(self.visible || self.control_open())
        {
            return None;
        }
        let elapsed = now.saturating_duration_since(self.orbit_started).as_secs_f64();
        let phase = (elapsed % PERIOD - (PERIOD - SWEEP)) / SWEEP;
        (0.0..1.0).contains(&phase).then_some(phase)
    }
}

pub(super) fn paint(cr: &Context, area: Area, phase: f64, opacity: f64) -> Result<(), cairo::Error> {
    let Rect(x, y, w, h) = area.bounds;
    let Rect(left, top, width, height) = area.clip;
    cr.rectangle(left, top, width, height);
    cr.clip();
    rounded(cr, x, y, w, h, area.radius.min(w / 2.).min(h / 2.));

    // Define the sweep in unit-square coordinates so a wide row retains
    // the same diagonal shape and travel time as a square game tile.
    let from = 2. * phase - 1.;
    let to = from + 1.;
    let band = LinearGradient::new(from, from, to, to);
    let mut units = cairo::Matrix::identity();
    units.scale(1. / w, 1. / h);
    units.translate(-x, -y);
    band.set_matrix(units);
    for (stop, brightness) in [(0., 0.), (0.23, 0.07), (0.5, 0.21), (0.76, 0.10), (1., 0.)] {
        band.add_color_stop_rgba(stop, 1., 1., 1., brightness * opacity);
    }
    cr.set_source(band)?;
    cr.fill()
}


#[cfg(test)]
mod tests {
    use super::*;
    use cairo::{Format, ImageSurface};

    #[test]
    fn diagonal_sheen_sweeps_across_the_face_and_respects_its_shape() {
        let render = |phase| {
            let mut surface = ImageSurface::create(Format::ARgb32, 120, 120).unwrap();
            let area = Area {
                bounds: Rect(10., 10., 100., 100.),
                radius: 16.,
                clip: Rect(10., 10., 100., 100.),
            };
            {
                let cr = Context::new(&surface).unwrap();
                paint(&cr, area, phase, 1.).unwrap();
            }
            let stride = surface.stride() as usize;
            let data = surface.data().unwrap();
            let alpha = |x: usize, y: usize| {
                let start = y * stride + x * 4;
                u32::from_ne_bytes(data[start..start + 4].try_into().unwrap()) >> 24
            };
            [alpha(30, 30), alpha(90, 90), alpha(10, 10), alpha(111, 80)]
        };
        let start = render(0.30);
        let end = render(0.70);
        assert!(start[0] > 40 && start[1] == 0);
        assert!(end[1] > 40 && end[0] == 0);
        assert_eq!(&start[2..], &[0, 0]);
        assert_eq!(&end[2..], &[0, 0]);
    }
}
