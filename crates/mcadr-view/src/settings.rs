//! The engineer's settings (D132): one `settings.json`, as in VS Code; they never change a model.
//! Beside the program if it is there (a portable copy takes its settings along), else in the
//! user's folder: `%APPDATA%\MCADR` on Windows, `$XDG_CONFIG_HOME/mcadr` or `~/.config/mcadr`
//! elsewhere. Section `keys` holds only what differs from the defaults, so a new version brings
//! its new keys:
//!
//! ```json
//! {"keys": [
//!     {"key": "Ctrl+Shift+Z", "action": "edit.redo"},
//!     {"key": "Ctrl+Y", "action": null}
//! ]}
//! ```
//!
//! An action gets the key given instead of its own, and the key leaves an action it would run
//! with too; `null` takes the key from whoever has it. Section `language` (`system`, `en`, `ru`)
//! is the interface language; not given, the system's. Section `theme` (`system`, `light`, `dark`)
//! is the panels' colours; not given, the system's. Section `table` holds `zoom`, how large
//! the table editor draws (1 by default, 1.5 half as large again). What cannot be applied is
//! said, never dropped silently. Section `metadata_presets` (D277) is read by the presets'
//! command, not here: it only names sets of properties the metadata editor offers. Sections
//! `fillet_presets` and `chamfer_presets` (D283) are the sizes the fillet tool offers: radiuses,
//! and chamfers (one length, two lengths, or a length and an angle). Section `drawing_screen_colors`
//! holds personal screen colours of drawing elements; section `ui_tab_colors` holds background
//! colours of document tabs by kind: `part`, `drawing`, `assembly`, each `#RRGGBB`. Section
//! `part_grid` holds the sketch grid's step, snap and mode; section `ui` keeps the interface
//! font (`font`, `font_size`, `slant`), its primary text color (`text_color`, `#RRGGBB` or
//! `theme`), `icon_scale`, `default_view_mm` and the side bar's width (`side_width`).

use std::collections::BTreeMap;
use std::path::PathBuf;

use mcadr_bends::PartBendingConfig;
use mcadr_drawing::font::Slant;
use mcadr_drawing::sheet::{LayerAssignments, format_hex_color, parse_hex_color};
use mcadr_nest::{NestProfile, SheetProfile};

use egui::{Key, KeyboardShortcut, Modifiers};
use serde_json::{Value as Json, json};

use crate::actions::{ACTIONS, Keys};

/// The settings file: beside the program if there, else in the user's folder (there or not).
pub fn path() -> Option<PathBuf> {
    mcadr_model::workspace::settings_path()
}

/// The themes the window has, by the word the settings file and the kept choice use.
pub const THEMES: [(&str, egui::ThemePreference); 3] =
    [("system", egui::ThemePreference::System), ("light", egui::ThemePreference::Light), ("dark", egui::ThemePreference::Dark)];

/// The theme `word` names.
pub fn theme(word: &str) -> Option<egui::ThemePreference> {
    THEMES.iter().find(|(w, _)| *w == word).map(|(_, pref)| *pref)
}

/// The word a theme is written with in the settings file: the reverse of [`theme`].
pub fn word(pref: egui::ThemePreference) -> &'static str {
    THEMES.iter().find(|(_, p)| *p == pref).map_or("system", |(w, _)| *w)
}

/// The interface font slant `word` names: `slanted` or `upright`.
pub fn slant(word: &str) -> Option<Slant> {
    match word {
        "slanted" => Some(Slant::Slanted),
        "upright" => Some(Slant::Regular),
        _ => None,
    }
}

/// The word an interface font slant is written with: the reverse of [`slant`].
pub fn slant_word(slant: Slant) -> &'static str {
    match slant {
        Slant::Regular => "upright",
        Slant::Slanted => "slanted",
    }
}

/// Why `text` is not a key, as the settings file says it.
pub(crate) fn key_problem(text: &str) -> String {
    format!("`{text}` is not a key; keys are written as the menu shows them, e.g. Ctrl+Shift+S, F2, Delete")
}

/// Why the language is not one the window has, as the settings file says it.
pub(crate) fn language_problem() -> String {
    format!("`language`: one of {} (the system's language stands)", crate::i18n::codes())
}

pub(crate) const THEME_PROBLEM: &str = "`theme`: system, light or dark (the system's stands)";
pub(crate) const ZOOM_PROBLEM: &str = "`table`: `zoom` from 0.5 to 4 (1 stands)";
pub(crate) const UI_FONT_SIZE_PROBLEM: &str = "`ui`: `font_size` from 10 to 28 (14 stands)";
pub(crate) const UI_SLANT_PROBLEM: &str = "`ui`: `slant` is slanted or upright (slanted stands)";
pub(crate) const UI_TEXT_COLOR_PROBLEM: &str = "`ui`: `text_color` is #RRGGBB or theme (the theme's stands)";
pub(crate) const ICON_SCALE_PROBLEM: &str = "`ui`: `icon_scale` from 0.5 to 3 (1 stands)";
pub const DEFAULT_VIEW_MM: f64 = 100.0;
pub(crate) const DEFAULT_VIEW_PROBLEM: &str = "`ui`: `default_view_mm` from 1 to 1000000 (100 stands)";
/// Default rounding step in mm for imported / traced geometry (`0` = no rounding).
pub const DEFAULT_UNDERLAY_ROUND_STEP_MM: f64 = 0.1;
pub(crate) const ROUNDING: &str = "rounding";
pub const DEFAULT_ROUNDING_PROFILE: &str = "Машиностроение";

/// Named rounding profiles (e.g. mechanical vs architectural), stored in `settings.json`'s
/// `rounding` section. Step `0` disables rounding.
#[derive(Clone, Debug, PartialEq)]
pub struct RoundingSettings {
    pub active: String,
    pub profiles: BTreeMap<String, f64>,
}

impl Default for RoundingSettings {
    fn default() -> Self {
        let mut profiles = BTreeMap::new();
        profiles.insert("Машиностроение".into(), 0.1);
        profiles.insert("Точная механика".into(), 0.01);
        profiles.insert("Строительство".into(), 1.0);
        profiles.insert("Без округления".into(), 0.0);
        Self { active: DEFAULT_ROUNDING_PROFILE.into(), profiles }
    }
}

impl RoundingSettings {
    /// Step in millimetres of the active profile (`0.0` disables rounding).
    pub fn active_step_mm(&self) -> f64 {
        self.profiles.get(&self.active).copied().unwrap_or(DEFAULT_UNDERLAY_ROUND_STEP_MM)
    }

    pub fn profile_names(&self) -> Vec<String> {
        self.profiles.keys().cloned().collect()
    }
}

pub(crate) fn rounding_json(r: &RoundingSettings) -> Json {
    let mut map = serde_json::Map::new();
    for (name, &step) in &r.profiles {
        map.insert(name.clone(), json!(step));
    }
    json!({
        "active": r.active,
        "profiles": Json::Object(map),
    })
}

pub(crate) fn save_rounding(path: &std::path::Path, r: &RoundingSettings) -> Result<(), String> {
    save(path, &[(ROUNDING.into(), rounding_json(r))])
}
pub const DEFAULT_SIDE_WIDTH: f32 = 360.0;
pub const MIN_SIDE_WIDTH: f32 = 180.0;
pub const MAX_SIDE_WIDTH: f32 = 800.0;
pub(crate) const SIDE_WIDTH_PROBLEM: &str = "`ui`: `side_width` from 180 to 800 (360 stands)";
pub(crate) const WHITE_SHEET_IN_DARK_PROBLEM: &str = "`ui`: `white_sheet_in_dark` is true or false (false stands)";
pub(crate) const REOPEN_LAST_FILES_PROBLEM: &str = "`ui`: `reopen_last_files` is true or false (false stands)";
pub const DEFAULT_GRID_STEP_MM: f64 = 1.0;
pub const MIN_GRID_STEP_MM: f64 = 0.001;
pub const MAX_GRID_STEP_MM: f64 = 10_000.0;
pub(crate) const GRID_STEP_PROBLEM: &str = "`part_grid`: `step_mm` from 0.001 to 10000 (1 stands)";
pub(crate) const GRID_SNAP_PROBLEM: &str = "`part_grid`: `snap` is true or false (true stands)";
pub(crate) const GRID_ENABLED_PROBLEM: &str = "`part_grid`: `enabled` is true or false (false stands)";
pub(crate) const PART_GRID_PROBLEM: &str = "`part_grid`: expected an object (the defaults stand)";
pub const FLAT_DISPLAY: &str = "flat_display";
pub(crate) const FLAT_DISPLAY_PROBLEM: &str = "`flat_display`: expected an object (the defaults stand)";
pub(crate) const FLAT_BEND_UP_PROBLEM: &str = "`flat_display`: `bend_up` is dash_double_dot, dashed, dash_dot or solid (dash_double_dot stands)";
pub(crate) const FLAT_BEND_DOWN_PROBLEM: &str = "`flat_display`: `bend_down` is dash_double_dot, dashed, dash_dot or solid (dashed stands)";

/// Line style used to draw bend axis lines in the flat pattern preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlatBendLineStyle {
    DashDoubleDot,
    Dashed,
    DashDot,
    Solid,
}

impl FlatBendLineStyle {
    /// Built-in drawing line type key (`mcadr_drawing::sheet::line_type_dash_mm`).
    pub const fn as_line_type(self) -> &'static str {
        match self {
            Self::DashDoubleDot => "dash_double_dot",
            Self::Dashed => "dashed",
            Self::DashDot => "dash_dot",
            Self::Solid => "solid",
        }
    }
}

/// Display settings for the flat pattern preview, kept in `settings.json`'s `flat_display` section.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FlatDisplaySettings {
    #[serde(default = "FlatDisplaySettings::default_bend_up")]
    pub bend_up: FlatBendLineStyle,
    #[serde(default = "FlatDisplaySettings::default_bend_down")]
    pub bend_down: FlatBendLineStyle,
}

