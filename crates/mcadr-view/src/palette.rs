//! The view's colours for both window themes (D132): the canvas, the scene's bodies and edges,
//! the sketch, the grid, canvas hints and the navigation cube. Light keeps the colours the view
//! always had; dark is chosen when the window's theme is dark.

use egui::Color32;

/// The light canvas background, as the renderer clears it (`[r, g, b]` in 0..1).
pub const LIGHT_BACKGROUND: [f64; 3] = [0.93, 0.94, 0.96];
/// The dark canvas background: near-black graphite.
pub const DARK_BACKGROUND: [f64; 3] = [24.0 / 255.0, 26.0 / 255.0, 30.0 / 255.0];

/// The colours of the view for one theme.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub dark: bool,
    /// The renderer's clear colour, for the 3D picture.
    pub background: [f64; 3],
    /// The same background as egui paints it under the picture and behind a sketch.
    pub background_color: Color32,
    /// Scene vertex colours: bodies, edges, turned copies, sketches, faded context.
    pub scene_body: [u8; 4],
    pub scene_edge: [u8; 4],
    pub scene_copy: [u8; 4],
    pub scene_sketch: [u8; 4],
    pub scene_faded: [u8; 4],
    /// Highlighted faces of a selected or hovered body.
    pub highlight_selected: [u8; 4],
    pub highlight_hover: [u8; 4],
    /// Sketch geometry: defined, free, projected, selected, dimensions, names, measures, copies.
    pub defined: Color32,
    pub free: Color32,
    pub projected: Color32,
    pub selected: Color32,
    pub dimension: Color32,
    pub name: Color32,
    pub measure: Color32,
    pub copy: Color32,
    pub fill: Color32,
    pub draft: Color32,
    pub gone: Color32,
    /// The grid's dots: minor, every ten steps, and the snap marker.
    pub grid_minor: Color32,
    pub grid_major: Color32,
    pub grid_snap: Color32,
    /// Backgrounds of dimension and badge labels, and the faint origin cross.
    pub label_background: Color32,
    pub badge_background: Color32,
    pub origin_line: Color32,
    /// Canvas text: measures along the bottom, hints and guides.
    pub canvas_text: Color32,
    pub guide: Color32,
    /// The selection frame being dragged: inside and touching.
    pub frame_inside_fill: Color32,
    pub frame_inside_stroke: Color32,
    pub frame_touch_fill: Color32,
    pub frame_touch_stroke: Color32,
    /// The flat blank faint under a sketch: its paper, lines and bend guides.
    pub flat_paper: Color32,
    pub flat_ink: Color32,
    pub flat_bend: Color32,
    /// The navigation cube.
    pub cube_fill: Color32,
    pub cube_line: Color32,
    pub cube_text: Color32,
}

