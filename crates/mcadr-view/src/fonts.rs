//! Drawing fonts in the window (D378, stage 3): the bundled GOST 2.304-81 Type B faces
//! registered with egui, the deterministic measurer of `mcadr-drawing` used for table layout, and
//! cell text drawn as a galley of that font.
//!
//! Widths are always those of [`mcadr_drawing::font`], so the table lays text out by the same
//! metrics the PDF export will use. egui only draws: its galley advance matches the measurer
//! because characters are shaped one by one (the fonts' `GPOS` kerning is not read by the
//! measurer either), as the test at the end of this module asserts.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use egui::text::{ByteIndex, LayoutJob, LayoutSection};
use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Galley, Painter, Pos2, Rect};
use mcadr_drawing::font::{DEFAULT_FONT_FAMILY, FontFace, FontHash, FontStore, Slant, TextStyle};

/// egui family of the upright GOST 2.304-81 Type B face.
pub const REGULAR_FAMILY: &str = "GOST 2.304-81 Type B";

/// egui family of the slanted GOST 2.304-81 Type B face.
pub const SLANTED_FAMILY: &str = "GOST 2.304-81 Type B Slanted";

const SETTINGS_FAMILY: &str = "Settings GOST";
const UI_FONT_DATA: &str = "UI Font";

/// Default interface text height (capital height in points/pixels).
pub const DEFAULT_UI_FONT_SIZE: f32 = 14.0;

/// Generation of the fonts registered in egui contexts. Every font change advances it so our
/// galley caches drop galleys whose glyphs point into an atlas that no longer exists.
static FONTS_EPOCH: AtomicU64 = AtomicU64::new(0);

const FONTS_EPOCH_INSTALLED: &str = "datum_fonts_epoch_installed";
const FONTS_EPOCH_PENDING: &str = "datum_fonts_epoch_pending";

/// The current generation of the registered fonts.
pub(crate) fn epoch() -> u64 {
    FONTS_EPOCH.load(Ordering::Acquire)
}

fn bump_epoch() {
    FONTS_EPOCH.fetch_add(1, Ordering::AcqRel);
}

/// Notes that `ctx`'s fonts are about to change. egui applies `set_fonts`/`add_font` only at the
/// start of the next pass, so the epoch also advances at the end of this pass: a cache that
/// re-shaped text during the rest of this pass would otherwise keep galleys of the old atlas.
fn fonts_changed(ctx: &egui::Context) {
    bump_epoch();
    let installed = ctx.data(|data| data.get_temp::<bool>(egui::Id::new(FONTS_EPOCH_INSTALLED)).unwrap_or(false));
    if !installed {
        ctx.data_mut(|data| data.insert_temp(egui::Id::new(FONTS_EPOCH_INSTALLED), true));
        ctx.on_end_pass(
            "datum_fonts_epoch",
            Arc::new(|ui| {
                let pending = ui.ctx().data_mut(|data| data.remove_temp::<bool>(egui::Id::new(FONTS_EPOCH_PENDING)));
                if pending.unwrap_or(false) {
                    bump_epoch();
                }
            }),
        );
    }
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(FONTS_EPOCH_PENDING), true));
}

/// The bundled fonts, loaded once; `None` when `fonts/` is missing or broken: the window then
/// keeps its ordinary font (one warning is written to the log).
static STORE: OnceLock<Option<FontStore>> = OnceLock::new();

/// The fonts from `fonts/` in the cascade of [`mcadr_model::workspace::font_dirs`], or `None`
/// when they cannot be loaded.
pub(crate) fn store() -> Option<&'static FontStore> {
    STORE
        .get_or_init(|| match mcadr_model::workspace::font_dirs(None) {
            Ok(dirs) if !dirs.is_empty() => match FontStore::load_dirs(&dirs) {
                Ok(store) => Some(store),
                Err(e) => {
                    crate::log::write(&format!("drawing fonts: {e}; the table keeps the window's font"));
                    None
                }
            },
            Ok(_) => {
                crate::log::write("drawing fonts: no fonts/ folder found; the table keeps the window's font");
                None
            }
            Err(e) => {
                crate::log::write(&format!("drawing fonts: {e}; the table keeps the window's font"));
                None
            }
        })
        .as_ref()
}