impl FlatDisplaySettings {
    fn default_bend_up() -> FlatBendLineStyle {
        FlatBendLineStyle::DashDoubleDot
    }

    fn default_bend_down() -> FlatBendLineStyle {
        FlatBendLineStyle::Dashed
    }
}

impl Default for FlatDisplaySettings {
    fn default() -> Self {
        Self { bend_up: Self::default_bend_up(), bend_down: Self::default_bend_down() }
    }
}

/// The `flat_display` section as the file writes it.
pub(crate) fn flat_display_json(d: &FlatDisplaySettings) -> Json {
    serde_json::to_value(d).unwrap_or_default()
}
pub const DEFAULT_NEST_PROFILE_NAME: &str = "1250x2500";
const NESTING: &str = "nesting";

/// Default DXF nesting profile for a standard 1250x2500 mm sheet.
pub fn default_nest_profile() -> NestProfile {
    NestProfile {
        sheet: SheetProfile { width: 1250.0, height: 2500.0, margin: 10.0 },
        gap: 5.0,
        kerf: 0.0,
        bridges: Default::default(),
        rotation: Default::default(),
        cassette: Default::default(),
        fill: Default::default(),
        weights: Default::default(),
        dxf: Default::default(),
    }
}

/// Named DXF nesting profiles kept in `settings.json`'s `nesting` section:
/// `{"active": "<name>", "profiles": {"<name>": <NestProfile>, ...}}`.
#[derive(Clone, Debug, PartialEq)]
pub struct NestSettings {
    pub active: String,
    pub profiles: BTreeMap<String, NestProfile>,
}

impl Default for NestSettings {
    fn default() -> Self {
        let mut profiles = BTreeMap::new();
        profiles.insert(DEFAULT_NEST_PROFILE_NAME.to_string(), default_nest_profile());
        Self { active: DEFAULT_NEST_PROFILE_NAME.to_string(), profiles }
    }
}

impl NestSettings {
    /// Returns the currently active nesting profile (falling back to the first profile or default).
    pub fn active_profile(&self) -> NestProfile {
        self.profiles.get(&self.active).or_else(|| self.profiles.values().next()).cloned().unwrap_or_else(default_nest_profile)
    }
}

/// The `nesting` section as the file writes it.
pub(crate) fn nesting_json(nesting: &NestSettings) -> Json {
    let mut profiles = serde_json::Map::new();
    for (name, profile) in &nesting.profiles {
        if let Ok(value) = serde_json::to_value(profile) {
            profiles.insert(name.clone(), value);
        }
    }
    json!({"active": nesting.active, "profiles": Json::Object(profiles)})
}

/// Saves the `nesting` section into `path`, leaving all other sections intact.
pub(crate) fn save_nesting(path: &std::path::Path, nesting: &NestSettings) -> Result<(), String> {
    save(path, &[(NESTING.to_string(), nesting_json(nesting))])
}

pub const PART_BENDING: &str = "part_bending";

/// The `part_bending` section as the file writes it.
pub(crate) fn part_bending_json(config: &PartBendingConfig) -> Json {
    serde_json::to_value(config).unwrap_or_else(|_| json!({}))
}

/// Saves the `part_bending` section into `path`, leaving all other sections intact.
pub(crate) fn save_part_bending(path: &std::path::Path, config: &PartBendingConfig) -> Result<(), String> {
    save(path, &[(PART_BENDING.to_string(), part_bending_json(config))])
}

/// The sketch grid's settings: its step in millimetres, whether the cursor snaps to it, and
/// whether the grid mode is on (F5). Kept in `settings.json`'s `part_grid` section.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PartGrid {
    pub step_mm: f64,
    pub snap: bool,
    pub enabled: bool,
}

impl Default for PartGrid {
    fn default() -> Self {
        Self { step_mm: DEFAULT_GRID_STEP_MM, snap: true, enabled: false }
    }
}

/// The `part_grid` section as the file writes it.
pub(crate) fn part_grid_json(grid: &PartGrid) -> Json {
    json!({"step_mm": grid.step_mm, "snap": grid.snap, "enabled": grid.enabled})
}

/// Why the `i`th fillet preset is not one, as the settings file says it.
pub(crate) fn fillet_problem(i: usize) -> String {
    format!("`fillet_presets`: positive numbers (the {i}th is not; it stands not)")
}

pub(crate) const FILLET_LIST_PROBLEM: &str = "`fillet_presets`: a list of numbers (the defaults stand)";

/// Why the `i`th chamfer preset is not one, as the settings file says it.
pub(crate) fn chamfer_problem(i: usize) -> String {
    format!("`chamfer_presets`: a number or a pair of two (the {i}th is not; it stands not)")
}

pub(crate) const CHAMFER_LIST_PROBLEM: &str = "`chamfer_presets`: a list of numbers or pairs (the defaults stand)";

const SCREEN_COLORS: &str = "drawing_screen_colors";
const TAB_COLORS: &str = "ui_tab_colors";
const TAB_COLOR_KEYS: [&str; 3] = ["part", "drawing", "assembly"];

pub(crate) fn save_screen_colors(path: &std::path::Path, colors: &BTreeMap<String, [u8; 3]>) -> Result<(), String> {
    let entries = colors.iter().map(|(name, &rgb)| (name.clone(), Json::String(format_hex_color(rgb)))).collect();
    save(path, &[(SCREEN_COLORS.into(), Json::Object(entries))])
}

/// Saves `ui_tab_colors`: only the keys present in `colors`, leaving other sections as they are.
pub(crate) fn save_tab_colors(path: &std::path::Path, colors: &BTreeMap<String, [u8; 3]>) -> Result<(), String> {
    let entries = colors.iter().map(|(name, &rgb)| (name.clone(), Json::String(format_hex_color(rgb)))).collect();
    save(path, &[(TAB_COLORS.into(), Json::Object(entries))])
}

/// What the file says, and what could not be applied.
pub struct Settings {
    pub keys: Keys,
    /// The interface language's code, or `system`; none: the file says nothing.
    pub language: Option<String>,
    /// The panels' theme; none: the file says nothing.
    pub theme: Option<egui::ThemePreference>,
    /// The table editor's zoom.
    pub table_zoom: f32,
    /// Optional UI font file name in `fonts/` (`None` = first font of `ui_slant`).
    pub ui_font: Option<String>,
    /// Interface text height (capital height in points/pixels).
    pub ui_font_size: f32,
    /// UI font slant when `ui_font` is automatic.
    pub ui_slant: Slant,
    /// Optional UI primary text color (`None` follows the theme).
    pub ui_text_color: Option<[u8; 3]>,
    /// Scale of the interface icons and their tiles.
    pub icon_scale: f32,
    /// Default empty-document / sketch view span in millimetres.
    pub default_view_mm: f64,
    /// Named rounding profiles (Part settings tab).
    pub rounding: RoundingSettings,
    /// The side bar's width in pixels, dragged by the engineer.
    pub side_width: f32,
    /// The sketch grid: step, snap and whether its mode is on.
    pub part_grid: PartGrid,
    /// Display settings for the flat pattern preview.
    pub flat_display: FlatDisplaySettings,
    /// Named DXF nesting profiles and the active profile name.
    pub nesting: NestSettings,
    /// Bending equipment, tooling catalog, and default rules.
    pub part_bending: PartBendingConfig,
    /// Personal drawing colors by element. Missing entries follow each sheet's standard.
    pub screen_colors: BTreeMap<String, [u8; 3]>,
    /// Keep the drawing sheet white even when the UI uses the dark theme.
    pub drawing_white_sheet_in_dark: bool,
    /// Reopen the files from the previous session when starting without a path argument.
    pub reopen_last_files: bool,
    /// Personal tab background colors by document kind (`part`, `drawing`, `assembly`).
    pub tab_colors: BTreeMap<String, [u8; 3]>,
    /// The fillet tool's presets (D283): the radiuses, sorted, without repeats; empty: none.
    pub fillet_presets: Vec<f64>,
    /// The chamfers' presets of the same tool (D283): the sizes, sorted, without repeats. A pair
    /// (D420) specifies two lengths or a length and an angle.
    pub chamfer_presets: Vec<crate::presets::ChamferPreset>,
    pub problems: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            keys: Keys::default(),
            language: None,
            theme: None,
            table_zoom: 1.0,
            ui_font: None,
            ui_font_size: crate::fonts::DEFAULT_UI_FONT_SIZE,
            ui_slant: Slant::Slanted,
            ui_text_color: None,
            icon_scale: 1.0,
            default_view_mm: DEFAULT_VIEW_MM,
            rounding: RoundingSettings::default(),
            side_width: DEFAULT_SIDE_WIDTH,
            part_grid: PartGrid::default(),
            flat_display: FlatDisplaySettings::default(),
            nesting: NestSettings::default(),
            part_bending: PartBendingConfig::default(),
            screen_colors: BTreeMap::new(),
            drawing_white_sheet_in_dark: false,
            reopen_last_files: false,
            tab_colors: BTreeMap::new(),
            fillet_presets: vec![2.0, 5.0],
            chamfer_presets: vec![(2.0, None), (4.0, None)],
            problems: Vec::new(),
        }
    }
}

/// The settings read from `path` (none there: the defaults).
pub fn load(path: Option<&std::path::Path>) -> Settings {
    let Some(text) = path.and_then(|p| std::fs::read_to_string(p).ok()) else { return Settings::default() };
    parse(&text)
}

