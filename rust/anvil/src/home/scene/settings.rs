//! Settings text stays in place when focus moves. Keep the highlight and
//! the dropdown separate so navigation only damages the changed controls.
use super::{
    CustomRenderElements, Home, ImportAll, ImportMem, Layer, Layout, Output, Region, Renderer, Revision,
    Scene,
};
use crate::home::{
    visual::{settings_highlight, Rect},
    SCALES,
};

#[derive(Debug, Default)]
pub(super) struct SettingsLayers {
    groups: Option<Layer>,
    options: Option<Layer>,
    highlight: Option<Layer>,
    dropdown: Option<Layer>,
    update_dialog: Option<Layer>,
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
        whole: Region,
        time: &str,
        minute: u64,
    ) where
        R: Renderer + ImportAll + ImportMem,
        R::TextureId: Clone + Send + 'static,
    {
        let layers = &mut self.settings;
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
        if home.update_dialog_visible() {
            output.add(
                elements, renderer, &mut layers.update_dialog, whole, 1, false,
                Revision::fixed(home.version, 0), 1., 0.,
                |cr| home.paint_update_dialog(cr, layout),
            );
        } else {
            layers.update_dialog = None;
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
        output.add(
            elements,
            renderer,
            &mut self.hub_background,
            whole,
            1,
            true,
            Revision::fixed(0, 0),
            1.,
            0.,
            |cr| home.paint_warm_gradient(cr, layout),
        );
    }
}