impl Palette {
    /// The palette for `dark`.
    pub fn for_dark(dark: bool) -> Self {
        if !dark {
            return Self {
                dark,
                background: LIGHT_BACKGROUND,
                background_color: Color32::from_rgb(237, 240, 245),
                scene_body: [168, 182, 199, 255],
                scene_edge: [32, 36, 44, 255],
                scene_copy: [206, 196, 178, 255],
                scene_sketch: [214, 96, 32, 255],
                scene_faded: [150, 158, 170, 255],
                highlight_selected: [235, 127, 55, 255],
                highlight_hover: [225, 161, 110, 255],
                defined: Color32::from_rgb(24, 26, 30),
                free: Color32::from_rgb(30, 90, 210),
                projected: Color32::from_rgb(150, 110, 20),
                selected: Color32::from_rgb(235, 110, 20),
                dimension: Color32::from_rgb(20, 120, 60),
                name: Color32::from_rgb(110, 110, 120),
                measure: Color32::from_rgb(150, 50, 190),
                copy: Color32::from_rgb(90, 100, 120),
                fill: Color32::from_rgba_unmultiplied(60, 110, 200, 45),
                draft: Color32::from_rgb(235, 110, 20),
                gone: Color32::from_rgb(220, 40, 40),
                grid_minor: Color32::from_rgba_unmultiplied(120, 125, 135, 150),
                grid_major: Color32::from_rgba_unmultiplied(80, 85, 95, 210),
                grid_snap: Color32::from_rgb(0, 120, 200),
                label_background: Color32::from_rgba_unmultiplied(255, 255, 255, 220),
                badge_background: Color32::from_rgba_unmultiplied(255, 255, 255, 220),
                origin_line: Color32::from_rgba_unmultiplied(40, 40, 50, 70),
                canvas_text: Color32::from_rgb(60, 65, 75),
                guide: Color32::from_rgb(0, 165, 195),
                frame_inside_fill: Color32::from_rgba_unmultiplied(40, 100, 220, 30),
                frame_inside_stroke: Color32::from_rgb(40, 100, 220),
                frame_touch_fill: Color32::from_rgba_unmultiplied(40, 160, 60, 30),
                frame_touch_stroke: Color32::from_rgb(40, 140, 60),
                flat_paper: crate::flat::PAPER,
                flat_ink: Color32::from_rgb(24, 26, 30),
                flat_bend: Color32::from_rgb(120, 130, 150),
                cube_fill: Color32::from_rgb(214, 219, 227),
                cube_line: Color32::from_rgb(130, 136, 148),
                cube_text: Color32::from_rgb(70, 75, 86),
            };
        }
        Self {
            dark,
            background: DARK_BACKGROUND,
            background_color: Color32::from_rgb(24, 26, 30),
            scene_body: [132, 146, 166, 255],
            scene_edge: [218, 225, 235, 255],
            scene_copy: [186, 170, 144, 255],
            scene_sketch: [242, 134, 62, 255],
            scene_faded: [94, 103, 116, 255],
            highlight_selected: [255, 150, 70, 255],
            highlight_hover: [222, 171, 112, 255],
            defined: Color32::from_rgb(222, 228, 236),
            free: Color32::from_rgb(110, 165, 255),
            projected: Color32::from_rgb(230, 180, 80),
            selected: Color32::from_rgb(255, 140, 50),
            dimension: Color32::from_rgb(100, 215, 145),
            name: Color32::from_rgb(165, 172, 185),
            measure: Color32::from_rgb(205, 130, 245),
            copy: Color32::from_rgb(130, 145, 170),
            fill: Color32::from_rgba_unmultiplied(90, 140, 235, 45),
            draft: Color32::from_rgb(255, 140, 50),
            gone: Color32::from_rgb(255, 90, 90),
            grid_minor: Color32::from_rgba_unmultiplied(140, 150, 165, 120),
            grid_major: Color32::from_rgba_unmultiplied(200, 210, 225, 200),
            grid_snap: Color32::from_rgb(100, 210, 255),
            label_background: Color32::from_rgba_unmultiplied(32, 35, 41, 235),
            badge_background: Color32::from_rgba_unmultiplied(32, 35, 41, 235),
            origin_line: Color32::from_rgba_unmultiplied(200, 205, 215, 70),
            canvas_text: Color32::from_rgb(215, 220, 230),
            guide: Color32::from_rgb(80, 205, 235),
            frame_inside_fill: Color32::from_rgba_unmultiplied(80, 150, 255, 35),
            frame_inside_stroke: Color32::from_rgb(100, 165, 255),
            frame_touch_fill: Color32::from_rgba_unmultiplied(80, 210, 110, 35),
            frame_touch_stroke: Color32::from_rgb(100, 220, 130),
            flat_paper: Color32::from_rgb(24, 26, 30),
            flat_ink: Color32::from_rgb(222, 228, 236),
            flat_bend: Color32::from_rgb(130, 140, 160),
            cube_fill: Color32::from_rgb(52, 56, 64),
            cube_line: Color32::from_rgb(105, 112, 124),
            cube_text: Color32::from_rgb(215, 220, 230),
        }
    }

    /// The light palette, as the pictures without a window (CLI, MCP, tests) draw.
    pub fn light() -> Self {
        Self::for_dark(false)
    }

    /// The palette of `ctx`'s theme.
    pub fn current(ctx: &egui::Context) -> Self {
        Self::for_dark(ctx.theme() == egui::Theme::Dark)
    }
}

/// Raises the contrast of weak and secondary text in both themes, so grey text reads on either
/// background (window settings, D132).
pub fn apply_contrast(ctx: &egui::Context) {
    ctx.style_mut_of(egui::Theme::Dark, |style| contrast(&mut style.visuals, true));
    ctx.style_mut_of(egui::Theme::Light, |style| contrast(&mut style.visuals, false));
}