/// The default style's face: the slanted GOST face at any height (the height only scales it).
fn default_face() -> Option<&'static FontFace> {
    store().and_then(|store| store.resolve(DEFAULT_FONT_FAMILY, Slant::Slanted).ok())
}

/// The drawing style of text `height_mm` high (D378): the slanted GOST 2.304-81 Type B face,
/// uncompressed. The single place the window's default style is built.
pub fn drawing_style(height_mm: f64) -> TextStyle {
    TextStyle::gost(height_mm)
}

/// Whether the bundled fonts are loaded.
pub fn available() -> bool {
    default_face().is_some()
}

/// Whether `ctx` has the GOST families registered, so text can be laid out in them: it is not
/// before [`register`] runs or before the context's first frame.
pub fn ready(ctx: &egui::Context) -> bool {
    available() && ctx.fonts_mut(|fonts| fonts.families().contains(&egui_family(Slant::Slanted)))
}

/// A deterministic measurer of text width in millimetres at capital height `height_mm`, for table
/// layout and fractions; `None` when the fonts are not loaded, so the caller falls back to egui.
pub fn measure() -> Option<impl Fn(&str, f64) -> f64> {
    let face = default_face()?;
    Some(move |text: &str, height_mm: f64| measured_width(face, text, height_mm))
}

/// Advance units of a text, cached: the measurer runs for every table cell every frame, and each
/// uncached run re-parses the face and looks every character up in `cmap`.
static UNITS: Mutex<BTreeMap<Box<str>, i64>> = Mutex::new(BTreeMap::new());

/// The width `text` has at capital height `height_mm`: the same arithmetic as
/// [`FontFace::measure_width_mm`], over cached advance units, so the value is the same bit for
/// bit while the per-character work runs once per distinct text.
fn measured_width(face: &FontFace, text: &str, height_mm: f64) -> f64 {
    let units = match UNITS.lock().ok().and_then(|map| map.get(text).copied()) {
        Some(units) => units,
        None => {
            let units = face.advance_units(text);
            if let Ok(mut map) = UNITS.lock() {
                map.insert(Box::from(text), units);
            }
            units
        }
    };
    (units as f64) * face.metrics().scale_for_height(height_mm)
}

/// The egui family of a GOST slant.
pub(crate) fn egui_family(slant: Slant) -> FontFamily {
    FontFamily::Name(
        match slant {
            Slant::Regular => REGULAR_FAMILY,
            Slant::Slanted => SLANTED_FAMILY,
        }
        .into(),
    )
}

/// Sorted list of font file names available in `fonts/` directories for the UI.
pub fn available_ui_fonts() -> Vec<String> {
    let Some(store) = store() else { return Vec::new() };
    let mut names: Vec<String> = store.faces().iter().map(|face| face.file_name().to_string()).collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// The interface face: the requested font file, else the first GOST face with `slant`.
fn resolve_ui_face(ui_font: Option<&str>, slant: Slant) -> Option<&'static FontFace> {
    let store = store()?;
    let requested = ui_font.map(str::trim).filter(|s| !s.is_empty() && *s != "auto");
    if let Some(name) = requested
        && let Some(face) = store.faces().iter().find(|face| face.file_name() == name)
    {
        return Some(face);
    }
    store.faces().iter().find(|face| face.slant() == slant).or_else(|| store.faces().first()).map(|arc| arc.as_ref())
}