pub(crate) fn parse(text: &str) -> Settings {
    let mut settings = Settings::default();
    let json: Json = match serde_json::from_str(text) {
        Ok(s) => s,
        Err(e) => return Settings { problems: vec![format!("not read, the defaults stand: {e}")], ..settings },
    };
    let Some(sections) = json.as_object() else {
        return Settings { problems: vec!["not read, the defaults stand: not a JSON object".into()], ..settings };
    };
    settings.problems = sections
        .keys()
        .filter(|k| {
            ![
                "keys",
                "language",
                "theme",
                "table",
                "ui",
                SCREEN_COLORS,
                TAB_COLORS,
                "metadata_presets",
                "fillet_presets",
                "chamfer_presets",
                "part_grid",
                FLAT_DISPLAY,
                ROUNDING,
                NESTING,
                PART_BENDING,
            ]
            .contains(&k.as_str())
        })
        .map(|k| format!("`{k}`: no such section"))
        .collect();
    if let Some(colors) = sections.get(SCREEN_COLORS) {
        if let Some(entries) = colors.as_object() {
            for (name, value) in entries {
                if LayerAssignments::ALL_ELEMENTS.iter().any(|&el| LayerAssignments::field_key(el) == name)
                    && let Some(rgb) = value.as_str().and_then(parse_hex_color)
                {
                    settings.screen_colors.insert(name.clone(), rgb);
                } else {
                    settings.problems.push(format!("`{SCREEN_COLORS}`: expected a drawing element and #RRGGBB for `{name}`"));
                }
            }
        } else {
            settings.problems.push(format!("`{SCREEN_COLORS}`: expected an object"));
        }
    }
    if let Some(colors) = sections.get(TAB_COLORS) {
        if let Some(entries) = colors.as_object() {
            for (name, value) in entries {
                if TAB_COLOR_KEYS.contains(&name.as_str())
                    && let Some(rgb) = value.as_str().and_then(parse_hex_color)
                {
                    settings.tab_colors.insert(name.clone(), rgb);
                } else {
                    settings.problems.push(format!("`{TAB_COLORS}`: expected part, drawing or assembly and #RRGGBB for `{name}`"));
                }
            }
        } else {
            settings.problems.push(format!("`{TAB_COLORS}`: expected an object"));
        }
    }
    match sections.get("language").map(|l| l.as_str().filter(|c| crate::i18n::known(c))) {
        None => {}
        Some(Some(code)) => settings.language = Some(code.to_string()),
        Some(None) => settings.problems.push(language_problem()),
    }
    match sections.get("theme").map(|t| t.as_str().and_then(theme)) {
        None => {}
        Some(Some(pref)) => settings.theme = Some(pref),
        Some(None) => settings.problems.push(THEME_PROBLEM.into()),
    }
    match sections.get("table").map(|t| t["zoom"].as_f64().filter(|z| (0.5..=4.0).contains(z))) {
        None => {}
        Some(Some(zoom)) => settings.table_zoom = zoom as f32,
        Some(None) => settings.problems.push(ZOOM_PROBLEM.into()),
    }
    if let Some(ui_sec) = sections.get("ui") {
        if let Some(font_val) = ui_sec.get("font")
            && !font_val.is_null()
        {
            match font_val.as_str().map(str::trim) {
                Some("" | "auto") => settings.ui_font = None,
                Some(name) => settings.ui_font = Some(name.to_string()),
                None => settings.problems.push("`ui`: `font` must be a font file name or `auto`".into()),
            }
        }
        if let Some(size_val) = ui_sec.get("font_size")
            && !size_val.is_null()
        {
            match size_val.as_f64().filter(|s| s.is_finite() && (10.0..=28.0).contains(s)) {
                Some(size) => settings.ui_font_size = size as f32,
                None => settings.problems.push(UI_FONT_SIZE_PROBLEM.into()),
            }
        }
        if let Some(slant_val) = ui_sec.get("slant")
            && !slant_val.is_null()
        {
            match slant_val.as_str().map(str::trim).and_then(slant) {
                Some(s) => settings.ui_slant = s,
                None => settings.problems.push(UI_SLANT_PROBLEM.into()),
            }
        }
        if let Some(color_val) = ui_sec.get("text_color")
            && !color_val.is_null()
        {
            match color_val.as_str().map(str::trim) {
                Some("theme") => settings.ui_text_color = None,
                Some(hex) => match parse_hex_color(hex) {
                    Some(rgb) => settings.ui_text_color = Some(rgb),
                    None => settings.problems.push(UI_TEXT_COLOR_PROBLEM.into()),
                },
                None => settings.problems.push(UI_TEXT_COLOR_PROBLEM.into()),
            }
        }
        if let Some(scale_val) = ui_sec.get("icon_scale")
            && !scale_val.is_null()
        {
            match scale_val.as_f64().filter(|s| s.is_finite() && (0.5..=3.0).contains(s)) {
                Some(scale) => settings.icon_scale = scale as f32,
                None => settings.problems.push(ICON_SCALE_PROBLEM.into()),
            }
        }
        if let Some(view_val) = ui_sec.get("default_view_mm")
            && !view_val.is_null()
        {
            match view_val.as_f64().filter(|v| v.is_finite() && (1.0..=1_000_000.0).contains(v)) {
                Some(v) => settings.default_view_mm = v,
                None => settings.problems.push(DEFAULT_VIEW_PROBLEM.into()),
            }
        }
        if let Some(width_val) = ui_sec.get("side_width")
            && !width_val.is_null()
        {
            match width_val.as_f64().filter(|v| v.is_finite() && (f64::from(MIN_SIDE_WIDTH)..=f64::from(MAX_SIDE_WIDTH)).contains(v)) {
                Some(v) => settings.side_width = v as f32,
                None => settings.problems.push(SIDE_WIDTH_PROBLEM.into()),
            }
        }
        if let Some(white_val) = ui_sec.get("white_sheet_in_dark")
            && !white_val.is_null()
        {
            match white_val.as_bool() {
                Some(v) => settings.drawing_white_sheet_in_dark = v,
                None => settings.problems.push(WHITE_SHEET_IN_DARK_PROBLEM.into()),
            }
        }
        if let Some(reopen_val) = ui_sec.get("reopen_last_files")
            && !reopen_val.is_null()
        {
            match reopen_val.as_bool() {
                Some(v) => settings.reopen_last_files = v,
                None => settings.problems.push(REOPEN_LAST_FILES_PROBLEM.into()),
            }
        }
    }
    if let Some(rnd) = sections.get(ROUNDING) {
        if let Some(obj) = rnd.as_object() {
            if let Some(profs) = obj.get("profiles").and_then(Json::as_object) {
                let mut parsed = BTreeMap::new();
                for (name, val) in profs {
                    if !name.trim().is_empty()
                        && let Some(step) = val.as_f64().filter(|v| v.is_finite() && (0.0..=1000.0).contains(v))
                    {
                        parsed.insert(name.clone(), step);
                    } else {
                        settings.problems.push(format!("`{ROUNDING}`: invalid profile `{name}` (step 0..=1000)"));
                    }
                }
                if !parsed.is_empty() {
                    settings.rounding.profiles = parsed;
                }
            }
            if let Some(active) = obj.get("active").and_then(Json::as_str) {
                if settings.rounding.profiles.contains_key(active) {
                    settings.rounding.active = active.to_string();
                } else if let Some(first) = settings.rounding.profiles.keys().next().cloned() {
                    settings.rounding.active = first;
                }
            }
        } else {
            settings.problems.push(format!("`{ROUNDING}`: expected an object (the defaults stand)"));
        }
    }
    if let Some(grid) = sections.get("part_grid") {
        if let Some(object) = grid.as_object() {
            if let Some(step) = object.get("step_mm").filter(|v| !v.is_null()) {
                match step.as_f64().filter(|v| v.is_finite() && (MIN_GRID_STEP_MM..=MAX_GRID_STEP_MM).contains(v)) {
                    Some(v) => settings.part_grid.step_mm = v,
                    None => settings.problems.push(GRID_STEP_PROBLEM.into()),
                }
            }
            if let Some(snap) = object.get("snap").filter(|v| !v.is_null()) {
                match snap.as_bool() {
                    Some(v) => settings.part_grid.snap = v,
                    None => settings.problems.push(GRID_SNAP_PROBLEM.into()),
                }
            }
            if let Some(enabled) = object.get("enabled").filter(|v| !v.is_null()) {
                match enabled.as_bool() {
                    Some(v) => settings.part_grid.enabled = v,
                    None => settings.problems.push(GRID_ENABLED_PROBLEM.into()),
                }
            }
        } else {
            settings.problems.push(PART_GRID_PROBLEM.into());
        }
    }
    if let Some(flat) = sections.get(FLAT_DISPLAY) {
        if let Some(object) = flat.as_object() {
            if let Some(up) = object.get("bend_up").filter(|v| !v.is_null()) {
                match serde_json::from_value::<FlatBendLineStyle>(up.clone()) {
                    Ok(style) => settings.flat_display.bend_up = style,
                    Err(_) => settings.problems.push(FLAT_BEND_UP_PROBLEM.into()),
                }
            }
            if let Some(down) = object.get("bend_down").filter(|v| !v.is_null()) {
                match serde_json::from_value::<FlatBendLineStyle>(down.clone()) {
                    Ok(style) => settings.flat_display.bend_down = style,
                    Err(_) => settings.problems.push(FLAT_BEND_DOWN_PROBLEM.into()),
                }
            }
        } else {
            settings.problems.push(FLAT_DISPLAY_PROBLEM.into());
        }
    }
    if let Some(nesting) = sections.get(NESTING) {
        if let Some(object) = nesting.as_object() {
            let mut loaded = BTreeMap::new();
            match object.get("profiles") {
                None | Some(Json::Null) => {}
                Some(Json::Object(map)) => {
                    for (name, value) in map {
                        let trimmed = name.trim();
                        if trimmed.is_empty() {
                            settings.problems.push("`nesting.profiles`: profile name must not be empty".into());
                            continue;
                        }
                        match serde_json::from_value::<NestProfile>(value.clone()) {
                            Ok(profile) => match profile.validate() {
                                Ok(()) => {
                                    loaded.insert(trimmed.to_string(), profile);
                                }
                                Err(err) => settings.problems.push(format!("`nesting.profiles.{trimmed}`: {err}")),
                            },
                            Err(err) => settings.problems.push(format!("`nesting.profiles.{trimmed}`: {err}")),
                        }
                    }
                }
                Some(_) => settings.problems.push("`nesting.profiles`: expected an object (the defaults stand)".into()),
            }
            if !loaded.is_empty() {
                settings.nesting.profiles = loaded;
            }
            match object.get("active") {
                None | Some(Json::Null) => {
                    if !settings.nesting.profiles.contains_key(&settings.nesting.active)
                        && let Some(first) = settings.nesting.profiles.keys().next().cloned()
                    {
                        settings.nesting.active = first;
                    }
                }
                Some(Json::String(name)) => {
                    let trimmed = name.trim();
                    if settings.nesting.profiles.contains_key(trimmed) {
                        settings.nesting.active = trimmed.to_string();
                    } else {
                        settings.problems.push(format!("`nesting.active`: unknown profile `{trimmed}`"));
                        if let Some(first) = settings.nesting.profiles.keys().next().cloned() {
                            settings.nesting.active = first;
                        }
                    }
                }
                Some(_) => {
                    settings.problems.push("`nesting.active`: expected a profile name string".into());
                    if !settings.nesting.profiles.contains_key(&settings.nesting.active)
                        && let Some(first) = settings.nesting.profiles.keys().next().cloned()
                    {
                        settings.nesting.active = first;
                    }
                }
            }
        } else {
            settings.problems.push("`nesting`: expected an object (the defaults stand)".into());
        }
    }
    if let Some(value) = sections.get(PART_BENDING) {
        match serde_json::from_value::<PartBendingConfig>(value.clone()) {
            Ok(config) => {
                for err in config.validate() {
                    settings.problems.push(format!("`{PART_BENDING}`: {err}"));
                }
                settings.part_bending = config;
            }
            Err(err) => {
                settings.problems.push(format!("`{PART_BENDING}`: {err}"));
            }
        }
    }
    // The fillet tool's presets (D283): positive numbers; what is not one is said, what is, stays.
    match sections.get("fillet_presets") {
        None | Some(Json::Null) => {}
        Some(Json::Array(v)) => {
            settings.fillet_presets.clear();
            for (i, size) in v.iter().enumerate() {
                match size.as_f64().filter(|r| r.is_finite() && *r > 0.0) {
                    Some(r) => settings.fillet_presets.push(r),
                    None => settings.problems.push(fillet_problem(i)),
                }
            }
            settings.fillet_presets = sorted_fillet(settings.fillet_presets);
        }
        Some(_) => settings.problems.push(FILLET_LIST_PROBLEM.into()),
    }
    match sections.get("chamfer_presets") {
        None | Some(Json::Null) => {}
        Some(Json::Array(v)) => {
            settings.chamfer_presets.clear();
            for (i, size) in v.iter().enumerate() {
                match chamfer_size(size) {
                    Some(s) => settings.chamfer_presets.push(s),
                    None => settings.problems.push(chamfer_problem(i)),
                }
            }
            settings.chamfer_presets = sorted_chamfer(settings.chamfer_presets);
        }
        Some(_) => settings.problems.push(CHAMFER_LIST_PROBLEM.into()),
    }
    let entries = match sections.get("keys") {
        None => &Vec::new(),
        Some(Json::Array(e)) => e,
        Some(_) => {
            settings.problems.push("`keys`: not a list, the default keys stand".into());
            return settings;
        }
    };
    for (k, entry) in entries.iter().enumerate() {
        if let Err(why) = apply(&mut settings.keys, entry, &mut settings.problems) {
            settings.problems.push(format!("keys[{k}]: {why} (in {entry})"));
        }
    }
    settings
}