fn contrast(visuals: &mut egui::Visuals, dark: bool) {
    visuals.weak_text_alpha = 0.8;
    visuals.disabled_alpha = if dark { 0.65 } else { 0.7 };
    visuals.widgets.noninteractive.fg_stroke.color = if dark { Color32::from_gray(190) } else { Color32::from_gray(55) };
    visuals.widgets.inactive.fg_stroke.color = if dark { Color32::from_gray(210) } else { Color32::from_gray(45) };
    visuals.widgets.open.fg_stroke.color = if dark { Color32::from_gray(225) } else { Color32::from_gray(35) };
}

/// Overrides the interface's primary text colour in both themes (`None`: the theme's own).
pub fn apply_text_color(ctx: &egui::Context, rgb: Option<[u8; 3]>) {
    let color = rgb.map(|[r, g, b]| Color32::from_rgb(r, g, b));
    ctx.all_styles_mut(|style| style.visuals.override_text_color = color);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The light palette keeps the colours the view had; dark changes the canvas and every
    /// colour that would disappear on it.
    #[test]
    fn light_keeps_the_colours_and_dark_changes_the_canvas() {
        let light = Palette::light();
        let dark = Palette::for_dark(true);
        assert_eq!(light.background, LIGHT_BACKGROUND);
        assert_eq!(dark.background, DARK_BACKGROUND);
        assert!(dark.background.iter().all(|c| *c < 0.2), "a dark canvas");
        assert_ne!(light.background_color, dark.background_color);
        assert_eq!(light.scene_edge, [32, 36, 44, 255]);
        assert_ne!(light.scene_edge, dark.scene_edge);
        assert_ne!(light.defined, dark.defined);
        assert_ne!(light.cube_fill, dark.cube_fill);
        assert_eq!(light.flat_paper, Color32::from_rgb(250, 250, 248), "the light underlay keeps its paper");
        assert_ne!(light.flat_paper, dark.flat_paper);
        assert!(dark.flat_paper.r() < 60 && dark.flat_paper.g() < 60, "the dark underlay is dark");
        assert_eq!(Palette::for_dark(false), light);
    }

    /// Weak and secondary text is stronger in both themes than egui's defaults.
    #[test]
    fn contrast_rises_in_both_themes() {
        let ctx = egui::Context::default();
        let ratio = |fg: Color32, bg: Color32| {
            let lum = |c: Color32| {
                let f = |v: u8| {
                    let x = f32::from(v) / 255.0;
                    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
                };
                0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
            };
            let (a, b) = (lum(fg) + 0.05, lum(bg) + 0.05);
            a.max(b) / a.min(b)
        };
        let before = |theme: egui::Theme| {
            let v = ctx.style_of(theme).visuals.clone();
            ratio(v.weak_text_color(), v.panel_fill)
        };
        let (dark_before, light_before) = (before(egui::Theme::Dark), before(egui::Theme::Light));
        apply_contrast(&ctx);
        for (theme, before) in [(egui::Theme::Dark, dark_before), (egui::Theme::Light, light_before)] {
            let v = ctx.style_of(theme).visuals.clone();
            let after = ratio(v.weak_text_color(), v.panel_fill);
            assert!(after > before && after >= 4.5, "{theme:?}: weak text contrast {before:.2} -> {after:.2}");
        }
    }

    /// A custom primary text colour applies to both themes, survives contrast and returns to
    /// the theme's own when cleared.
    #[test]
    fn text_color_applies_survives_theme_and_contrast_and_resets() {
        let ctx = egui::Context::default();
        apply_contrast(&ctx);
        apply_text_color(&ctx, Some([17, 34, 51]));
        let custom = Some(Color32::from_rgb(17, 34, 51));
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            assert_eq!(ctx.style_of(theme).visuals.override_text_color, custom, "{theme:?}");
        }
        ctx.set_theme(egui::ThemePreference::Light);
        apply_contrast(&ctx);
        assert_eq!(ctx.style_of(egui::Theme::Light).visuals.override_text_color, custom);
        apply_text_color(&ctx, None);
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            assert_eq!(ctx.style_of(theme).visuals.override_text_color, None, "{theme:?}");
        }
    }
}