fn base_definitions() -> FontDefinitions {
    let mut definitions = FontDefinitions::default();
    if let Some(store) = store() {
        for (slant, name) in [(Slant::Regular, REGULAR_FAMILY), (Slant::Slanted, SLANTED_FAMILY)] {
            let Ok(face) = store.resolve(DEFAULT_FONT_FAMILY, slant) else { continue };
            definitions.font_data.insert(name.to_owned(), Arc::new(FontData::from_owned(face.bytes().to_vec())));
            definitions.families.insert(egui_family(slant), vec![name.to_owned()]);
        }
        if definitions.font_data.contains_key(SLANTED_FAMILY) {
            let mut fonts = vec![SLANTED_FAMILY.to_owned()];
            fonts.extend(definitions.families[&FontFamily::Proportional].iter().cloned());
            definitions.families.insert(FontFamily::Name(SETTINGS_FAMILY.into()), fonts);
        }
    }
    definitions
}

/// Registers both bundled GOST faces in `ctx` as families of their own, keeping default UI fonts.
#[cfg(test)]
pub fn register(ctx: &egui::Context) {
    ctx.set_fonts(base_definitions());
    fonts_changed(ctx);
}

/// Registers drawing fonts and configures `FontFamily::Proportional` + global text sizes
/// using `ui_font` (or the first font of `ui_slant` in `fonts/` by default), `ui_font_size`
/// and `ui_slant`.
pub fn register_with_ui(ctx: &egui::Context, ui_font: Option<&str>, ui_font_size: f32, ui_slant: Slant) {
    let mut definitions = base_definitions();
    let ui_face = resolve_ui_face(ui_font, ui_slant);
    if let Some(face) = ui_face {
        definitions.font_data.insert(UI_FONT_DATA.to_owned(), Arc::new(FontData::from_owned(face.bytes().to_vec())));
        if let Some(prop) = definitions.families.get_mut(&FontFamily::Proportional) {
            prop.insert(0, UI_FONT_DATA.to_owned());
        }
    }
    ctx.set_fonts(definitions);
    fonts_changed(ctx);

    let base_styles = egui::Style::default().text_styles;
    let size = if ui_font_size.is_finite() { ui_font_size.clamp(10.0, 28.0) } else { DEFAULT_UI_FONT_SIZE };
    let scale_factor = size / DEFAULT_UI_FONT_SIZE;
    let metrics = ui_face.map(FontFace::metrics);
    ctx.all_styles_mut(|style| {
        for (text_style, font_id) in &mut style.text_styles {
            let base_pt = base_styles.get(text_style).map_or(DEFAULT_UI_FONT_SIZE, |f| f.size);
            let target_h = f64::from(base_pt * scale_factor);
            font_id.size = metrics.map_or(target_h as f32, |m| m.em_size_mm(target_h) as f32);
        }
    });
}

/// Kept for compatibility with settings window setup; UI font and size are applied globally by [`register_with_ui`].
pub fn style_settings(_ctx: &egui::Context) -> Option<Arc<egui::Style>> {
    None
}

/// The layout job of `text` drawn one character at a time, coloured by [`TextShape`]'s fallback
/// (`PLACEHOLDER` everywhere), so a galley serves every colour. egui shapes each section on its
/// own, so no `GPOS` kerning runs between characters — just as [`FontFace::measure_width_mm`]
/// reads no `kern` table — and the galley's advance is the measurer's width.
fn unshaped_job(text: &str, font: FontId) -> LayoutJob {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, Color32::PLACEHOLDER);
    let format = job.sections[0].format.clone();
    job.sections = text
        .char_indices()
        .map(|(start, ch)| LayoutSection {
            leading_space: 0.0,
            byte_range: ByteIndex(start)..ByteIndex(start + ch.len_utf8()),
            format: format.clone(),
        })
        .collect();
    job
}

/// The `em`-square size in pixels that puts the capital height `height_mm` on screen at
/// `px_per_mm`, or `None` when `height_mm` or `px_per_mm` cannot size text.
fn em_px(face: &FontFace, height_mm: f64, px_per_mm: f32) -> Option<f32> {
    if !height_mm.is_finite() || height_mm <= 0.0 || !px_per_mm.is_finite() {
        return None;
    }
    let em_px = (face.metrics().em_size_mm(height_mm) * f64::from(px_per_mm)) as f32;
    (em_px.is_finite() && em_px > 0.0).then_some(em_px)
}