/// A chamfer preset's entry (D284): a length, two lengths, or a pair like `[2,"30d"]`.
fn chamfer_size(size: &Json) -> Option<crate::presets::ChamferPreset> {
    let one = |v: &Json| v.as_f64().filter(|r| r.is_finite() && *r > 0.0);
    if let Some([x, y]) = size.as_array().map(|a| a.as_slice()) {
        let second = match y.as_str() {
            Some(text) => {
                let angle @ crate::presets::Dimension::Angle(_) = crate::presets::Dimension::parse(text)? else { return None };
                angle
            }
            None => crate::presets::Dimension::Length(one(y)?),
        };
        return Some((one(x)?, Some(second)));
    }
    Some((one(size)?, None))
}

/// The fillet presets sorted, without repeats.
pub(crate) fn sorted_fillet(mut presets: Vec<f64>) -> Vec<f64> {
    presets.sort_by(f64::total_cmp);
    presets.dedup();
    presets
}

/// The chamfer presets sorted, without repeats.
pub(crate) fn sorted_chamfer(mut presets: Vec<crate::presets::ChamferPreset>) -> Vec<crate::presets::ChamferPreset> {
    // All inputs have already been checked for finite positive values.
    presets.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    presets.dedup();
    presets
}

/// Formats fillet presets for display in settings inputs (`2; 5`).
pub(crate) fn format_fillet_presets(presets: &[f64]) -> String {
    presets.iter().map(|r| point(*r)).collect::<Vec<_>>().join("; ")
}

