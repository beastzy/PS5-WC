//! Settings text stays in place when focus moves. Keep the highlight and
//! the dropdown separate so navigation only damages the changed controls.
use super::{
    CustomRenderElements, Home, ImportAll, ImportMem, Layer, Layout, Output, Renderer, Revision,
    Scene,
};
use crate::home::{
    visual::{settings_highlight, Rect},
    DESIGN_WIDTH, SCALES,
};

#[derive(Debug, Default)]
pub(super) struct SettingsLayers {
    groups: Option<Layer>,
    options: Option<Layer>,
    highlight: Option<Layer>,
    dropdown: Option<Layer>,
    update_screen: Option<Layer>,
    pub(super) snapshot: Option<(u64, u64)>,
    category: Option<usize>,
    values: Vec<String>,
    revision: u64,
}

impl Scene {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_settings<R>(
        &mut self,
        home: &mut Home,
        renderer: &mut R,
        elements: &mut Vec<CustomRenderElements<R>>,
        output: Output,
        layout: Layout,
        time: &str,
        minute: u64,
    ) where
        R: Renderer + ImportAll + ImportMem,
        R::TextureId: Clone + Send + 'static,
    {
        let layers = &mut self.settings;
        if let Some(screen) = &home.update_screen {
            let center = DESIGN_WIDTH / 2.;
            let mid = layout.height / 2.;
            let half_height = layout.y(screen.content_half_height()) + 48.;
            let bounds = output.region(center - 720., mid - half_height, center + 720., mid + half_height);
            output.add(
                elements, renderer, &mut layers.update_screen, bounds, 1, false,
                Revision::fixed(home.version, 0), 1., 0.,
                |cr| home.paint_update_screen(cr, layout),
            );
            return;
        }
        layers.update_screen = None;

        let snapshot = (home.version, minute);
        if layers.snapshot != Some(snapshot) {
            let values = home.settings_values();
            if layers.category != Some(home.category) || layers.values != values {
                layers.revision = layers.revision.wrapping_add(1);
                layers.category = Some(home.category);
                layers.values = values;
            }
            layers.snapshot = Some(snapshot);
        }
        if let Some(selected) = home.scale_menu {
            let Rect(x, y, width, row) = layout.scale_choice(0);
            let bounds = output.region(x - 3., y - 3., x + width + 3., y + row * SCALES.len() as f64 + 3.);
            output.add(
                elements,
                renderer,
                &mut layers.dropdown,
                bounds,
                1,
                false,
                Revision::fixed(selected as u64, u64::from(home.high_contrast)),
                1.,
                0.,
                |cr| home.paint_scale_menu(cr, layout),
            );
        }
        let group_bounds = output.region(138., layout.y(190.), 869., layout.height);
        output.add(
            elements,
            renderer,
            &mut layers.groups,
            group_bounds,
            1,
            false,
            Revision::fixed(0, 0),
            1.,
            0.,
            |cr| home.paint_settings_groups(cr, layout),
        );

        let Rect(_, y, _, row) = layout.setting(layers.values.len().saturating_sub(1));
        let option_bounds = output.region(942., layout.y(198.), 2622., y + row + 4.);
        output.add(
            elements,
            renderer,
            &mut layers.options,
            option_bounds,
            1,
            false,
            Revision::fixed(layers.revision, 0),
            1.,
            0.,
            |cr| home.paint_settings_options(cr, layout, &layers.values),
        );
        if let Some(rect @ Rect(x, y, width, height)) = home.settings_focus_rect(layout) {
            let bounds = output.region(x - 3., y - 3., x + width + 3., y + height + 3.);
            output.add(
                elements,
                renderer,
                &mut layers.highlight,
                bounds,
                1,
                false,
                Revision::fixed(y.to_bits(), u64::from(home.high_contrast)),
                1.,
                0.,
                |cr| settings_highlight(cr, rect, home.high_contrast),
            );
        }
        output.add(
            elements,
            renderer,
            &mut self.header,
            output.band(0., layout.y(181.)),
            1,
            false,
            Revision::fixed(home.header_revision(), minute),
            1.,
            0.,
            |cr| home.paint_header(cr, layout, time),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::home::{updates::Screen, Page};
    use smithay::backend::renderer::{element::Element, pixman::PixmanRenderer};
    use std::time::Instant;

    #[test]
    fn update_screen_reuses_the_settings_wallpaper_and_hides_controls() {
        let mut home = Home::new();
        home.page = Page::Settings;
        home.intro.done = true;
        let mut scene = Scene::default();
        let mut renderer = PixmanRenderer::new().unwrap();

        let settings = scene.render(&mut home, &mut renderer, (1280, 800), 1., Instant::now(), "18:48", 0);
        assert!(settings.len() > 2);
        let background = settings.last().unwrap().id().clone();

        home.update_screen = Some(Screen::Running { progress: 65, password: None });
        home.changed();
        let updates = scene.render(&mut home, &mut renderer, (1280, 800), 1., Instant::now(), "18:48", 0);
        assert_eq!(updates.len(), 2);
        assert_eq!(updates.last().unwrap().id(), &background);
    }
}