/// The galley of `text` laid out in `style`'s face at its size for `px_per_mm` on screen.
fn shape(painter: &Painter, em_px: f32, width_factor: f64, text: &str, family: FontFamily) -> Option<Arc<Galley>> {
    if text.is_empty() {
        return None;
    }
    let galley = painter.layout_job(unshaped_job(text, FontId::new(em_px, family)));
    if galley.rows.is_empty() {
        return None;
    }
    let mut galley = galley;
    compress(&mut galley, width_factor as f32);
    Some(galley)
}

/// Draws the galley of [`shape`] in the cap box `box_rect`: the baseline at the box's bottom edge,
/// the cap top at its top, centred across, `angle_deg` (counter-clockwise) about the box's centre.
fn draw(painter: &Painter, box_rect: Rect, px_per_mm: f32, height_mm: f64, angle_deg: f64, galley: &Arc<Galley>, color: Color32) -> Rect {
    let baseline_in_galley = baseline(galley);
    let baseline_y = box_rect.center().y + (height_mm * f64::from(px_per_mm) / 2.0) as f32;
    let mut pos = egui::pos2(box_rect.center().x - galley.size().x / 2.0, baseline_y - baseline_in_galley);

    // TextShape turns clockwise in screen coordinates: the style's angle is counter-clockwise.
    let angle = -(angle_deg as f32).to_radians();
    if angle != 0.0 {
        // Keep the cap box's centre where it was: the pivot is the galley's origin.
        let v = box_rect.center() - pos;
        let (sin, cos) = (libm::sin(f64::from(angle)) as f32, libm::cos(f64::from(angle)) as f32);
        pos = box_rect.center() - egui::vec2(cos * v.x - sin * v.y, sin * v.x + cos * v.y);
    }
    let rect = Rect::from_min_size(pos, galley.size());
    painter.add(egui::epaint::TextShape::new(pos, galley.clone(), color).with_angle(angle));
    rect
}

fn baseline(galley: &Galley) -> f32 {
    galley.rows[0].pos.y + galley.rows[0].glyphs.first().map_or(0.0, |g| g.pos.y)
}

/// Registers the exact project face on demand, without replacing the application fonts.
pub fn project_family(ctx: &egui::Context, face: &FontFace) -> Option<FontFamily> {
    use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};

    let name = face.hash().to_hex();
    let family = FontFamily::Name(name.as_str().into());
    if ctx.fonts_mut(|fonts| fonts.families().contains(&family)) {
        return Some(family);
    }
    ctx.add_font(FontInsert::new(
        &name,
        FontData::from_owned(face.bytes().to_vec()),
        vec![InsertFontFamily { family, priority: FontPriority::Highest }],
    ));
    fonts_changed(ctx);
    ctx.request_repaint();
    None
}

/// Draws a placed run about its baseline anchor, in the font used by the PDF.
pub fn paint_placed(
    painter: &Painter,
    face: &FontFace,
    family: FontFamily,
    text: &mcadr_drawing::sheet::PlacedText,
    anchor: egui::Pos2,
    px_per_mm: f32,
    color: Color32,
) {
    let Some(layout) = placed_layout(painter, face, text, px_per_mm) else { return };
    let Some(galley) = shape(painter, layout.raster_em, layout.width_factor, &text.text, family) else { return };
    let galley_baseline = baseline(&galley);
    let mesh_bounds = galley.mesh_bounds;
    let Some(position) = placed_position(painter, galley_baseline, mesh_bounds, layout.scaling, text.style.angle_deg, anchor) else {
        return;
    };
    let galley = scale_galley(galley, layout.scaling);
    draw_placed_galley(painter, &galley, position, text.style.angle_deg, color);
}