/// Formats chamfer presets for display in settings inputs (`2; 2x4; 2x30°`).
pub(crate) fn format_chamfer_presets(presets: &[crate::presets::ChamferPreset]) -> String {
    presets
        .iter()
        .map(|(a, b)| match b {
            Some(b) => format!("{}x{}", point(*a), b.label()),
            None => point(*a),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Prefer a single decimal value. Keep reading comma-separated lists from older settings.
fn preset_list<T>(text: &str, parse: impl Fn(&str) -> Option<T>) -> Result<Vec<T>, usize> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(single) = parse(text) {
        return Ok(vec![single]);
    }
    let separator = if text.contains(';') { ';' } else { ',' };
    text.split(separator).enumerate().map(|(i, part)| parse(part).ok_or(i)).collect()
}

/// Parses a semicolon- or comma-separated list of fillet radii from user input.
pub(crate) fn parse_fillet_presets_text(text: &str) -> Result<Vec<f64>, String> {
    preset_list(text, |s| crate::number::parse(s).filter(|n| *n > 0.0)).map(sorted_fillet).map_err(fillet_problem)
}

/// A chamfer size of a settings input: a number, or a pair `2x4` / `2x30°`.
fn chamfer_pair(part: &str) -> Option<crate::presets::ChamferPreset> {
    use crate::presets::{Dimension, positive};
    match part.split_once(['x', 'X', '\u{00d7}']) {
        Some((a, b)) => Some((positive(a)?, Some(Dimension::parse(b)?))),
        None => Some((positive(part)?, None)),
    }
}

/// Parses a semicolon- or comma-separated list of chamfer presets from user input.
pub(crate) fn parse_chamfer_presets_text(text: &str, i18n: &crate::i18n::I18n) -> Result<Vec<crate::presets::ChamferPreset>, String> {
    preset_list(text, chamfer_pair).map(sorted_chamfer).map_err(|i| crate::presets::chamfer_error(i18n, i))
}

/// Writes `sections` into the settings at `path`: the file read, those sections set, the rest
/// (sections this version does not know too) kept as it is; the file and its folder made when
/// there is none. What could not be read or written is said, the file stands.
pub fn save(path: &std::path::Path, sections: &[(String, Json)]) -> Result<(), String> {
    let mut json: Json = match std::fs::read_to_string(path).map(|t| serde_json::from_str(&t)) {
        Ok(Ok(json)) => json,
        Ok(Err(e)) => return Err(format!("the file is not read, nothing written: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(e.to_string()),
    };
    let Some(object) = json.as_object_mut() else {
        return Err("the file is not a JSON object, nothing written".into());
    };
    for (name, value) in sections {
        object.insert(name.clone(), value.clone());
    }
    write_json(path, &json)
}

/// Writes `json` to `path`, creating the folder when it does not exist.
fn write_json(path: &std::path::Path, json: &Json) -> Result<(), String> {
    let text = format!("{}\n", serde_json::to_string_pretty(json).unwrap_or_default());
    if let Some(folder) = path.parent().filter(|f| !f.as_os_str().is_empty()) {
        std::fs::create_dir_all(folder).map_err(|e| format!("not written: {e}"))?;
    }
    std::fs::write(path, text).map_err(|e| format!("not written: {e}"))
}

/// Writes a single key inside the `ui` section, keeping all other keys and sections intact.
fn save_ui_key(path: &std::path::Path, key: &str, value: Json) -> Result<(), String> {
    let mut json: Json = match std::fs::read_to_string(path).map(|t| serde_json::from_str(&t)) {
        Ok(Ok(json)) => json,
        Ok(Err(e)) => return Err(format!("the file is not read, nothing written: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(e.to_string()),
    };
    let Some(object) = json.as_object_mut() else {
        return Err("the file is not a JSON object, nothing written".into());
    };
    match object.entry("ui").or_insert_with(|| json!({})) {
        Json::Object(ui) => {
            ui.insert(key.into(), value);
        }
        other => *other = json!({key: value}),
    }
    write_json(path, &json)
}

/// Writes only `ui.text_color`, keeping the section's other keys.
pub(crate) fn save_text_color(path: &std::path::Path, color: Option<[u8; 3]>) -> Result<(), String> {
    save_ui_key(path, "text_color", color.map_or(Json::Null, |rgb| Json::String(format_hex_color(rgb))))
}

/// Writes only `ui.white_sheet_in_dark`, keeping the section's other keys.
pub(crate) fn save_white_sheet_in_dark(path: &std::path::Path, white: bool) -> Result<(), String> {
    save_ui_key(path, "white_sheet_in_dark", Json::Bool(white))
}

/// The `ui` section as the file writes it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ui_json(
    font: Option<&str>,
    font_size: f32,
    slant: Slant,
    text_color: Option<[u8; 3]>,
    icon_scale: f32,
    default_view_mm: f64,
    side_width: f32,
    white_sheet_in_dark: bool,
    reopen_last_files: bool,
) -> Json {
    json!({
        "font": font.unwrap_or("auto"),
        "font_size": font_size,
        "slant": slant_word(slant),
        "text_color": text_color.map(format_hex_color),
        "icon_scale": icon_scale,
        "default_view_mm": default_view_mm,
        "side_width": side_width,
        "white_sheet_in_dark": white_sheet_in_dark,
        "reopen_last_files": reopen_last_files,
    })
}

/// Files that were open in the previous session, saved beside `settings.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LastSession {
    #[serde(default)]
    pub files: Vec<PathBuf>,
    #[serde(default)]
    pub active: Option<PathBuf>,
}

/// Path to `last_session.json`, stored beside `settings.json`.
pub fn last_session_path(settings_path: &std::path::Path) -> PathBuf {
    match settings_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("last_session.json"),
        _ => PathBuf::from("last_session.json"),
    }
}

/// Reads the saved session from `path`, returning an empty session if missing or invalid.
pub fn load_last_session(path: &std::path::Path) -> LastSession {
    let Ok(text) = std::fs::read_to_string(path) else {
        return LastSession::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

/// Best-effort write of the saved session to `path`.
pub fn save_last_session(path: &std::path::Path, session: &LastSession) {
    let payload = if session.files.is_empty() {
        json!({"files": [], "active": Json::Null})
    } else {
        serde_json::to_value(session).unwrap_or_else(|_| json!({"files": [], "active": Json::Null}))
    };
    let _ = write_json(path, &payload);
}

/// Opens the file at `path` in the system's own program for it: the settings file, as the
/// engineer asked to see it.
pub fn open(path: &std::path::Path) -> Result<(), String> {
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "start", ""]);
        command
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else {
        std::process::Command::new("xdg-open")
    };
    command.arg(path).spawn().map(drop).map_err(|e| format!("not opened: {e}"))
}

/// The `fillet_presets` section (D284): the radiuses as the file writes them.
pub(crate) fn fillet_json(fillet: &[f64]) -> Json {
    Json::Array(fillet.iter().map(|r| json!(short_save(*r))).collect())
}

/// The `chamfer_presets` section (D284): a size, or a pair of two.
pub(crate) fn chamfer_json(chamfer: &[crate::presets::ChamferPreset]) -> Json {
    Json::Array(
        chamfer
            .iter()
            .map(|(a, b)| match b {
                None => json!(short_save(*a)),
                Some(crate::presets::Dimension::Length(b)) => json!([short_save(*a), short_save(*b)]),
                Some(crate::presets::Dimension::Angle(b)) => json!([short_save(*a), format!("{}d", short_save(*b))]),
            })
            .collect(),
    )
}

/// The `keys` section (D132, D376): the differences from the defaults, each written as the file
/// takes it — a key given to an action, or a key taken off with `"action": null`. The keys taken
/// off go first, so that a key given to an action is not taken off again.
pub(crate) fn keys_json(keys: &Keys) -> Json {
    let mut entries = Vec::new();
    let mut taken_off: Vec<KeyboardShortcut> = Vec::new();
    for a in &ACTIONS {
        if let (None, Some(default)) = (keys.get(a.act), a.key)
            && !taken_off.contains(&default)
        {
            taken_off.push(default);
            entries.push(json!({"key": default.format(&egui::ModifierNames::NAMES, false), "action": Json::Null}));
        }
    }
    for a in &ACTIONS {
        let in_force = keys.get(a.act);
        if in_force == a.key.as_ref() {
            continue;
        }
        if let Some(key) = in_force {
            entries.push(json!({"key": key.format(&egui::ModifierNames::NAMES, false), "action": a.name}));
        }
    }
    Json::Array(entries)
}

/// A number as the settings file and the settings table write it: a point, no trailing zeros.
pub(crate) fn point(x: f64) -> String {
    let s = format!("{x:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// Rounds to the 6th decimal, as the sketch's numbers are kept.
fn short_save(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

/// Applies one entry of `keys`; an action losing its key to it is said in `problems`.
fn apply(keys: &mut Keys, entry: &Json, problems: &mut Vec<String>) -> Result<(), String> {
    let text = entry["key"].as_str().ok_or("no `key`")?;
    let key = shortcut(text).ok_or_else(|| key_problem(text))?;
    match &entry["action"] {
        Json::Null if entry.get("action").is_some() => {
            let had = keys.with(&key);
            if had.is_empty() {
                return Err("no action has this key".into());
            }
            for act in had {
                keys.set(act, None);
            }
        }
        Json::String(name) => {
            let a = ACTIONS.iter().find(|a| a.name == name).ok_or_else(|| format!("no action `{name}`; the menu shows each one's name"))?;
            for lost in keys.set(a.act, Some(key)) {
                problems.push(format!("{text}: `{}` has it no more, `{name}` has", lost.action().name));
            }
        }
        _ => return Err("`action` is an action's name, or null to take the key off".into()),
    }
    Ok(())
}

/// A key as written: modifiers and a key joined by `+`, in any case ("ctrl+shift+s", "F2").
pub(crate) fn shortcut(text: &str) -> Option<KeyboardShortcut> {
    let mut parts: Vec<&str> = text.split('+').map(str::trim).collect();
    let key = parts.pop()?;
    let mut modifiers = Modifiers::NONE;
    for m in parts {
        modifiers = modifiers.plus(match m.to_lowercase().as_str() {
            "ctrl" | "cmd" | "command" => Modifiers::COMMAND,
            "shift" => Modifiers::SHIFT,
            "alt" => Modifiers::ALT,
            _ => return None,
        });
    }
    let capitalised = |s: &str| s.chars().take(1).flat_map(char::to_uppercase).chain(s.chars().skip(1)).collect::<String>();
    let key = Key::from_name(key).or_else(|| Key::from_name(&capitalised(&key.to_lowercase()))).or_else(|| Key::from_name(&key.to_uppercase()))?;
    Some(KeyboardShortcut::new(modifiers, key))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::actions::Act;

    fn ctrl(key: Key) -> KeyboardShortcut {
        KeyboardShortcut::new(Modifiers::COMMAND, key)
    }

    #[test]
    fn keys_as_written() {
        assert_eq!(shortcut("Ctrl+Shift+S"), Some(KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::S)));
        assert_eq!(shortcut("ctrl + y"), Some(ctrl(Key::Y)));
        assert_eq!(shortcut("delete"), Some(KeyboardShortcut::new(Modifiers::NONE, Key::Delete)));
        assert_eq!(shortcut("f2"), Some(KeyboardShortcut::new(Modifiers::NONE, Key::F2)));
        assert_eq!(shortcut("Hyper+S"), None);
        assert_eq!(shortcut("Ctrl+"), None);
    }

    /// Only differences: the rest keep their defaults; a key moved, one taken off.
    #[test]
    fn differences_from_the_defaults() {
        let text = json!({"keys": [{"key": "Ctrl+Shift+Z", "action": "edit.redo"}, {"key": "Ctrl+W", "action": null}]}).to_string();
        let Settings { keys, problems, .. } = parse(&text);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(keys.get(Act::Redo), Some(&KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)));
        assert_eq!(keys.get(Act::Close), None);
        assert_eq!(keys.get(Act::Undo), Some(&ctrl(Key::Z)));
    }

    /// What cannot be applied is said, and the rest applies; a key taken from another action
    /// is said too.
    #[test]
    fn problems_said() {
        let text = json!({
            "keys": [
                {"key": "Ctrl+S", "action": "sketch.line"},
                {"key": "Ctrl+Q", "action": "file.quit"},
                {"key": "Hyper+Q", "action": "file.exit"},
                {"key": "Ctrl+F12", "action": null},
                {"action": "file.exit"},
                {"key": "Ctrl+Q", "action": "file.exit"}
            ],
            "layuot": {}
        })
        .to_string();
        let Settings { keys, problems, .. } = parse(&text);
        assert_eq!(keys.get(Act::Line), Some(&ctrl(Key::S)));
        assert_eq!(keys.get(Act::Save), None);
        assert_eq!(keys.get(Act::Exit), Some(&ctrl(Key::Q)));
        let said = problems.join("\n");
        for part in [
            "`layuot`: no such section",
            "`file.save` has it no more",
            "no action `file.quit`",
            "`Hyper+Q` is not a key",
            "no action has this key",
            "no `key`",
        ] {
            assert!(said.contains(part), "{part}:\n{said}");
        }
        assert_eq!(problems.len(), 6, "{said}");
    }

    /// The theme is one of the three words; anything else is said.
    #[test]
    fn the_theme_is_one_of_the_three() {
        for (w, pref) in THEMES {
            assert_eq!(word(pref), w, "the reverse");
        }
        assert_eq!(parse(&json!({"theme": "dark"}).to_string()).theme, Some(egui::ThemePreference::Dark));
        assert_eq!(parse("{}").theme, None);
        let Settings { theme, problems, .. } = parse(&json!({"theme": "blue"}).to_string());
        assert_eq!(theme, None);
        assert!(problems.join("\n").contains("`theme`: system, light or dark"), "{problems:?}");
    }

    /// The language is a code the window has, or `system`; anything else is said.
    #[test]
    fn the_language_is_one_the_window_has() {
        assert_eq!(parse(&json!({"language": "ru"}).to_string()).language.as_deref(), Some("ru"));
        assert_eq!(parse("{}").language, None);
        let Settings { language, problems, .. } = parse(&json!({"language": "klingon"}).to_string());
        assert_eq!(language, None);
        assert!(problems.join("\n").contains("`language`: one of system, en, ru"), "{problems:?}");
    }

    #[test]
    fn the_tables_are_zoomed() {
        assert_eq!(parse(&json!({"table": {"zoom": 1.5}}).to_string()).table_zoom, 1.5);
        assert_eq!(parse("{}").table_zoom, 1.0);
        let Settings { table_zoom, problems, .. } = parse(&json!({"table": {"zoom": 10}}).to_string());
        assert_eq!(table_zoom, 1.0);
        assert!(problems.join("\n").contains("`table`: `zoom` from 0.5 to 4"), "{problems:?}");
    }

    #[test]
    fn personal_drawing_colors_round_trip_without_changing_other_settings() {
        let path = std::env::temp_dir().join(format!("mcadr-screen-colors-{}.json", std::process::id()));
        std::fs::write(&path, r##"{"theme":"dark","drawing_screen_colors":{"dimension_line":"#01abFF","unknown":"#ffaabb","text":"red"}}"##).unwrap();
        let settings = load(Some(&path));
        assert_eq!(settings.problems.len(), 2);
        assert_eq!(settings.screen_colors, BTreeMap::from([("dimension_line".into(), [1, 171, 255])]));
        save_screen_colors(&path, &settings.screen_colors).unwrap();
        let saved = load(Some(&path));
        assert!(saved.problems.is_empty());
        assert_eq!(saved.screen_colors, settings.screen_colors);
        assert_eq!(saved.theme, Some(egui::ThemePreference::Dark));
        save_screen_colors(&path, &BTreeMap::new()).unwrap();
        assert!(load(Some(&path)).screen_colors.is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn tab_colors_are_parsed_with_valid_keys_and_colors() {
        let def = parse("{}");
        assert!(def.tab_colors.is_empty());
        let valid = parse(r##"{"ui_tab_colors":{"part":"#112233","drawing":"#01abFF","assembly":"#FF00aa"}}"##);
        assert!(valid.problems.is_empty(), "{:?}", valid.problems);
        assert_eq!(
            valid.tab_colors,
            BTreeMap::from([("part".into(), [17, 34, 51]), ("drawing".into(), [1, 171, 255]), ("assembly".into(), [255, 0, 170])])
        );
        let bad = parse(r##"{"ui_tab_colors":{"part":"#112233","drawing":"red","unknown":"#aabbcc","assembly":7}}"##);
        assert_eq!(bad.tab_colors, BTreeMap::from([("part".into(), [17, 34, 51])]), "valid entries stay");
        assert_eq!(bad.problems.len(), 3, "{:?}", bad.problems);
        assert!(bad.problems.iter().all(|p| p.starts_with("`ui_tab_colors`:")));
        assert!(bad.problems.iter().any(|p| p.contains("drawing")));
        assert!(bad.problems.iter().any(|p| p.contains("unknown")));
        assert!(bad.problems.iter().any(|p| p.contains("assembly")));
        let not_object = parse(r#"{"ui_tab_colors":[]}"#);
        assert!(not_object.tab_colors.is_empty());
        assert!(not_object.problems.join("\n").contains("`ui_tab_colors`: expected an object"));
    }

    #[test]
    fn tab_colors_round_trip_and_keep_other_sections() {
        let path = std::env::temp_dir().join(format!("mcadr-tab-colors-{}.json", std::process::id()));
        std::fs::write(&path, r##"{"theme":"dark","drawing_screen_colors":{"dimension_line":"#01abFF"},"ui":{"font_size":16}}"##).unwrap();
        let colors = BTreeMap::from([("part".into(), [10, 20, 30]), ("drawing".into(), [40, 50, 60])]);
        save_tab_colors(&path, &colors).unwrap();
        let loaded = load(Some(&path));
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        assert_eq!(loaded.tab_colors, colors, "only the chosen keys are saved");
        assert_eq!(loaded.theme, Some(egui::ThemePreference::Dark), "other sections kept");
        assert_eq!(loaded.screen_colors, BTreeMap::from([("dimension_line".into(), [1, 171, 255])]));
        assert_eq!(loaded.ui_font_size, 16.0);
        let raw: Json = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["ui_tab_colors"], json!({"part": "#0a141e", "drawing": "#28323c"}));
        save_tab_colors(&path, &BTreeMap::new()).unwrap();
        let cleared = load(Some(&path));
        assert!(cleared.tab_colors.is_empty());
        assert_eq!(cleared.theme, Some(egui::ThemePreference::Dark), "other sections still kept");
        assert_eq!(cleared.screen_colors, loaded.screen_colors);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn ui_font_and_size_are_parsed_and_validated() {
        let def = parse("{}");
        assert_eq!(def.ui_font, None);
        assert_eq!(def.ui_font_size, crate::fonts::DEFAULT_UI_FONT_SIZE);
        assert_eq!(def.default_view_mm, DEFAULT_VIEW_MM);
        let custom = parse(&json!({"ui": {"font": "GOST2.304-81TypeB-Regular.ttf", "font_size": 16, "default_view_mm": 5000}}).to_string());
        assert!(custom.problems.is_empty());
        assert_eq!(custom.ui_font.as_deref(), Some("GOST2.304-81TypeB-Regular.ttf"));
        assert_eq!(custom.ui_font_size, 16.0);
        assert_eq!(custom.default_view_mm, 5000.0);
        let bad = parse(&json!({"ui": {"font": "auto", "font_size": 40, "default_view_mm": 0}}).to_string());
        assert_eq!(bad.ui_font, None);
        assert_eq!(bad.ui_font_size, crate::fonts::DEFAULT_UI_FONT_SIZE);
        assert_eq!(bad.default_view_mm, DEFAULT_VIEW_MM);
        assert!(bad.problems.join("\n").contains("`ui`: `font_size` from 10 to 28"));
        assert!(bad.problems.join("\n").contains("`ui`: `default_view_mm` from 1 to 1000000"));
    }

    #[test]
    fn ui_slant_and_text_color_are_parsed_and_validated() {
        let def = parse("{}");
        assert_eq!(def.ui_slant, Slant::Slanted);
        assert_eq!(def.ui_text_color, None);
        assert!(def.problems.is_empty(), "{:?}", def.problems);
        let custom = parse(r##"{"ui":{"slant":"upright","text_color":"#01abFF"}}"##);
        assert_eq!(custom.ui_slant, Slant::Regular);
        assert_eq!(custom.ui_text_color, Some([1, 171, 255]));
        assert!(custom.problems.is_empty(), "{:?}", custom.problems);
        let theme = parse(r#"{"ui":{"slant":"slanted","text_color":"theme"}}"#);
        assert_eq!(theme.ui_slant, Slant::Slanted);
        assert_eq!(theme.ui_text_color, None);
        assert!(theme.problems.is_empty(), "{:?}", theme.problems);
        let null = parse(r#"{"ui":{"slant":null,"text_color":null}}"#);
        assert_eq!(null.ui_slant, Slant::Slanted);
        assert_eq!(null.ui_text_color, None);
        assert!(null.problems.is_empty(), "{:?}", null.problems);
        for bad in [json!("italic"), json!("regular"), json!(1)] {
            let s = parse(&json!({"ui": {"slant": bad}}).to_string());
            assert_eq!(s.ui_slant, Slant::Slanted, "{bad}");
            assert!(s.problems.join("\n").contains("`ui`: `slant` is slanted or upright (slanted stands)"), "{bad}: {:?}", s.problems);
        }
        for bad in [json!("red"), json!("#12345"), json!("#gggggg"), json!(12)] {
            let s = parse(&json!({"ui": {"text_color": bad}}).to_string());
            assert_eq!(s.ui_text_color, None, "{bad}");
            assert!(s.problems.join("\n").contains("`ui`: `text_color` is #RRGGBB or theme"), "{bad}: {:?}", s.problems);
        }
    }

    #[test]
    fn ui_section_round_trips_slant_and_text_color_keeping_other_ui_fields() {
        let dir = std::env::temp_dir().join(format!("mcadr-ui-slant-color-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"theme":"dark"}"#).unwrap();
        let section = ui_json(Some("GOST2.304-81TypeB-Regular.ttf"), 16.0, Slant::Regular, Some([17, 34, 51]), 1.5, 500.0, 420.0, true, true);
        save(&path, &[("ui".into(), section)]).unwrap();
        let read = load(Some(&path));
        assert!(read.problems.is_empty(), "{:?}", read.problems);
        assert_eq!(read.ui_font.as_deref(), Some("GOST2.304-81TypeB-Regular.ttf"));
        assert_eq!(read.ui_font_size, 16.0);
        assert_eq!(read.ui_slant, Slant::Regular);
        assert_eq!(read.ui_text_color, Some([17, 34, 51]));
        assert_eq!(read.icon_scale, 1.5);
        assert_eq!(read.default_view_mm, 500.0);
        assert_eq!(read.side_width, 420.0);
        assert!(read.drawing_white_sheet_in_dark);
        assert!(read.reopen_last_files);
        assert_eq!(read.theme, Some(egui::ThemePreference::Dark), "other sections kept");
        save_text_color(&path, None).unwrap();
        let read = load(Some(&path));
        assert!(read.problems.is_empty(), "{:?}", read.problems);
        assert_eq!(read.ui_text_color, None, "the color is cleared");
        assert_eq!(read.ui_slant, Slant::Regular, "other ui keys kept");
        assert_eq!(read.ui_font.as_deref(), Some("GOST2.304-81TypeB-Regular.ttf"));
        assert_eq!(read.ui_font_size, 16.0);
        assert_eq!(read.icon_scale, 1.5);
        assert_eq!(read.default_view_mm, 500.0);
        assert_eq!(read.side_width, 420.0);
        assert!(read.drawing_white_sheet_in_dark);
        save_white_sheet_in_dark(&path, false).unwrap();
        let read = load(Some(&path));
        assert!(read.problems.is_empty(), "{:?}", read.problems);
        assert!(!read.drawing_white_sheet_in_dark);
        assert_eq!(read.side_width, 420.0);
        let bad = parse(r#"{"ui":{"white_sheet_in_dark":"yes"}}"#);
        assert!(!bad.drawing_white_sheet_in_dark);
        assert!(bad.problems.contains(&WHITE_SHEET_IN_DARK_PROBLEM.to_string()));
        let raw: Json = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["ui"]["text_color"], Json::Null);
        assert_eq!(raw["ui"]["slant"], json!("upright"));
        assert_eq!(raw["ui"]["side_width"], json!(420.0));
        assert_eq!(raw["ui"]["white_sheet_in_dark"], json!(false));
        assert_eq!(raw["ui"]["reopen_last_files"], json!(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reopen_last_files_and_last_session_round_trip() {
        assert!(!parse("{}").reopen_last_files);
        assert!(parse(r#"{"ui":{"reopen_last_files":true}}"#).reopen_last_files);
        let null = parse(r#"{"ui":{"reopen_last_files":null}}"#);
        assert!(!null.reopen_last_files);
        assert!(null.problems.is_empty(), "{:?}", null.problems);
        let bad = parse(r#"{"ui":{"reopen_last_files":"yes"}}"#);
        assert!(!bad.reopen_last_files);
        assert!(bad.problems.contains(&REOPEN_LAST_FILES_PROBLEM.to_string()));

        let dir = std::env::temp_dir().join(format!("mcadr-last-session-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let settings_path = dir.join("settings.json");
        let session_path = last_session_path(&settings_path);
        assert_eq!(session_path, dir.join("last_session.json"));
        assert_eq!(load_last_session(&session_path), LastSession::default());

        let session = LastSession { files: vec![dir.join("a.json"), dir.join("b.mdw")], active: Some(dir.join("b.mdw")) };
        save_last_session(&session_path, &session);
        assert_eq!(load_last_session(&session_path), session);

        save_last_session(&session_path, &LastSession::default());
        let raw: Json = serde_json::from_str(&std::fs::read_to_string(&session_path).unwrap()).unwrap();
        assert_eq!(raw, json!({"files": [], "active": null}));
        assert_eq!(load_last_session(&session_path), LastSession::default());

        std::fs::write(&session_path, "not json").unwrap();
        assert_eq!(load_last_session(&session_path), LastSession::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn icon_scale_is_parsed_and_validated() {
        let def = parse("{}");
        assert_eq!(def.icon_scale, 1.0);
        assert!(def.problems.is_empty());
        let custom = parse(&json!({"ui": {"icon_scale": 2.5}}).to_string());
        assert!(custom.problems.is_empty(), "{:?}", custom.problems);
        assert_eq!(custom.icon_scale, 2.5);
        let edges = parse(&json!({"ui": {"icon_scale": 0.5}}).to_string());
        assert!(edges.problems.is_empty());
        assert_eq!(edges.icon_scale, 0.5);
        for bad_value in [json!(0.4), json!(3.1), json!(0), json!(-1), json!("big"), json!(null)] {
            let bad = parse(&json!({"ui": {"icon_scale": bad_value}}).to_string());
            assert_eq!(bad.icon_scale, 1.0, "{bad_value}");
            if bad_value.is_null() {
                assert!(bad.problems.is_empty(), "null means the default");
            } else {
                assert!(bad.problems.join("\n").contains("`ui`: `icon_scale` from 0.5 to 3"), "{bad_value}: {:?}", bad.problems);
            }
        }
    }

    /// The fillet tool's presets (D283): radiuses and chamfer sizes, positive numbers; sorted and
    /// without repeats; an empty list stands for none; what is wrong is said, what is right stays.
    #[test]
    fn the_fillet_tool_has_its_presets() {
        let angles = parse(r#"{"chamfer_presets":[[2,"30°"],[2,30],[2,"30d"]]}"#);
        assert!(angles.problems.is_empty());
        let saved = chamfer_json(&angles.chamfer_presets);
        assert_eq!(saved, json!([[2., 30.], [2., "30d"]]));
        assert_eq!(parse(&json!({"chamfer_presets":saved}).to_string()).chamfer_presets, angles.chamfer_presets);
        let Settings { fillet_presets, chamfer_presets, .. } = parse("{}");
        assert_eq!(fillet_presets, [2.0, 5.0], "the defaults");
        assert_eq!(chamfer_presets, [(2.0, None), (4.0, None)], "the defaults");
        let s = parse(&json!({"fillet_presets": [5, 2, 5, 3], "chamfer_presets": []}).to_string());
        assert_eq!(s.fillet_presets, [2.0, 3.0, 5.0], "sorted, without repeats");
        assert!(s.chamfer_presets.is_empty(), "an empty list is none");
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        let s = parse(&json!({"chamfer_presets": [2, [2, 4], 3, 5, 2]}).to_string());
        assert_eq!(
            s.chamfer_presets,
            [(2.0, None), (2.0, Some(crate::presets::Dimension::Length(4.0))), (3.0, None), (5.0, None)],
            "pairs and numbers, sorted"
        );
        assert!(s.problems.is_empty(), "{:?}", s.problems);
        let Settings { fillet_presets, problems, .. } = parse(&json!({"fillet_presets": [2, "big", -1, 0]}).to_string());
        assert_eq!(fillet_presets, [2.0], "the one that stands, stands");
        let said = problems.join("\n");
        assert!(said.contains("`fillet_presets`: positive numbers"), "{problems:?}");
        let Settings { fillet_presets, problems, .. } = parse(&json!({"fillet_presets": 2}).to_string());
        assert_eq!(fillet_presets, [2.0, 5.0], "not a list: the defaults stand");
        assert!(problems.join("\n").contains("`fillet_presets`: a list of numbers"), "{problems:?}");
        let Settings { chamfer_presets, problems, .. } = parse(&json!({"chamfer_presets": [[2, 0], [1, 2, 3]]}).to_string());
        assert!(chamfer_presets.is_empty(), "wrong entries stand not (an empty list stands)");
        let said = problems.join("\n");
        assert!(said.contains("`chamfer_presets`: a number or a pair"), "{problems:?}");
    }

    /// The editor's save (D284, D376): the sections set into the file, the rest kept; a broken
    /// file is said, nothing written; no file or folder, they are made.
    #[test]
    fn the_sections_are_saved_into_the_settings() {
        let dir = std::env::temp_dir().join(format!("mcadr-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("nested").join("settings.json");
        let presets = || {
            [
                ("fillet_presets".to_string(), fillet_json(&[2.0, 5.0])),
                ("chamfer_presets".to_string(), chamfer_json(&[(2.0, None), (2.0, Some(crate::presets::Dimension::Length(4.0)))])),
            ]
        };
        // No file and no folder: they are made with the two sections.
        crate::settings::save(&path, &presets()).unwrap();
        let said = std::fs::read_to_string(&path).unwrap();
        assert_eq!(parse(&said).fillet_presets, [2.0, 5.0]);
        assert_eq!(parse(&said).chamfer_presets, [(2.0, None), (2.0, Some(crate::presets::Dimension::Length(4.0)))]);
        // A section of the engineer's, one this version does not know, stays; the presets change.
        std::fs::write(&path, r#"{"language": "ru", "metadata_presets": {"a": 1}, "fillet_presets": [3]}"#).unwrap();
        crate::settings::save(
            &path,
            &[("fillet_presets".to_string(), fillet_json(&[2.0])), ("chamfer_presets".to_string(), chamfer_json(&[(4.0, None)]))],
        )
        .unwrap();
        let json: Json = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let s = parse(&json.to_string());
        assert_eq!(s.language.as_deref(), Some("ru"), "the rest kept");
        assert_eq!(json["metadata_presets"]["a"], 1, "a section this version does not know kept");
        assert_eq!(s.fillet_presets, [2.0]);
        assert_eq!(s.chamfer_presets, [(4.0, None)]);
        // A broken file: nothing written, said.
        std::fs::write(&path, "not json").unwrap();
        let err = crate::settings::save(&path, &[("theme".to_string(), json!("dark"))]).unwrap_err();
        assert!(err.contains("not read"), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json", "the file stands");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The `keys` section (D376) holds the differences from the defaults and reads back as the
    /// same keys: one changed, one taken off, one left as it was.
    #[test]
    fn the_keys_are_written_as_the_file_takes_them() {
        let mut keys = Keys::default();
        let redo = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
        keys.set(Act::Redo, Some(redo));
        keys.set(Act::Close, None);
        let written = keys_json(&keys);
        let entries = written.as_array().unwrap();
        assert_eq!(entries.len(), 2, "{written}");
        assert!(entries.iter().any(|e| e["action"] == "edit.redo" && e["key"] == "Ctrl+Shift+Z"), "{written}");
        assert!(entries.iter().any(|e| e["action"].is_null() && e["key"] == "Ctrl+W"), "{written}");
        let read = parse(&json!({"keys": written}).to_string());
        assert!(read.problems.is_empty(), "{:?}", read.problems);
        for a in &ACTIONS {
            assert_eq!(read.keys.get(a.act), keys.get(a.act), "{}", a.name);
        }
        // Back to the defaults: nothing has to be written.
        let mut keys = Keys::default();
        keys.set(Act::Save, Act::Save.action().key);
        assert_eq!(keys_json(&keys), json!([]));
    }

    /// The sketch grid's section: its step, snap and mode with defaults, validation and a round
    /// trip through the file, keeping the other sections.
    #[test]
    fn the_part_grid_is_parsed_and_validated() {
        let def = parse("{}");
        assert_eq!(def.part_grid, PartGrid { step_mm: 1.0, snap: true, enabled: false });
        assert!(def.problems.is_empty(), "{:?}", def.problems);
        let custom = parse(r#"{"part_grid":{"step_mm":0.1,"snap":false,"enabled":true}}"#);
        assert!(custom.problems.is_empty(), "{:?}", custom.problems);
        assert_eq!(custom.part_grid, PartGrid { step_mm: 0.1, snap: false, enabled: true });
        for bad_value in [json!(0.0), json!(-1.0), json!(0.0001), json!(20000.0), json!("1"), Json::Null] {
            let text = json!({"part_grid": {"step_mm": bad_value}}).to_string();
            let bad = parse(&text);
            assert_eq!(bad.part_grid.step_mm, 1.0, "{bad_value}");
            if bad_value.is_null() {
                assert!(bad.problems.is_empty(), "null means the default");
            } else {
                assert!(bad.problems.join("\n").contains("`part_grid`: `step_mm` from 0.001 to 10000"), "{bad_value}: {:?}", bad.problems);
            }
        }
        let bad = parse(r#"{"part_grid":{"step_mm":2,"snap":"yes","enabled":1}}"#);
        assert_eq!(bad.part_grid, PartGrid { step_mm: 2.0, snap: true, enabled: false });
        let said = bad.problems.join("\n");
        assert!(said.contains("`part_grid`: `snap` is true or false"), "{said}");
        assert!(said.contains("`part_grid`: `enabled` is true or false"), "{said}");
        let not_object = parse(r#"{"part_grid":[]}"#);
        assert_eq!(not_object.part_grid, PartGrid::default());
        assert!(not_object.problems.join("\n").contains("`part_grid`: expected an object"), "{:?}", not_object.problems);
        let dir = std::env::temp_dir().join(format!("mcadr-part-grid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"theme":"dark","ui":{"font_size":16}}"#).unwrap();
        let grid = PartGrid { step_mm: 0.5, snap: false, enabled: true };
        save(&path, &[("part_grid".to_string(), part_grid_json(&grid))]).unwrap();
        let read = load(Some(&path));
        assert!(read.problems.is_empty(), "{:?}", read.problems);
        assert_eq!(read.part_grid, grid);
        assert_eq!(read.theme, Some(egui::ThemePreference::Dark), "the rest kept");
        assert_eq!(read.ui_font_size, 16.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The side bar's width is kept in `ui.side_width`, checked and kept when other `ui` keys change.
    #[test]
    fn the_side_width_is_parsed_and_validated() {
        let def = parse("{}");
        assert_eq!(def.side_width, DEFAULT_SIDE_WIDTH);
        assert!(def.problems.is_empty());
        let custom = parse(r#"{"ui":{"side_width":420}}"#);
        assert_eq!(custom.side_width, 420.0);
        assert!(custom.problems.is_empty(), "{:?}", custom.problems);
        for bad in [json!(100), json!(900), json!("wide"), json!(null)] {
            let s = parse(&json!({"ui": {"side_width": bad}}).to_string());
            assert_eq!(s.side_width, DEFAULT_SIDE_WIDTH, "{bad}");
            if bad.is_null() {
                assert!(s.problems.is_empty());
            } else {
                assert!(s.problems.join("\n").contains("`ui`: `side_width` from 180 to 800"), "{bad}: {:?}", s.problems);
            }
        }
    }

    #[test]
    fn nesting_profiles_are_parsed_validated_and_saved() {
        let def = parse("{}");
        assert!(def.problems.is_empty());
        assert_eq!(def.nesting.active, DEFAULT_NEST_PROFILE_NAME);
        assert_eq!(def.nesting.active_profile(), default_nest_profile());

        let mut custom = default_nest_profile();
        custom.sheet.width = 1500.0;
        custom.sheet.height = 3000.0;
        custom.kerf = 0.2;
        let mut nesting = NestSettings::default();
        nesting.profiles.insert("Laser 1500x3000".into(), custom.clone());
        nesting.active = "Laser 1500x3000".into();

        let dir = std::env::temp_dir().join(format!("mcadr-nesting-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"theme":"dark"}"#).unwrap();
        save_nesting(&path, &nesting).unwrap();
        let read = load(Some(&path));
        assert!(read.problems.is_empty(), "{:?}", read.problems);
        assert_eq!(read.nesting, nesting);
        assert_eq!(read.nesting.active_profile(), custom);
        assert_eq!(read.theme, Some(egui::ThemePreference::Dark), "other sections kept");

        let bad = parse(r#"{"nesting":{"active":"missing","profiles":{"bad":{"sheet":{"width":0,"height":1000}}}}}"#);
        assert_eq!(bad.nesting.active, DEFAULT_NEST_PROFILE_NAME);
        assert!(!bad.problems.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flat_display_is_parsed_validated_and_saved() {
        let def = parse("{}");
        assert!(def.problems.is_empty(), "{:?}", def.problems);
        assert_eq!(def.flat_display, FlatDisplaySettings { bend_up: FlatBendLineStyle::DashDoubleDot, bend_down: FlatBendLineStyle::Dashed });

        let custom = parse(r#"{"flat_display":{"bend_up":"dash_dot","bend_down":"solid"}}"#);
        assert!(custom.problems.is_empty(), "{:?}", custom.problems);
        assert_eq!(custom.flat_display, FlatDisplaySettings { bend_up: FlatBendLineStyle::DashDot, bend_down: FlatBendLineStyle::Solid });

        let partial = parse(r#"{"flat_display":{"bend_up":"solid"}}"#);
        assert!(partial.problems.is_empty(), "{:?}", partial.problems);
        assert_eq!(partial.flat_display, FlatDisplaySettings { bend_up: FlatBendLineStyle::Solid, bend_down: FlatBendLineStyle::Dashed });

        let bad_fields = parse(r#"{"flat_display":{"bend_up":"dotted","bend_down":123}}"#);
        assert_eq!(bad_fields.flat_display, FlatDisplaySettings::default());
        assert_eq!(bad_fields.problems.len(), 2, "{:?}", bad_fields.problems);

        let not_object = parse(r#"{"flat_display":[]}"#);
        assert_eq!(not_object.flat_display, FlatDisplaySettings::default());
        assert!(not_object.problems.contains(&FLAT_DISPLAY_PROBLEM.to_string()), "{:?}", not_object.problems);

        let serialized = flat_display_json(&custom.flat_display);
        assert_eq!(serialized, json!({"bend_up": "dash_dot", "bend_down": "solid"}));
    }

    #[test]
    fn part_bending_is_parsed_validated_and_saved() {
        use mcadr_bends::{BendKind, BendRule, BendRuleCondition, DieTool, Equipment, PunchTool};

        let def = parse("{}");
        assert!(def.problems.is_empty(), "{:?}", def.problems);
        assert!(def.part_bending.is_empty());
        assert!(def.part_bending.auto_insert_bend_table);
        assert!(!def.part_bending.auto_dimension_bends);
        assert!(def.part_bending.active_table_template.is_empty());
        assert!(def.part_bending.table_templates.is_empty());

        let config = PartBendingConfig {
            equipment: vec![Equipment {
                code: "PB1".into(),
                name: "Press Brake 1".into(),
                max_length_mm: Some(2500.0),
                min_thickness_mm: Some(0.5),
                max_thickness_mm: Some(6.0),
                allowed_kinds: vec![BendKind::Bend, BendKind::Flange],
                allowed_materials: vec!["Steel".into(), "Aluminum".into()],
            }],
            dies: vec![DieTool { code: "V12".into(), angle_deg: 88.0, radius_mm: 1.5, b_mm: 12.0 }],
            punches: vec![PunchTool { code: "P88".into(), angle_deg: 88.0, radius_mm: 1.0, length_mm: 835.0 }],
            rules: vec![BendRule {
                name: "Thin steel".into(),
                condition: BendRuleCondition {
                    kind: Some(BendKind::Flange),
                    materials: vec!["Steel".into(), "Aluminum".into()],
                    min_thickness_mm: Some(0.5),
                    max_thickness_mm: Some(2.0),
                    min_angle_deg: Some(60.0),
                    max_angle_deg: Some(120.0),
                    min_radius_mm: Some(0.5),
                    max_radius_mm: Some(3.0),
                    min_length_mm: Some(10.0),
                    max_length_mm: Some(2000.0),
                },
                equipment: "PB1".into(),
                die: Some("V12".into()),
                punch: Some("P88".into()),
                length_mm: Some(100.0),
                note: Some("Standard setup".into()),
            }],
            auto_insert_bend_table: false,
            auto_dimension_bends: true,
            active_table_template: "Производство (Macros)".into(),
            table_templates: mcadr_bends::BendTableTemplate::default_templates(),
        };

        let dir = std::env::temp_dir().join(format!("mcadr-part-bending-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"theme":"dark","ui":{"font_size":16}}"#).unwrap();
        save_part_bending(&path, &config).unwrap();

        let read = load(Some(&path));
        assert!(read.problems.is_empty(), "{:?}", read.problems);
        assert_eq!(read.part_bending, config);
        assert!(!read.part_bending.auto_insert_bend_table);
        assert!(read.part_bending.auto_dimension_bends);
        assert_eq!(read.part_bending.active_table_template, "Производство (Macros)");
        assert_eq!(read.part_bending.table_templates, mcadr_bends::BendTableTemplate::default_templates());
        assert_eq!(read.theme, Some(egui::ThemePreference::Dark), "other sections kept");
        assert_eq!(read.ui_font_size, 16.0);

        let unknown = parse(r#"{"part_bending":{"equipment":[],"extra_field":1}}"#);
        assert!(unknown.part_bending.is_empty());
        assert!(unknown.problems.iter().any(|p| p.contains("`part_bending`:") && p.contains("extra_field")), "{:?}", unknown.problems);

        let invalid_rule = parse(
            r#"{"part_bending":{
                "equipment":[{"code":"PB1","name":"PB"}],
                "rules":[{"name":"Bad","equipment":"MISSING","die":"V99"}]
            }}"#,
        );
        assert_eq!(invalid_rule.part_bending.equipment.len(), 1);
        assert_eq!(invalid_rule.part_bending.rules.len(), 1);
        assert!(invalid_rule.problems.iter().any(|p| p.contains("unknown equipment `MISSING`")), "{:?}", invalid_rule.problems);
        assert!(invalid_rule.problems.iter().any(|p| p.contains("unknown die `V99`")), "{:?}", invalid_rule.problems);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_file_keeps_the_defaults() {
        let Settings { keys, problems, .. } = parse("{\"keys\": [");
        assert_eq!(keys.get(Act::Save), Some(&ctrl(Key::S)));
        assert!(problems[0].starts_with("not read"), "{problems:?}");
    }
}
