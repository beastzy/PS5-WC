//! Persistent renderer textures for the regions of Home that change independently.
mod settings;

use std::{cell::Cell, collections::{HashMap, VecDeque}, time::Instant};

use cairo::{Context, Format, ImageSurface, Operator};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                utils::CropRenderElement,
                Kind, Wrap,
            },
            ImportAll, ImportMem, Renderer,
        },
    },
    utils::{Logical, Rectangle, Size, Transform},
};

use crate::render::CustomRenderElements;

use super::{
    control::VignetteEdge,
    focus_sheen,
    library::Grid,
    visual::{self, Layout, Rect, DESIGN_WIDTH, SELECTED},
    Home, Overlay, Page,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Revision {
    state: u64,
    frame: Option<Instant>,
    detail: u64,
}

impl Revision {
    fn fixed(state: u64, detail: u64) -> Self {
        Self {
            state,
            frame: None,
            detail,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Scene {
    background: Option<Layer>,
    welcome_word: Option<Layer>,
    welcome_word_bounds: (f64, f64),
    welcome_particles: Vec<Option<Layer>>,
    header: Option<Layer>,
    carousel_focus: Option<Layer>,
    focus_sheen: Option<Layer>,
    carousel_title: Option<Layer>,
    carousel_tiles: [Vec<Option<Layer>>; 2],
    details_cache: VecDeque<(DetailKey, Option<Layer>)>,
    carousel_achievements: VecDeque<((super::steam_achievements::GameProgress, bool), Option<Layer>)>,
    hero_cache: VecDeque<(usize, Option<Layer>)>,
    notices: Option<Layer>,
    capture_notice: Option<Layer>,
    volume_notice: Option<Layer>,
    control: Option<Layer>,
    control_panel: Option<Layer>,
    control_scrim: Option<Layer>,
    control_vignette: [Option<Layer>; VignetteEdge::ALL.len()],
    launch_cover: Option<Layer>,
    panels: Option<Layer>,
    hub_background: Option<Layer>,
    settings: settings::SettingsLayers,
    welcome_cards: Option<Layer>,
    welcome_focus: Option<Layer>,
    welcome_backdrop: Option<Layer>,
    current_tile: Option<PresentedTile>,
    outgoing_tile: Option<PresentedTile>,
    last_blend: f64,
    library_tiles: HashMap<usize, Layer>,
    library_focus: Option<Layer>,
    focused_apps: VecDeque<(usize, Option<Layer>)>,
    library_heading: Option<Layer>,
}

// Keep the exact textures shown on the previous tile. Rapid input only moves
// the carousel until the final selection has met its presentation deadline.
#[derive(Debug)]
struct PresentedTile {
    selection: (Page, usize),
    backdrop: Layer,
    details: [Option<(Layer, Region)>; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DetailKey {
    page: Page,
    index: usize,
    focus: usize,
    running: bool,
    contrast: bool,
    logo: bool,
}

#[derive(Clone, Debug)]
struct Layer {
    raster: (i32, i32),
    opaque: bool,
    revision: Option<Revision>,
    buffer: MemoryRenderBuffer,
    focus: Option<focus_sheen::Area>,
}

impl Layer {
    fn new(raster: (i32, i32), opaque: bool) -> Self {
        let buffer = MemoryRenderBuffer::new(
            Fourcc::Argb8888,
            raster,
            1,
            Transform::Normal,
            opaque.then(|| vec![Rectangle::from_size(raster.into())]),
        );
        Self {
            raster,
            opaque,
            revision: None,
            buffer,
            focus: None,
        }
    }

    fn upload(
        &mut self,
        rev: Revision,
        paint: impl FnOnce(&Context) -> Result<(), cairo::Error>,
    ) -> Result<(), cairo::Error> {
        if self.revision == Some(rev) {
            return Ok(());
        }
        let (width, height) = self.raster;
        let stride = Format::ARgb32.stride_for_width(width as u32)?;
        let mut focus = None;
        self.buffer.render().draw(|pixels| {
            debug_assert_eq!(pixels.len(), stride as usize * height as usize);
            // Cairo and its context are dropped before the draw closure releases
            // the mutable buffer. Neither is returned or stored by the painter.
            let surface = unsafe {
                ImageSurface::create_for_data_unsafe(
                    pixels.as_mut_ptr(),
                    Format::ARgb32,
                    width,
                    height,
                    stride,
                )?
            };
            let cr = Context::new(&surface)?;
            if !self.opaque {
                cr.set_operator(Operator::Clear);
                cr.paint()?;
                cr.set_operator(Operator::Over);
            }
            focus = focus_sheen::paint_with_focus(&cr, paint)?;
            surface.flush();
            Ok::<_, cairo::Error>(vec![Rectangle::from_size(self.raster.into())])
        })?;
        self.revision = Some(rev);
        self.focus = focus;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
struct Region {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

fn raster_size(region: Region, divisor: f64) -> (i32, i32) {
    (
        (f64::from(region.width) / divisor).ceil().max(1.0) as i32,
        (f64::from(region.height) / divisor).ceil().max(1.0) as i32,
    )
}

#[derive(Clone, Copy)]
struct PlacedFocus {
    area: focus_sheen::Area,
    index: usize,
    opacity: f64,
}

#[derive(Clone, Copy)]
struct Output<'a> {
    width: i32,
    height: i32,
    scale: f64,
    focus: Option<&'a Cell<Option<PlacedFocus>>>,
}

impl Output<'_> {
    fn mark_focus(self, focus: PlacedFocus) {
        if let Some(target) = self.focus {
            if target.get().is_none() {
                target.set(Some(focus));
            }
        }
    }

    // Keep every source pixel visible in the center crop. The renderer scales
    // this texture to the output during the fade, without first upscaling it
    // on the CPU and transferring those extra pixels.
    fn backdrop_divisor(self, art: Option<&ImageSurface>) -> f64 {
        art.map_or(1.0, |art| {
            (f64::from(self.width) / f64::from(art.width()))
                .max(f64::from(self.height) / f64::from(art.height()))
                .max(1.0)
        })
    }

    fn band(self, y: f64, bottom: f64) -> Region {
        self.region(0.0, y, DESIGN_WIDTH, bottom)
    }

    fn region(self, x: f64, y: f64, right: f64, bottom: f64) -> Region {
        let factor = f64::from(self.width) / DESIGN_WIDTH;
        let left = (x * factor).floor().clamp(0.0, f64::from(self.width - 1)) as i32;
        let top = (y * factor).floor().clamp(0.0, f64::from(self.height - 1)) as i32;
        let right = (right * factor)
            .ceil()
            .clamp(f64::from(left + 1), f64::from(self.width)) as i32;
        let bottom = (bottom * factor)
            .ceil()
            .clamp(f64::from(top + 1), f64::from(self.height)) as i32;
        Region {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        }
    }

    fn add<R>(
        self,
        elements: &mut Vec<CustomRenderElements<R>>,
        renderer: &mut R,
        slot: &mut Option<Layer>,
        region: Region,
        divisor: impl Into<f64>,
        opaque: bool,
        rev: Revision,
        alpha: f64,
        offset: f64,
        paint: impl FnOnce(&Context) -> Result<(), cairo::Error>,
    ) where
        R: Renderer + ImportAll + ImportMem,
        R::TextureId: Clone + Send + 'static,
    {
        if alpha <= 0.0 {
            return;
        }
        let raster = raster_size(region, divisor.into());
        let layer = match slot {
            Some(layer) if layer.raster == raster && layer.opaque == opaque => layer,
            _ => slot.insert(Layer::new(raster, opaque)),
        };
        if let Err(error) = layer.upload(rev, |cr| {
            let factor = f64::from(self.width) / DESIGN_WIDTH;
            cr.scale(
                f64::from(raster.0) / f64::from(region.width),
                f64::from(raster.1) / f64::from(region.height),
            );
            cr.translate(-f64::from(region.x), -f64::from(region.y));
            cr.scale(factor, factor);
            paint(cr)
        }) {
            tracing::warn!(%error, "Could not paint Home texture");
            return;
        }
        let at_y = f64::from(region.y) + offset * f64::from(self.width) / DESIGN_WIDTH;
        let covers_edges = region.width == self.width && region.y + region.height == self.height
            && offset == 0.0;
        self.add_element(
            elements,
            renderer,
            layer,
            (f64::from(region.x), at_y),
            (f64::from(region.width), f64::from(region.height)),
            alpha,
            covers_edges,
            None,
        );
    }

    fn add_element<R>(
        self,
        elements: &mut Vec<CustomRenderElements<R>>,
        renderer: &mut R,
        layer: &Layer,
        at: (f64, f64),
        extent: (f64, f64),
        alpha: f64,
        covers_edges: bool,
        source: Option<Rectangle<f64, Logical>>,
    ) where
        R: Renderer + ImportAll + ImportMem,
        R::TextureId: Clone + Send + 'static,
    {
        let logical = |pixels: f64| {
            let size = pixels / self.scale;
            // Round viewport-spanning bands up so fractional scale can't leave a seam.
            if covers_edges {
                size.ceil() as i32
            } else {
                (size.round() as i32).max(1)
            }
        };
        let size = Size::<i32, Logical>::from((logical(extent.0), logical(extent.1)));
        let (w, h) = layer.raster;
        let element = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            at,
            &layer.buffer,
            Some(alpha as f32),
            source.or_else(|| Some(Rectangle::from_size((f64::from(w), f64::from(h)).into()))),
            Some(size),
            Kind::Unspecified,
        );
        match element {
            Ok(element) => {
                if let Some(area) = layer.focus.filter(|_| source.is_none() && self.focus.is_some()) {
                    let units = DESIGN_WIDTH / f64::from(self.width);
                    let area = area.map((at.0 * units, at.1 * units), (
                        extent.0 * units / f64::from(w), extent.1 * units / f64::from(h),
                    ));
                    self.mark_focus(PlacedFocus { area, index: elements.len(), opacity: alpha });
                }
                elements.push(CustomRenderElements::Home(element));
            }
            Err(error) => tracing::warn!(?error, "Could not upload Home texture"),
        }
    }
}

fn lru<K: PartialEq>(
    cache: &mut VecDeque<(K, Option<Layer>)>,
    key: K,
    capacity: usize,
) -> &mut Option<Layer> {
    let layer = cache.iter().position(|(candidate, _)| *candidate == key)
        .and_then(|index| cache.remove(index))
        .and_then(|(_, layer)| layer);
    cache.push_front((key, layer));
    cache.truncate(capacity);
    &mut cache.front_mut().unwrap().1
}

impl Scene {
    pub(super) fn invalidate_welcome_cards(&mut self) {
        self.welcome_cards = None;
    }

    pub(super) fn invalidate_games(&mut self) {
        self.invalidate_welcome_cards();
        self.carousel_tiles[0].clear();
        self.carousel_title = None;
        self.details_cache.retain(|(key, _)| key.page != Page::Games);
        self.hero_cache.clear();
        self.current_tile = None;
        self.outgoing_tile = None;
    }

    pub(super) fn invalidate_apps(&mut self) {
        self.carousel_tiles[1].clear();
        self.details_cache.retain(|(key, _)| key.page != Page::Apps);
        self.current_tile = None;
        self.outgoing_tile = None;
    }

    pub(super) fn render<R>(
        &mut self,
        home: &mut Home,
        renderer: &mut R,
        size: (i32, i32),
        scale: f64,
        now: Instant,
        time: &str,
        minute: u64,
    ) -> Vec<CustomRenderElements<R>>
    where
        R: Renderer + ImportAll + ImportMem,
        R::TextureId: Clone + Send + 'static,
    {
        let phase = home.focus_sheen_phase(now);
        let focus = Cell::new(None);
        let output = Output {
            width: size.0,
            height: size.1,
            scale,
            focus: phase.map(|_| &focus),
        };
        let layout = Layout {
            height: DESIGN_WIDTH * f64::from(size.1) / f64::from(size.0),
        };
        let mut elements = self.render_scene(home, renderer, output, layout, now, time, minute);
        if let (Some(phase), Some(focus)) = (phase, focus.get()) {
            let Rect(x, y, w, h) = focus.area.bounds;
            let Rect(left, top, width, height) = focus.area.clip;
            let bounds = output.region(x.max(left), y.max(top), (x + w).min(left + width), (y + h).min(top + height));
            let mut sheen = Vec::with_capacity(1);
            output.add(
                &mut sheen, renderer, &mut self.focus_sheen, bounds, 1, false,
                Revision { frame: Some(now), ..Revision::fixed(home.version, 0) },
                1., 0., |cr| focus_sheen::paint(cr, focus.area, phase, focus.opacity),
            );
            if let Some(sheen) = sheen.pop() {
                elements.insert(focus.index.min(elements.len()), sheen);
            }
        }
        elements
    }

    fn render_scene<R>(
        &mut self,
        home: &mut Home,
        renderer: &mut R,
        output: Output<'_>,
        layout: Layout,
        now: Instant,
        time: &str,
        minute: u64,
    ) -> Vec<CustomRenderElements<R>>
    where
        R: Renderer + ImportAll + ImportMem,
        R::TextureId: Clone + Send + 'static,
    {
        let size = (output.width, output.height);
        let scale = output.scale;
        let whole = output.band(0.0, layout.height);
        let mut elements = Vec::with_capacity(5);
        if let Some((notice, alpha)) = home.status.volume_at(now) {
            use super::status::VolumeNotice;
            let x = DESIGN_WIDTH - VolumeNotice::WIDTH - 54.;
            let y = layout.y(115.);
            let bounds = output.region(x, y, x + VolumeNotice::WIDTH, y + VolumeNotice::HEIGHT);
            output.add(
                &mut elements, renderer, &mut self.volume_notice, bounds, 1, false,
                Revision::fixed(u64::from(notice.percent), u64::from(notice.muted)),
                if home.reduced_motion { 1. } else { alpha }, 0.,
                |cr| notice.paint(cr, x, y),
            );
        }
        if let Some((notice, alpha)) = home.status.capture_at(now) {
            use super::CaptureNotice;
            let x = (DESIGN_WIDTH - CaptureNotice::WIDTH) / 2.0;
            let y = layout.y(50.0);
            let bounds = output.region(x, y, x + CaptureNotice::WIDTH, y + CaptureNotice::HEIGHT);
            output.add(
                &mut elements, renderer, &mut self.capture_notice, bounds, 1, false,
                Revision::fixed(notice as u64, 0), if home.reduced_motion { 1.0 } else { alpha }, 0.0,
                |cr| notice.paint(cr, x, y),
            );
        }
        if !home.uses_keyboard() && home.launch.is_none() {
            return elements;
        }
        let intro = home.intro_at(now);
        let version = home.version;

        if let Some((serial, width)) = home.launch_cover_clip(now, size.0) {
            let mut cover = Vec::with_capacity(1);
            let art = home.launch_art();
            output.add(
                &mut cover,
                renderer,
                &mut self.launch_cover,
                whole,
                output.backdrop_divisor(art.as_ref()),
                true,
                Revision::fixed(serial, u64::from(art.is_some())),
                1.0,
                0.0,
                |cr| visual::paint_launch_cover(cr, layout, art.as_ref()),
            );
            if let Some(CustomRenderElements::Home(element)) = cover.pop() {
                let crop = Rectangle::from_size((width, size.1).into());
                if let Some(element) = CropRenderElement::from_element(element, scale, crop) {
                    elements.push(CustomRenderElements::Cover(element));
                }
            }
            if !home.visible {
                return elements;
            }
        } else {
            self.launch_cover = None;
        }

        if let Some((alpha, id)) = home.status.opacity(now).filter(|_| !home.do_not_disturb) {
            let alpha = if home.reduced_motion { 1.0 } else { alpha };
            let bounds = output.region(2585.0, layout.y(207.0) - 2.0, 2840.0, layout.y(220.0) + 265.0);
            output.add(
                &mut elements,
                renderer,
                &mut self.notices,
                bounds,
                1,
                false,
                Revision::fixed(id, home.status.revision),
                alpha,
                0.0,
                |cr| home.paint_peripherals(cr, layout),
            );
        }
        let control_open = home.overlay == Overlay::Control;
        if control_open {
            let progress = home.control_progress(now);
            if home.has_control_panel() {
                let panel = output.region(480.0, home.panel_top(layout), 2340.0, layout.y(1577.0));
                output.add(
                    &mut elements,
                    renderer,
                    &mut self.control_panel,
                    panel,
                    1,
                    false,
                    Revision::fixed(version, 0),
                    progress,
                    layout.y(34.0) * (1.0 - progress),
                    |cr| home.paint_control_panel(cr, layout),
                );
            }
            let dock = output.band(layout.control_top(home.control_power.is_some()), layout.height);
            output.add(
                &mut elements,
                renderer,
                &mut self.control,
                dock,
                1,
                false,
                Revision::fixed(version, 0),
                progress,
                layout.y(22.0) * (1.0 - progress),
                |cr| home.paint_control(cr, layout),
            );
            output.add(
                &mut elements,
                renderer,
                &mut self.control_scrim,
                output.band(layout.control_scrim_top(), layout.height),
                1,
                false,
                Revision::fixed(0, 0),
                1.0,
                0.0,
                |cr| home.paint_control_scrim(cr, layout),
            );
            // Cache only the perimeter so the clear center needs no blending.
            for (slot, edge) in self.control_vignette.iter_mut().zip(VignetteEdge::ALL) {
                let Rect(x, y, w, h) = edge.bounds(layout);
                output.add(
                    &mut elements,
                    renderer,
                    slot,
                    output.region(x, y, x + w, y + h),
                    2,
                    false,
                    Revision::fixed(0, 0),
                    progress,
                    0.0,
                    |cr| edge.paint(cr, layout),
                );
            }
            if !home.visible {
                return elements;
            }
        }

        let output = if control_open { Output { focus: None, ..output } } else { output };

        if let Some(elapsed) = intro
            .filter(|_| !control_open)
            .and_then(|phase| phase.welcome)
        {
            self.render_welcome(
                home,
                renderer,
                &mut elements,
                output,
                layout,
                whole,
                elapsed,
            );
            return elements;
        }

        if home.visible && home.overlay == Overlay::Hubs {
            let progress = home.hub_progress(now);
            output.add(
                &mut elements,
                renderer,
                &mut self.panels,
                whole,
                1,
                false,
                Revision::fixed(version, 0),
                progress,
                layout.y(24.0) * (1.0 - progress),
                |cr| home.paint_hubs(cr, layout),
            );
            output.add(
                &mut elements,
                renderer,
                &mut self.hub_background,
                whole,
                output.backdrop_divisor(None),
                true,
                Revision::fixed(0, 0),
                1.0,
                0.0,
                |cr| home.paint_warm_gradient(cr, layout),
            );
            return elements;
        }

        if home.library.open && matches!(home.overlay, Overlay::None | Overlay::Control)
            && home.notice.is_none()
        {
            self.render_library(home, renderer, &mut elements, output, layout, whole, now, time, minute);
            return elements;
        }
        if !home.library.open {
            self.library_tiles.clear();
            self.library_focus = None;
            self.focused_apps.clear();
            self.library_heading = None;
        }

        if home.visible && home.page == Page::Settings
            && matches!(home.overlay, Overlay::None | Overlay::Control) && home.notice.is_none()
        {
            self.render_settings(home, renderer, &mut elements, output, layout, now, time, minute);
            output.add(
                &mut elements, renderer, &mut self.hub_background, whole, 1, true,
                Revision::fixed(0, 0), 1., 0.,
                |cr| home.paint_warm_gradient(cr, layout),
            );
            return elements;
        }
        if home.page != Page::Settings && self.settings.snapshot.is_some() {
            self.settings = Default::default();
        }

        if !home.visible
            || (!control_open && home.overlay != Overlay::None)
            || home.page == Page::Settings
            || home.notice.is_some()
        {
            output.add(
                &mut elements,
                renderer,
                &mut self.panels,
                whole,
                1,
                home.visible,
                Revision::fixed(version, minute),
                1.0,
                0.0,
                |cr| home.paint_full(cr, layout, time, now),
            );
            return elements;
        }

        self.panels = None;
        self.welcome_word = None;
        self.welcome_particles.clear();
        let header = intro.map_or(1.0, |phase| phase.header);
        let info = intro.map_or(1.0, |phase| phase.info);
        let entrance = intro.and_then(|phase| phase.entrance);
        let moving = entrance.is_some()
            || home
                .carousel_motion
                .as_ref()
                .is_some_and(|motion| motion.travelling(now));
        output.add(
            &mut elements,
            renderer,
            &mut self.header,
            output.band(0.0, layout.y(181.0)),
            1,
            false,
            Revision::fixed(home.header_revision(), minute),
            header,
            0.0,
            |cr| home.paint_header(cr, layout, time),
        );
        let index = home.selected();
        let selection = (home.page, index);
        let progress = home.carousel_motion.as_ref().map_or(1.0, |motion| {
            if home.page == Page::Games { motion.backdrop_progress(now) } else { motion.detail_progress(now) }
        });
        if self.current_tile.as_ref().is_some_and(|tile| tile.selection != selection) {
            let last = self.current_tile.take();
            if self.outgoing_tile.is_none() || self.last_blend >= 0.5 {
                self.outgoing_tile = last;
            }
        }
        if progress >= 1.0 || self.outgoing_tile.as_ref().is_some_and(|tile| {
            tile.selection.0 != home.page || tile.selection == selection
        }) {
            self.outgoing_tile = None;
        }
        let blend = if self.outgoing_tile.is_some() { progress } else { 1.0 };
        self.last_blend = blend;
        let opacity = info * blend;
        let offset = if control_open { 0.0 } else { layout.y(27.0) * (1.0 - info) };
        let mut details = [None, None, None];
        if let Some((left, top, right, logo)) =
            (opacity > 0.0).then(|| home.info_bounds(layout)).flatten()
        {
            let key = DetailKey {
                page: home.page,
                index,
                focus: home.action_focus,
                running: home.carousel_entry(index).is_some_and(|entry| home.running_games.contains(&entry.id)),
                contrast: home.high_contrast,
                logo,
            };
            let slot = lru(&mut self.details_cache, key, 4);
            let bounds = output.region(left, top, right, layout.home_controls_bottom() + layout.y(5.0));
            output.add(
                &mut elements,
                renderer,
                slot,
                bounds,
                1,
                false,
                Revision::fixed(0, 0),
                opacity,
                offset,
                |cr| home.paint_info(cr, layout),
            );
            details[0] = slot.clone().map(|layer| (layer, bounds));
        }
        if opacity > 0.0 {
            if home.welcome_selected() {
                if let Some((index, rect @ Rect(x, y, w, h))) = home.welcome_focus_rect(layout) {
                    let bounds = output.region(x - 12., y - 12., x + w + 12., y + h + 12.);
                    output.add(
                        &mut elements, renderer, &mut self.welcome_focus, bounds, 1, false,
                        Revision::fixed(index as u64, u64::from(home.high_contrast)),
                        opacity, offset, |cr| home.paint_welcome_focus(cr, rect),
                    );
                    details[1] = self.welcome_focus.clone().map(|layer| (layer, bounds));
                }
                let bounds = output.band(layout.y(795.0), layout.height);
                output.add(
                    &mut elements, renderer, &mut self.welcome_cards, bounds, 1, false,
                    Revision::fixed(0, 0), opacity, offset,
                    |cr| home.paint_welcome_cards(cr, layout),
                );
                details[2] = self.welcome_cards.clone().map(|layer| (layer, bounds));
            } else if let Some(achievements) = home.carousel_achievement_progress() {
                let Rect(x, y, w, h) = Home::carousel_achievement_rect(layout);
                let bounds = output.region(x, y, x + w, y + h);
                // Distinct values need distinct buffers while both cards are visible.
                let slot = lru(&mut self.carousel_achievements, (achievements, home.high_contrast), 2);
                output.add(
                    &mut elements, renderer, slot, bounds, 1, false, Revision::fixed(0, 0),
                    opacity, offset, |cr| home.paint_carousel_achievements(cr, layout, achievements),
                );
                details[1] = slot.clone().map(|layer| (layer, bounds));
            }
        }
        if let Some(previous) = &self.outgoing_tile {
            for (layer, region) in previous.details.iter().flatten() {
                Output { focus: None, ..output }.add_element(
                    &mut elements, renderer, layer,
                    (f64::from(region.x), f64::from(region.y) + offset * f64::from(output.width) / DESIGN_WIDTH),
                    (f64::from(region.width), f64::from(region.height)),
                    info * (1.0 - blend), false, None,
                );
            }
        }
        self.render_carousel(
            home,
            renderer,
            &mut elements,
            output,
            layout,
            now,
            entrance,
            moving,
        );
        if let Some(previous) = &self.outgoing_tile {
            if home.page == Page::Games || blend == 0.0 {
                output.add_element(
                    &mut elements, renderer, &previous.backdrop, (0.0, 0.0),
                    (f64::from(whole.width), f64::from(whole.height)),
                    1.0 - blend, true, None,
                );
            }
            if blend == 0.0 {
                return elements;
            }
        }
        let backdrop = if home.welcome_selected() {
            let wallpaper = home.welcome_wallpaper();
            let divisor = wallpaper.as_ref().map_or(2.0, |art| output.backdrop_divisor(Some(art)));
            output.add(
                &mut elements, renderer, &mut self.welcome_backdrop, whole, divisor, true,
                Revision::fixed(home.welcome_theme(), u64::from(wallpaper.is_some())),
                1.0, 0.0,
                |cr| home.paint_welcome_backdrop(cr, layout, wallpaper.as_ref()),
            );
            self.welcome_backdrop.as_ref()
        } else {
            let (background, hero) = home.background_art();
            let divisor = output.backdrop_divisor(background.as_ref());
            let slot = if hero {
                // Retain neighboring art for the fade, with a smaller cache at 4K.
                let large = raster_size(whole, divisor);
                let capacity = if large.0 * large.1 > 3_000_000 { 2 } else { 3 };
                lru(&mut self.hero_cache, home.game, capacity)
            } else {
                &mut self.background
            };
            output.add(
                &mut elements, renderer, slot, whole, divisor, true,
                Revision::fixed(1, u64::from(background.is_some())),
                1.0, 0.0,
                |cr| home.paint_background_art(cr, layout, background.as_ref(), hero),
            );
            slot.as_ref()
        };
        self.current_tile = backdrop.cloned().map(|backdrop| PresentedTile { selection, backdrop, details });
        elements
    }

    fn render_welcome<R>(
        &mut self,
        home: &mut Home,
        renderer: &mut R,
        elements: &mut Vec<CustomRenderElements<R>>,
        output: Output<'_>,
        layout: Layout,
        whole: Region,
        elapsed: f64,
    ) where
        R: Renderer + ImportAll + ImportMem,
        R::TextureId: Clone + Send + 'static,
    {
        let factor = f64::from(output.width) / DESIGN_WIDTH;
        self.welcome_particles
            .resize_with(home.particles.len(), Default::default);
        let particle_time = home.intro.particle_time(elapsed);
        for (index, particle, x, y, alpha) in
            visual::visible_particles(layout, particle_time, &home.particles)
        {
            let alpha = alpha * home.intro.particle_opacity(index, elapsed);
            if alpha <= 0.0 {
                continue;
            }
            let x = x * factor;
            let y = y * factor;
            let radius = particle.extent() * factor + 1.0;
            if x + radius < 0.0
                || y + radius < 0.0
                || x - radius >= f64::from(output.width)
                || y - radius >= f64::from(output.height)
            {
                continue;
            }
            let logical = (radius * 2.0 / output.scale).ceil().max(1.0) as i32;
            let physical = f64::from(logical) * output.scale;
            let side = physical.ceil() as i32 + 4;
            let center = f64::from(side) / 2.0;
            let layer = match &mut self.welcome_particles[index] {
                Some(layer) if layer.raster == (side, side) => layer,
                slot => slot.insert(Layer::new((side, side), false)),
            };
            if let Err(error) = layer.upload(Revision::fixed(0, 0), |cr| {
                cr.translate(center, center);
                cr.scale(factor, factor);
                particle.paint(cr, 0.0, 0.0, 1.0)
            }) {
                tracing::warn!(%error, "Could not paint Welcome particle");
                continue;
            }
            let left = (x - physical / 2.0).round();
            let top = (y - physical / 2.0).round();
            // Move sampling within the padded sprite so tiny particles retain
            // subpixel movement on every output scale.
            let from = Rectangle::new(
                (center + left - x, center + top - y).into(),
                (physical.round(), physical.round()).into(),
            );
            match MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                (left, top),
                &layer.buffer,
                Some(alpha as f32),
                Some(from),
                Some((logical, logical).into()),
                Kind::Unspecified,
            ) {
                Ok(element) => elements.push(CustomRenderElements::Home(element)),
                Err(error) => tracing::warn!(?error, "Could not upload Welcome particle"),
            }
        }
        let reveal = visual::welcome_reveal(elapsed);
        if reveal > 0.0 {
            let count = elements.len();
            let bounds = &mut self.welcome_word_bounds;
            let band = output.band(layout.height * 0.42, layout.height * 0.58);
            output.add(
                elements,
                renderer,
                &mut self.welcome_word,
                band,
                1,
                false,
                Revision::fixed(0, 0),
                1.0,
                0.0,
                |cr| {
                    *bounds = visual::paint_welcome_word(cr, layout, 5.0)?;
                    Ok(())
                },
            );
            if elements.len() > count {
                if let Some(CustomRenderElements::Home(word)) = elements.pop() {
                    let edge = (bounds.0 + bounds.1 * reveal) * factor;
                    let right = edge.floor() as i32;
                    let crop = Rectangle::from_size((right, output.height).into());
                    if let Some(word) = CropRenderElement::from_element(Wrap::from(word), output.scale, crop)
                    {
                        elements.push(CustomRenderElements::HomeClip(word));
                    }
                    // Blend the last column so the reveal moves smoothly even
                    // when the words advance by less than one pixel per refresh.
                    let fraction = edge.fract();
                    if reveal < 1.0 && fraction > 0.0 {
                        if let Some(layer) = &self.welcome_word {
                            let count = elements.len();
                            output.add_element(
                                elements,
                                renderer,
                                layer,
                                (f64::from(band.x), f64::from(band.y)),
                                (f64::from(band.width), f64::from(band.height)),
                                fraction,
                                false,
                                None,
                            );
                            if elements.len() > count {
                                if let Some(CustomRenderElements::Home(word)) = elements.pop() {
                                    let strip = Rectangle::new((right, 0).into(), (1, output.height).into());
                                    if let Some(word) =
                                        CropRenderElement::from_element(Wrap::from(word), output.scale, strip)
                                    {
                                        elements.push(CustomRenderElements::HomeClip(word));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        output.add(
            elements,
            renderer,
            &mut self.hub_background,
            whole,
            1,
            true,
            Revision::fixed(0, 0),
            1.0,
            0.0,
            |cr| home.paint_warm_gradient(cr, layout),
        );
    }

    fn render_library<R>(
        &mut self,
        home: &mut Home,
        renderer: &mut R,
        elements: &mut Vec<CustomRenderElements<R>>,
        output: Output<'_>,
        layout: Layout,
        whole: Region,
        now: Instant,
        time: &str,
        minute: u64,
    ) where
        R: Renderer + ImportAll + ImportMem,
        R::TextureId: Clone + Send + 'static,
    {
        let grid = Grid::new(layout, home.page);
        let count = home.library_entries().len();
        let offset = home.library.offset;
        let library_revision = home.library.revision;
        let games = home.page == Page::Games;
        let factor = f64::from(output.width) / DESIGN_WIDTH;
        let side = (grid.size() * factor).round().max(1.0) as i32;
        let crop_top = (grid.top * factor).round() as i32;
        let viewport = Rectangle::new((0, crop_top).into(), (output.width, output.height - crop_top).into());

        output.add(
            elements, renderer, &mut self.header, output.band(0.0, grid.top), 1, false,
            Revision::fixed(home.header_revision(), minute), 1.0, 0.0,
            |cr| home.paint_header(cr, layout, time),
        );
        let heading_height = layout.y(if count == 0 { 340.0 } else { 200.0 });
        if (games || count == 0) && offset < heading_height {
            output.add(
                elements, renderer, &mut self.library_heading,
                output.band(grid.top, grid.top + heading_height), 1, false,
                Revision::fixed((count as u64) << 1 | u64::from(games), offset.to_bits()), 1.0, 0.0,
                |cr| {
                    home.paint_library_heading(cr, grid);
                    Ok(())
                },
            );
        }
        let visible = grid.visible(count, offset);
        self.library_tiles.retain(|index, _| visible.contains(index));
        for index in visible {
            let alpha = home.library.opacity(now, index, games);
            if alpha <= 0.0 {
                continue;
            }
            let focused = index == home.library.selected && home.header_focus.is_none();
            let Rect(x, y, _, _) = grid.cell(index, offset);
            let at = ((x * factor).round(), (y * factor).round());
            let extent = (f64::from(side), f64::from(side));
            let cell = Rect(0.0, 0.0, grid.size(), grid.size());
            let mut place = |layer: &Layer| {
                let last = elements.len();
                output.add_element(elements, renderer, layer, at, extent, alpha, false, None);
                if elements.len() == last {
                    return;
                }
                if let Some(target) = output.focus {
                    if let Some(mut focus) = target.get().filter(|focus| focus.index == last) {
                        let Rect(x, y, w, h) = focus.area.clip;
                        let top = y.max(grid.top);
                        focus.area.clip = Rect(x, top, w, (y + h - top).max(0.));
                        target.set((focus.area.clip.3 > 0.).then_some(focus));
                    }
                }
                if let Some(CustomRenderElements::Home(tile)) = elements.pop() {
                    if let Some(tile) = CropRenderElement::from_element(Wrap::from(tile), output.scale, viewport) {
                        elements.push(CustomRenderElements::HomeClip(tile));
                    }
                }
            };
            if games && focused {
                let ring = self.library_focus.get_or_insert_with(|| Layer::new((side, side), false));
                match ring.upload(Revision::fixed(u64::from(home.high_contrast), 0), |cr| {
                    cr.scale(f64::from(side) / grid.size(), f64::from(side) / grid.size());
                    home.paint_game_library_focus(cr, grid, cell)
                }) {
                    Ok(()) => place(ring),
                    Err(error) => tracing::warn!(%error, "Could not paint library focus ring"),
                }
            }
            let focused_app = !games && focused;
            let layer = if focused_app {
                // Apps tint the entire focused tile. Keep a few recent variants for reversals.
                lru(&mut self.focused_apps, index, 3).get_or_insert_with(|| Layer::new((side, side), false))
            } else {
                self.library_tiles.entry(index).or_insert_with(|| Layer::new((side, side), false))
            };
            if layer.revision == Some(Revision::fixed(library_revision, 1)) {
                place(layer);
                continue;
            }
            let art_path = home.library_entries()[index].image.clone();
            let art = art_path.as_deref().and_then(|path| home.art(path));
            if let Err(error) = layer.upload(Revision::fixed(library_revision, u64::from(art.is_some())), |cr| {
                cr.scale(f64::from(side) / grid.size(), f64::from(side) / grid.size());
                home.paint_library_cell(cr, grid, cell, &home.library_entries()[index], art.as_ref(), focused_app)
            }) {
                tracing::warn!(%error, "Could not paint library tile");
            } else {
                place(layer);
            }
        }
        let (background, shade) = home.library_background();
        output.add(
            elements, renderer, &mut self.background, whole, output.backdrop_divisor(background.as_ref()), true,
            Revision::fixed(1, u64::from(background.is_some())), 1.0, 0.0,
            |cr| home.paint_background_art(cr, layout, background.as_ref(), shade),
        );
    }

    fn render_carousel<R>(
        &mut self,
        home: &mut Home,
        renderer: &mut R,
        elements: &mut Vec<CustomRenderElements<R>>,
        output: Output<'_>,
        layout: Layout,
        now: Instant,
        entrance: Option<f64>,
        moving: bool,
    ) where
        R: Renderer + ImportAll + ImportMem,
        R::TextureId: Clone + Send + 'static,
    {
        let count = home.carousel_count();
        let pose = home.carousel_pose(now);
        let factor = f64::from(output.width) / DESIGN_WIDTH;
        let ring_visible = home.action_focus == 0 && home.header_focus.is_none();
        let phase = home.carousel_orbit(now);
        let page = usize::from(home.page == Page::Apps);
        let cache = &mut self.carousel_tiles[page];
        cache.resize_with(count + 1, Default::default);
        let base = SELECTED;
        let side = ((base * factor).round() as i32).max(1);
        // Reuse the tile artwork as it scales. Keep game titles in their own
        // cached layer so the moving focus border does not redraw the text.
        let layer_start = elements.len();
        let mut focus_tiles = Vec::new();
        for (index, rect @ Rect(x, y, size, _), grow) in layout.tiles(pose, count, entrance) {
            if ring_visible && index == home.selected() {
                output.mark_focus(PlacedFocus {
                    area: focus_sheen::Area {
                        bounds: rect,
                        radius: 34.,
                        clip: Rect(0., 0., DESIGN_WIDTH, layout.height),
                    },
                    index: layer_start,
                    opacity: grow,
                });
            }
            let entry = home.carousel_entry(index);
            if home.page == Page::Games && index == home.selected() {
                if let Some(game) = entry.filter(|entry| !entry.id.is_empty()) {
                    let (x, y, alpha) = visual::carousel_title_position(rect, grow);
                    if alpha > 0.0 {
                        let width = (visual::CAROUSEL_TITLE_WIDTH * factor).ceil() as i32;
                        let height = (visual::CAROUSEL_TITLE_HEIGHT * factor).ceil() as i32;
                        let layer = self.carousel_title.get_or_insert_with(|| Layer::new((width, height), false));
                        match layer.upload(Revision::fixed(index as u64, 0), |cr| {
                            cr.scale(factor, factor);
                            visual::paint_carousel_title(cr, &game.label, (0.0, 0.0), 1.0);
                            Ok(())
                        }) {
                            Ok(()) => output.add_element(
                                elements, renderer, layer, (x * factor, y * factor),
                                (f64::from(width), f64::from(height)), alpha, false, None,
                            ),
                            Err(error) => tracing::warn!(%error, "Could not paint carousel title"),
                        }
                    }
                }
            }
            // On rapid reversals several tiles can retain tiny amounts of
            // growth long after their focus stroke has become invisible.
            if ring_visible && grow > 0.01 {
                focus_tiles.push((index, rect, grow));
                if entry.is_none() {
                    continue;
                }
            }
            let layer = cache[index].get_or_insert_with(|| Layer::new((side + 4, side + 4), false));
            let art_ready = layer.revision == Some(Revision::fixed(1, 0)) || match entry {
                Some(entry) if entry.image.is_none() => true,
                entry => {
                    let icon = entry.and_then(|entry| entry.image.clone())
                        .unwrap_or_else(|| home.asset("icons/game-library.png"));
                    home.art(&icon).is_some()
                }
            };
            if let Err(error) = layer.upload(Revision::fixed(u64::from(art_ready), 0), |cr| {
                cr.translate(2.0, 2.0);
                cr.scale(f64::from(side) / base, f64::from(side) / base);
                let entry = home.carousel_entry(index).cloned();
                home.paint_tile_body(cr, Rect(0.0, 0.0, base, base), entry.as_ref(), 0.0)
            }) {
                tracing::warn!(%error, "Could not paint carousel tile");
                continue;
            }
            let (x, y, extent) = (x * factor, y * factor, size * factor);
            let (left, top) = (x.round(), y.round());
            // Match the physical destination produced by add_element. Adjust
            // both source edges so rounding the destination does not stretch
            // the artwork by a pixel on alternating frames.
            let logical_side = (extent / output.scale).round().max(1.0);
            let physical_side = (logical_side * output.scale).round();
            let texels_per_pixel = f64::from(side) / extent;
            let sample_edge = |delta: f64| (delta * texels_per_pixel).clamp(-1.5, 1.5);
            let source_left = 2.0 + sample_edge(left - x);
            let source_top = 2.0 + sample_edge(top - y);
            let source_right = 2.0 + f64::from(side) + sample_edge(left + physical_side - x - extent);
            let source_bottom = 2.0 + f64::from(side) + sample_edge(top + physical_side - y - extent);
            let source = Rectangle::new(
                (source_left, source_top).into(),
                (source_right - source_left, source_bottom - source_top).into(),
            );
            output.add_element(
                elements,
                renderer,
                layer,
                (left, top),
                (extent, extent),
                1.0,
                false,
                Some(source),
            );
        }
        let Some((_, Rect(x, y, size, _), _)) = focus_tiles.first().copied() else {
            return;
        };
        let (left, top, right, bottom) = focus_tiles.iter().skip(1).fold(
            (x, y, x + size, y + size),
            |(left, top, right, bottom), (_, Rect(x, y, size, _), _)| {
                (left.min(*x), top.min(*y), right.max(x + size), bottom.max(y + size))
            },
        );
        // Only the Apps carousel draws a caption underneath the focus ring.
        let (margin, below) = if home.page == Page::Apps { (80.0, 68.0) } else { (16.0, 16.0) };
        let mut region = output.region(left - margin, top - 16.0, right + margin, bottom + below);
        let aligned_width = ((region.width + 127) / 128 * 128).min(output.width);
        region.x = region.x.min(output.width - aligned_width);
        region.width = aligned_width;
        let aligned_height = ((region.height + 63) / 64 * 64).min(output.height);
        region.y = region.y.min(output.height - aligned_height);
        region.height = aligned_height;
        let focus_start = elements.len();
        output.add(
            elements,
            renderer,
            &mut self.carousel_focus,
            region,
            1,
            false,
            Revision {
                state: home.version,
                frame: moving.then_some(now),
                detail: home.art_revision.rotate_left(16) ^ phase.unwrap_or_default(),
            },
            1.0,
            0.0,
            |cr| {
                for (index, rect, ring) in focus_tiles {
                    if home.carousel_entry(index).is_none() {
                        home.paint_tile_body(cr, rect, None, ring)?;
                    }
                    home.paint_tile_focus(cr, rect, home.carousel_entry(index), ring, phase)?;
                }
                Ok(())
            },
        );
        elements[layer_start..].rotate_left(focus_start - layer_start);
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use smithay::{backend::renderer::{element::Element, pixman::PixmanRenderer}, input::keyboard::Keysym};
    use std::time::Duration;

    #[test]
    fn welcome_focus_reuses_card_pixels_until_the_data_changes() {
        let mut home = Home::new();
        home.intro.done = true;
        home.intro.notices = false;
        let now = Instant::now();
        let mut renderer = PixmanRenderer::new().unwrap();
        let mut cards = |home: &mut Home| {
            let mut scene = std::mem::take(&mut home.scene);
            let layers = scene.render(home, &mut renderer, (1280, 800), 1., now, "18:48", 0);
            let size = scene.welcome_cards.as_ref().unwrap().raster;
            home.scene = scene;
            let layer = layers.iter().find(|layer| layer.geometry(1.0.into()).size == size.into()).unwrap();
            (layer.id().clone(), layer.current_commit())
        };
        let first = cards(&mut home);
        home.press(Keysym::Down);
        assert_eq!(first, cards(&mut home));
        home.press(Keysym::Right);
        assert_eq!(first, cards(&mut home));
        home.update_controller(1, Some(73));
        let updated = cards(&mut home);
        assert_ne!(first, updated);
        home.update_controller(1, Some(73));
        assert_eq!(updated, cards(&mut home));
    }

    #[test]
    fn greeter_entry_shows_the_welcome_wallpaper_before_the_controls() {
        use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};

        let first = Instant::now();
        let ready = first + Duration::from_secs(4);
        let mut home = Home::new_before_catalog();
        home.intro.done = false;
        home.intro.greeter_entrance = true;
        home.do_not_disturb = false;
        let output = Output::new("test".into(), PhysicalProperties {
            size: (300, 190).into(), subpixel: Subpixel::Unknown, make: String::new(), model: String::new(),
        });
        output.change_current_state(Some(Mode { size: (1280, 800).into(), refresh: 120_000 }), None, None, None);
        let mut renderer = PixmanRenderer::new().unwrap();
        let mut at = |home: &mut Home, time| home.render(&mut renderer, &output, true, time);
        let starting = at(&mut home, first);
        assert_eq!(starting.len(), 1);
        assert!(matches!(starting[0], CustomRenderElements::Home(_)));

        home.load_catalog();
        home.begin_greeter_entrance(ready);
        let late_vblank = at(&mut home, first + Duration::from_millis(8));
        assert_eq!(late_vblank.len(), 1);
        let wallpaper_only = at(&mut home, ready + Duration::from_millis(60));
        assert_eq!(wallpaper_only.len(), 1);
        assert_eq!(starting[0].id(), wallpaper_only[0].id());
        assert!(!home.intro.home_cue);

        let carousel = at(&mut home, ready + Duration::from_millis(700));
        assert!(carousel.len() > 1);
        assert_eq!(carousel.last().unwrap().id(), wallpaper_only[0].id());
        assert!(home.intro.home_cue);
        let header = at(&mut home, ready + Duration::from_millis(2250));
        assert!(!home.intro.notices, "the peripheral cue must wait for the header fade");
        at(&mut home, ready + Duration::from_millis(2430));
        assert!(home.intro.notices);
        let notices = at(&mut home, ready + Duration::from_millis(2600));
        assert!(notices.len() > header.len());
        let with_cards = at(&mut home, ready + Duration::from_millis(3400));
        assert!(with_cards.len() > notices.len());
        assert_eq!(with_cards.last().unwrap().id(), wallpaper_only[0].id());
    }

    #[test]
    fn focus_sheen_repeats_only_over_the_active_layer() {
        let first = Instant::now();
        let mut home = Home::new();
        home.intro.done = true;
        home.orbit_started = first;
        home.reduced_motion = false;
        home.high_contrast = false;
        let mut scene = Scene::default();
        let mut renderer = PixmanRenderer::new().unwrap();
        let mut render = |home: &mut Home, millis| {
            scene.render(
                home, &mut renderer, (1280, 800), 1.0,
                first + Duration::from_millis(millis), "18:48", 0,
            )
        };

        // Check both the carousel (where the artwork and its focus ring are
        // layered separately) and a Settings row (where the focus is cached).
        for page in [Page::Games, Page::Apps, Page::Settings] {
            home.page = page;
            home.changed();
            let resting = render(&mut home, 2000);
            let sweep = render(&mut home, 5050);
            let repeat = render(&mut home, 11050);
            assert_eq!(sweep.len(), resting.len() + 1, "page {page:?}");
            assert_eq!(repeat.len(), sweep.len());
            let sheen = sweep.iter().find(|element| {
                !resting.iter().any(|base| base.id() == element.id())
            }).unwrap();
            assert!(repeat.iter().any(|element| element.id() == sheen.id()));
            assert!(sweep.iter().any(|element| element.id() == resting.last().unwrap().id()));
        }

        home.reduced_motion = true;
        let reduced = render(&mut home, 17050);
        assert_eq!(reduced.len(), render(&mut home, 18000).len());
    }

}