/// [`paint_placed`] reusing the galleys in `cache`; the cache belongs to the egui context's view.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_placed_cached(
    painter: &Painter,
    face: &FontFace,
    family: FontFamily,
    text: &mcadr_drawing::sheet::PlacedText,
    anchor: egui::Pos2,
    px_per_mm: f32,
    color: Color32,
    cache: &mut GalleyCache,
) {
    let Some(layout) = placed_layout(painter, face, text, px_per_mm) else { return };
    let Some(cached) = cache.get_or_shape(painter, face, family, &text.text, layout.raster_em, layout.width_factor, layout.scaling) else {
        return;
    };
    let Some(position) = placed_position(painter, cached.baseline, cached.mesh_bounds, layout.scaling, text.style.angle_deg, anchor) else {
        return;
    };
    draw_placed_galley(painter, &cached.galley, position, text.style.angle_deg, color);
}

struct PlacedLayout {
    raster_em: f32,
    scaling: f32,
    width_factor: f64,
}

fn placed_layout(painter: &Painter, face: &FontFace, text: &mcadr_drawing::sheet::PlacedText, px_per_mm: f32) -> Option<PlacedLayout> {
    let em = em_px(face, text.style.height_mm, px_per_mm)?;
    // At high zoom, rasterize at a few stable resolutions and scale the glyph mesh to the exact
    // size. Otherwise every scroll tick inserts another set of large glyphs into the font atlas.
    let pixels_per_point = painter.pixels_per_point();
    let physical_em = em * pixels_per_point;
    let raster_em = if physical_em > 48.0 { (physical_em.ceil().min(256.0) as u32).next_power_of_two() as f32 / pixels_per_point } else { em };
    Some(PlacedLayout { raster_em, scaling: em / raster_em, width_factor: text.style.width_factor })
}

fn placed_position(painter: &Painter, galley_baseline: f32, mesh_bounds: Rect, scaling: f32, angle_deg: f64, anchor: Pos2) -> Option<Pos2> {
    let angle = -angle_deg.to_radians();
    let (sin, cos) = libm::sincos(angle);
    let offset = egui::vec2(-(sin as f32), cos as f32) * (galley_baseline * scaling);
    let position = anchor - offset;
    let bounds = mesh_bounds.rotate_bb(egui::emath::Rot2::from_angle(angle as f32));
    let bounds = Rect::from_min_max(position + scaling * bounds.min.to_vec2(), position + scaling * bounds.max.to_vec2());
    painter.clip_rect().expand(painter.pixels_per_point().recip()).intersects(bounds).then_some(position)
}

fn scale_galley(galley: Arc<Galley>, scaling: f32) -> Arc<Galley> {
    if scaling == 1.0 {
        return galley;
    }
    let mut drawn = egui::epaint::TextShape::new(Pos2::ZERO, galley, Color32::PLACEHOLDER);
    drawn.transform(egui::emath::TSTransform::from_scaling(scaling));
    drawn.galley
}

fn draw_placed_galley(painter: &Painter, galley: &Arc<Galley>, position: Pos2, angle_deg: f64, color: Color32) {
    let angle = -angle_deg.to_radians();
    let mut drawn = egui::epaint::TextShape::new(Pos2::ZERO, galley.clone(), color).with_angle(angle as f32);
    drawn.pos = position;
    painter.add(drawn);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct GalleyStyleKey {
    face: FontHash,
    raster_em: u32,
    width_factor: u64,
    scaling: u32,
    pixels_per_point: u32,
}

#[derive(Clone)]
struct CachedGalley {
    galley: Arc<Galley>,
    baseline: f32,
    mesh_bounds: Rect,
}

/// The galleys of the drawing text, built once per distinct (face, text, raster size, width factor,
/// scale) and reused every frame: egui caches a laid-out galley only while it is asked for, and
/// building its layout job (one [`LayoutSection`] per character) every frame is what showed up as
/// a slowdown. The cache belongs to an egui context's view; the galleys die with that context.
#[derive(Default)]
pub(crate) struct GalleyCache {
    galleys: BTreeMap<Box<str>, BTreeMap<GalleyStyleKey, CachedGalley>>,
    count: usize,
    epoch: u64,
}

impl GalleyCache {
    /// The most distinct galleys a cache holds; past it, the whole cache resets (a zoom change
    /// starts new sizes anyway, and the editor's texts are bounded).
    const LIMIT: usize = 4096;

    /// Drops the galleys when the fonts changed: their glyph meshes point into the old atlas.
    fn sync_epoch(&mut self) {
        let epoch = epoch();
        if self.epoch != epoch {
            self.galleys.clear();
            self.count = 0;
            self.epoch = epoch;
        }
    }

    fn clear_if_full(&mut self) {
        if self.count > Self::LIMIT {
            self.galleys.clear();
            self.count = 0;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn get_or_shape(
        &mut self,
        painter: &Painter,
        face: &FontFace,
        family: FontFamily,
        text: &str,
        raster_em: f32,
        width_factor: f64,
        scaling: f32,
    ) -> Option<CachedGalley> {
        self.sync_epoch();
        if text.is_empty() {
            return None;
        }
        self.clear_if_full();
        let key = GalleyStyleKey {
            face: face.hash(),
            raster_em: raster_em.to_bits(),
            width_factor: width_factor.to_bits(),
            scaling: scaling.to_bits(),
            pixels_per_point: painter.pixels_per_point().to_bits(),
        };
        if let Some(cached) = self.galleys.get(text).and_then(|styles| styles.get(&key)) {
            return Some(cached.clone());
        }
        let galley = shape(painter, raster_em, width_factor, text, family)?;
        let baseline = baseline(&galley);
        let mesh_bounds = galley.mesh_bounds;
        let cached = CachedGalley { galley: scale_galley(galley, scaling), baseline, mesh_bounds };
        self.count += 1;
        self.galleys.entry(Box::from(text)).or_default().insert(key, cached.clone());
        Some(cached)
    }
}

/// The galleys of the drawing text, laid out once per distinct (text, pixel size) and reused every
/// frame (D378).
#[derive(Default)]
pub struct TextPainter {
    galleys: GalleyCache,
}

impl TextPainter {
    /// [`paint_styled`] with the default style, cached. The caller (the table editor) owns the
    /// cache, so the galleys die with the context that laid them out.
    pub fn paint(&mut self, painter: &Painter, box_rect: Rect, px_per_mm: f32, height_mm: f64, text: &str, color: Color32) -> Option<Rect> {
        let face = default_face()?;
        let em_px = em_px(face, height_mm, px_per_mm)?;
        let galley =
            self.galleys.get_or_shape(painter, face, egui_family(Slant::Slanted), text, em_px, drawing_style(height_mm).width_factor, 1.0)?;
        Some(draw(painter, box_rect, px_per_mm, height_mm, 0.0, &galley.galley, color))
    }

    #[cfg(test)]
    pub(crate) fn cache_epoch(&self) -> u64 {
        self.galleys.epoch
    }
}

/// Scales the galley's glyph meshes horizontally about its origin by `width_factor` (D378).
fn compress(galley: &mut Arc<Galley>, width_factor: f32) {
    if !width_factor.is_finite() || width_factor <= 0.0 || (width_factor - 1.0).abs() <= f32::EPSILON {
        return;
    }
    let galley = Arc::make_mut(galley);
    galley.rect = scale_x(galley.rect, width_factor);
    galley.mesh_bounds = scale_x(galley.mesh_bounds, width_factor);
    for placed in &mut galley.rows {
        placed.pos.x *= width_factor;
        let row = Arc::make_mut(&mut placed.row);
        row.size.x *= width_factor;
        row.visuals.mesh_bounds = scale_x(row.visuals.mesh_bounds, width_factor);
        for vertex in &mut row.visuals.mesh.vertices {
            vertex.pos.x *= width_factor;
        }
        for glyph in &mut row.glyphs {
            glyph.pos.x *= width_factor;
            glyph.advance_width *= width_factor;
        }
    }
}

/// `rect` with its horizontal extents scaled about `x = 0`.
fn scale_x(rect: Rect, width_factor: f32) -> Rect {
    Rect::from_min_max(egui::pos2(rect.min.x * width_factor, rect.min.y), egui::pos2(rect.max.x * width_factor, rect.max.y))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const SCALE: f32 = 5.0;

    /// A context with the GOST faces registered and its fonts built (they exist only after a run).
    fn context() -> egui::Context {
        let ctx = egui::Context::default();
        register(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        ctx
    }

    fn face(slant: Slant) -> &'static FontFace {
        store().unwrap().resolve(DEFAULT_FONT_FAMILY, slant).unwrap()
    }

    /// The galley width in millimetres as egui lays it out for a capital height `height_mm`.
    fn galley_width(ctx: &egui::Context, text: &str, height_mm: f64) -> f64 {
        let em_px = (face(Slant::Slanted).metrics().em_size_mm(height_mm) * f64::from(SCALE)) as f32;
        let job = unshaped_job(text, FontId::new(em_px, egui_family(Slant::Slanted)));
        let galley = ctx.fonts_mut(|f| f.layout_job(job));
        f64::from(galley.size().x) / f64::from(SCALE)
    }

    #[test]
    fn the_bundled_faces_load_and_resolve() {
        assert!(available());
        for slant in [Slant::Regular, Slant::Slanted] {
            assert!(face(slant).metrics().cap_height > 0);
            assert_eq!(face(slant).slant(), slant);
        }
        let store = store().unwrap();
        assert_eq!(store.faces().len(), 4);
    }

    #[test]
    fn the_measurer_is_a_deterministic_width_in_millimetres() {
        let measure = measure().unwrap();
        let (short, long) = (measure("Ст", 3.5), measure("Ст3 материал", 3.5));
        assert!(long > short);
        assert!(measure("", 3.5) == 0.0);

        // Width scales linearly with the height and with the compression factor.
        let natural = face(Slant::Slanted).measure_width_mm("ГОСТ 2.304", 5.0, 1.0);
        assert!((measure("ГОСТ 2.304", 10.0) - 2.0 * natural).abs() < 1e-12);
        assert!((face(Slant::Slanted).measure_width_mm("ГОСТ 2.304", 5.0, 0.8) - 0.8 * natural).abs() < 1e-12);
    }

    /// The galley egui draws has the advance the measurer gives: characters are shaped one by one,
    /// so the font's `GPOS` kerning — which the measurer does not read either — does not apply. A
    /// 1% tolerance keeps this true if the bundled faces change.
    #[test]
    fn the_galley_advance_matches_the_drawing_measurer() {
        let ctx = context();
        for text in ["ГОСТ 2.304", "Ст3", "0123456789", "Ш", "Лист [Б-ПН | Ст3]"] {
            for height_mm in [2.45, 3.5, 5.0, 10.0] {
                let drawn = galley_width(&ctx, text, height_mm);
                let measured = face(Slant::Slanted).measure_width_mm(text, height_mm, 1.0);
                assert!(measured > 0.0);
                assert!((drawn - measured).abs() / measured < 0.01, "{text:?} at {height_mm}: drawn {drawn}, measured {measured}");
            }
        }
    }

    #[test]
    fn register_makes_both_gost_families_available() {
        let ctx = context();
        let families: Vec<FontFamily> = ctx.fonts_mut(|f| f.families());
        assert!(families.contains(&egui_family(Slant::Regular)));
        assert!(families.contains(&egui_family(Slant::Slanted)));
    }

    #[test]
    fn compressed_galleys_have_the_compressed_width() {
        let ctx = context();
        let em_px = (face(Slant::Slanted).metrics().em_size_mm(3.5) * f64::from(SCALE)) as f32;
        let natural = ctx.fonts_mut(|f| f.layout_no_wrap("Ст3".to_owned(), FontId::new(em_px, egui_family(Slant::Slanted)), Color32::PLACEHOLDER));
        let mut galley = natural.clone();
        compress(&mut galley, 0.8);
        assert!((galley.size().x - natural.size().x * 0.8).abs() < 0.5);
    }

    /// The interface's default face is slanted, as the drawing face; the slant setting switches
    /// it, and an explicitly chosen file still wins.
    #[test]
    fn the_default_ui_face_is_slanted_and_the_slant_switches() {
        assert_eq!(resolve_ui_face(None, Slant::Slanted).map(|face| face.slant()), Some(Slant::Slanted));
        assert_eq!(resolve_ui_face(Some("auto"), Slant::Slanted).map(|face| face.slant()), Some(Slant::Slanted));
        assert_eq!(resolve_ui_face(None, Slant::Regular).map(|face| face.slant()), Some(Slant::Regular));
        assert_eq!(resolve_ui_face(Some("auto"), Slant::Regular).map(|face| face.slant()), Some(Slant::Regular));
        let slanted = available_ui_fonts().into_iter().find(|name| name.to_lowercase().contains("slanted"));
        if let Some(name) = slanted {
            assert_eq!(resolve_ui_face(Some(&name), Slant::Regular).map(|face| face.slant()), Some(Slant::Slanted), "a chosen file stands");
        }
    }

    #[test]
    fn register_with_ui_uses_the_chosen_slant() {
        for slant in [Slant::Slanted, Slant::Regular] {
            let ctx = egui::Context::default();
            register_with_ui(&ctx, None, 14.0, slant);
            let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
            output.textures_delta.clear();
            assert_eq!(
                ctx.data(|data| data.get_temp::<bool>(egui::Id::new(FONTS_EPOCH_PENDING))),
                None,
                "the deferred font epoch bump ran at the end of the pass"
            );
            let bytes = ctx.fonts(|fonts| fonts.definitions().font_data.get(UI_FONT_DATA).map(|data| data.font.to_vec()));
            let expected = store().unwrap().faces().iter().find(|face| face.slant() == slant).unwrap();
            assert_eq!(bytes.as_deref(), Some(expected.bytes()), "{slant:?}");
        }
    }

    #[test]
    fn ui_font_size_matches_across_light_and_dark_themes() {
        let ctx = egui::Context::default();
        register_with_ui(&ctx, None, 15.0, Slant::Slanted);
        let dark = ctx.style_of(egui::Theme::Dark).text_styles.clone();
        let light = ctx.style_of(egui::Theme::Light).text_styles.clone();
        assert_eq!(dark, light);
    }

    /// A galley cached before a font change points into the old atlas; the cache drops it and
    /// shapes the text again instead of drawing the stale mesh.
    #[test]
    fn galleys_of_the_old_font_atlas_are_not_reused_after_register() {
        let ctx = context();
        let face = face(Slant::Slanted);
        let em_px = (face.metrics().em_size_mm(3.5) * f64::from(SCALE)) as f32;
        let family = egui_family(Slant::Slanted);
        let mut cache = GalleyCache::default();
        let ctx_painter = ctx.layer_painter(egui::LayerId::background());
        let first = cache.get_or_shape(&ctx_painter, face, family.clone(), "Ст3", em_px, 1.0, 1.0).unwrap();
        assert_eq!(cache.count, 1);
        let old_epoch = cache.epoch;

        let other = available_ui_fonts().into_iter().next().expect("a bundled font");
        register_with_ui(&ctx, Some(&other), 16.0, Slant::Regular);
        assert_ne!(epoch(), old_epoch, "registering fonts advances the epoch");
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();

        let painter = ctx.layer_painter(egui::LayerId::background());
        let second = cache.get_or_shape(&painter, face, family, "Ст3", em_px, 1.0, 1.0).unwrap();
        assert_eq!(cache.count, 1, "the old galley is dropped before the new one is built");
        assert_ne!(cache.epoch, old_epoch, "the cache records the new font generation");
        assert!(!Arc::ptr_eq(&first.galley, &second.galley), "the galley of the old atlas is not reused");
    }
}
