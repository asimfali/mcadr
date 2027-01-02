//! The window's actions (D131): one list behind the menu, the keys and the hints. An action has
//! a name (the one `settings.json` uses), a label, a default key and where it applies; the
//! window says when it is available and runs it. The keys in force are the defaults with the
//! engineer's changes (D132).

use egui::{Key, KeyboardShortcut, Modifiers};

/// Every action, in the order of [`ACTIONS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    New,
    Open,
    Save,
    SaveAs,
    Close,
    Exit,
    Undo,
    Redo,
    SmoothEdges,
    Touchpad,
    Perspective,
    NewSketch,
    Extrude,
    Revolve,
    Select,
    Line,
    Arc,
    Bezier,
    Circle,
    Point,
    Project,
    TrimExtend,
    Fillet,
    Mirror,
    Offset,
    Polygon,
    ProjectSection,
    Dimension,
    Measure,
    Rectangle,
    Tangent,
    NewProject,
    OpenProject,
    CloseProject,
    ExportStep,
    ExportPdf,
    Print,
    Drawing,
    Home,
    LookAt,
    WorkPlane,
    WorkAxis,
    Flange,
    Loft,
    EdgeFinish,
    Rib,
    ToolTable,
    FilletPresets,
    Trim,
    MirrorPart,
    Branch,
    SideBar,
    SideBarRight,
    FlatPane,
    LibraryPane,
    ResetLayout,
    Group,
    Pattern,
    Infer,
    Presets,
    Badges,
    Names,
    Dimensions,
    Grid,
    ImportDxf,
    ParameterTable,
    MaterialTable,
    RuleTable,
    CreateStamp,
    Rename,
    Construction,
    Metadata,
    NextTab,
    PreviousTab,
    Settings,
    NewDrawing,
    DrawingFromModel,
    DrawingSheetAdd,
    DrawingSheetRemove,
    DrawingReload,
    DrawingDimension,
    DrawingSplit,
    DrawingSplitAxis,
    DrawingForPart,
    DrawingToPart,
    DrawingViewAuxiliary,
    DrawingViewLocal,
    DrawingViewDetail,
    DrawingViewCrop,
    DrawingViewLocalSection,
    DrawingViewPartBreak,
    DrawingViewComplexSection,
    DrawingViewFlat,
    DrawingSmartView,
    LinkedProperties,
    DrawingLeader,
    DrawingRoughness,
    DrawingThickness,
}

/// Where an action's key works: anywhere, in the model (no sketch edited), in a sketch, in a
/// model or sketch (not a drawing), or in a standalone drawing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Context {
    Anywhere,
    Model,
    Sketch,
    ModelOrSketch,
    Drawing,
}

impl Context {
    /// Whether a key could run in both: the same key may serve the model and a sketch, never
    /// anywhere and either. `ModelOrSketch` overlaps `Model` and `Sketch` but not `Drawing`.
    fn overlaps(self, other: Self) -> bool {
        self == other
            || self == Context::Anywhere
            || other == Context::Anywhere
            || (self == Context::ModelOrSketch && matches!(other, Context::Model | Context::Sketch))
            || (other == Context::ModelOrSketch && matches!(self, Context::Model | Context::Sketch))
    }
}

pub struct Action {
    pub act: Act,
    pub name: &'static str,
    pub label: &'static str,
    /// What it does, for the hint; empty when the label says it.
    pub about: &'static str,
    /// The default key; the one in force is in [`Keys`].
    pub key: Option<KeyboardShortcut>,
    pub context: Context,
}

const fn action(act: Act, name: &'static str, label: &'static str, about: &'static str, key: Option<KeyboardShortcut>, context: Context) -> Action {
    Action { act, name, label, about, key, context }
}

const fn ctrl(key: Key) -> Option<KeyboardShortcut> {
    Some(KeyboardShortcut::new(Modifiers::COMMAND, key))
}

const fn plain(key: Key) -> Option<KeyboardShortcut> {
    Some(KeyboardShortcut::new(Modifiers::NONE, key))
}

const fn alt(key: Key) -> Option<KeyboardShortcut> {
    Some(KeyboardShortcut::new(Modifiers::ALT, key))
}

use Context::{Anywhere, Drawing, Model, ModelOrSketch, Sketch};

pub const ACTIONS: [Action; 98] = [
    action(Act::New, "file.new", "New", "An empty model", ctrl(Key::N), Anywhere),
    action(Act::Open, "file.open", "Open…", "A model from a file; a .json dropped on the window opens too", ctrl(Key::O), Anywhere),
    action(Act::Save, "file.save", "Save", "", ctrl(Key::S), Anywhere),
    action(Act::SaveAs, "file.save_as", "Save as…", "", Some(KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::S)), Anywhere),
    action(Act::Close, "file.close", "Close tab", "Close the tab: its model goes, an empty one stays", ctrl(Key::W), Anywhere),
    action(Act::Exit, "file.exit", "Exit", "", None, Anywhere),
    action(Act::Undo, "edit.undo", "Undo", "", ctrl(Key::Z), Anywhere),
    action(Act::Redo, "edit.redo", "Redo", "", ctrl(Key::Y), Anywhere),
    action(
        Act::SmoothEdges,
        "view.smooth_edges",
        "Smooth edges",
        "Multisampling (MSAA ×4) when the view is still; while it turns, frames are drawn without it",
        None,
        Anywhere,
    ),
    action(
        Act::Touchpad,
        "view.touchpad",
        "Touchpad",
        "Two fingers move the view, a pinch zooms; off, the wheel zooms. Space with a drag moves the view either way",
        None,
        Anywhere,
    ),
    action(
        Act::Perspective,
        "view.perspective",
        "Perspective",
        "Far things look smaller, as to the eye; off (the default), lengths across the view are true, as on a drawing",
        None,
        Anywhere,
    ),
    action(
        Act::NewSketch,
        "sketch.new",
        "New sketch",
        "Then click an origin plane or a plane face; Enter or a right click: XY, picked from the start",
        plain(Key::S),
        Model,
    ),
    action(
        Act::Extrude,
        "part.extrude",
        "Extrude",
        "Extrude the open, unused or selected sketch. In the model, E also picks bends and flanges on sheet metal.",
        plain(Key::E),
        Anywhere,
    ),
    action(
        Act::Revolve,
        "model.revolve",
        "Revolve",
        "A closed profile of a sketch turns about a line of it into a body; one line beside the axis with a sheet rule chosen: \
         rolled sheet metal, a shell or a cone, with a gap at the seam",
        plain(Key::R),
        ModelOrSketch,
    ),
    action(Act::Select, "sketch.select", "Select", "Select and drag (Esc)", None, Sketch),
    action(Act::Line, "sketch.line", "Line", "Lines in a chain; T or a drag from its end: a tangent arc; Esc ends", plain(Key::L), Sketch),
    action(Act::Arc, "sketch.arc", "Arc", "Start, end, a point on the arc; a typed radius fixes it", None, Sketch),
    action(
        Act::Bezier,
        "sketch.bezier",
        "Bezier",
        "Cubic Bezier curve: smooth tangent by default, drag to pull handles, Alt+click for a corner; Enter or Esc ends",
        plain(Key::B),
        Sketch,
    ),
    action(Act::Circle, "sketch.circle", "Circle", "Centre, then a point on it", plain(Key::C), Sketch),
    action(Act::Point, "sketch.point", "Point", "A point", plain(Key::Period), Sketch),
    action(
        Act::Project,
        "sketch.project",
        "Project",
        "Click an edge or vertex of a body, or a point, line, arc or circle of another sketch: it follows its source; drag to turn the view and see what lies under other parts; Esc ends",
        plain(Key::P),
        Sketch,
    ),
    action(
        Act::TrimExtend,
        "sketch.trim_extend",
        "Trim / extend",
        "Click a piece of a curve between crossings: it goes; a curve crossing nothing: its end goes on to the next curve; \
         Shift held: the nearer end goes on; Esc ends",
        plain(Key::X),
        Sketch,
    ),
    action(
        Act::Fillet,
        "sketch.fillet",
        "Fillet / chamfer",
        "Type the size, then click a corner, or inside a region: all its corners, of one radius; Tab: chamfer or fillet; Esc ends",
        plain(Key::F),
        Sketch,
    ),
    action(
        Act::Mirror,
        "sketch.mirror",
        "Mirror",
        "Select points and curves, M, then click the axis line: a copy across it, held symmetric (delete the ties to free it); Tab: the original goes; Esc ends",
        plain(Key::M),
        Sketch,
    ),
    action(
        Act::Offset,
        "sketch.offset",
        "Offset",
        "Type the size, then click a line, an arc or a circle: the chain it is in, copied on the cursor's side at that size; Shift: both sides; Tab: the middle line between two walls; Esc ends",
        plain(Key::O),
        Sketch,
    ),
    action(Act::Polygon, "sketch.polygon", "Polygon", "A regular polygon along a circle or arc; type the sides count", plain(Key::N), Sketch),
    action(
        Act::ProjectSection,
        "sketch.project_section",
        "Project cut edges",
        "The section of every body before the sketch by its plane, as a profile: it follows the bodies",
        None,
        Sketch,
    ),
    action(
        Act::Dimension,
        "sketch.dimension",
        "Dimension",
        "Click a line, an arc or a circle; a point, then a line; two points, then where it goes. Frame two lines: their angle",
        plain(Key::D),
        Sketch,
    ),
    action(
        Act::Measure,
        "tools.measure",
        "Measure",
        "For now in a sketch: click a point, a curve or a pattern's copy, then another: the distance or the angle; a click inside a closed region: its area; Shift adds to it; Esc or F3 ends",
        plain(Key::F3),
        Anywhere,
    ),
    action(Act::Rectangle, "sketch.library_first", "Rectangle", "The first element of the library", None, Sketch),
    action(Act::Tangent, "sketch.tangent_arc", "Tangent arc", "The next segment of the line: an arc tangent to the last one", plain(Key::T), Sketch),
    action(Act::NewProject, "file.new_project", "New project…", "A folder made a project: new models and exports go into it", None, Anywhere),
    action(Act::OpenProject, "file.open_project", "Open project…", "New models, dialogs and the library work in it", None, Anywhere),
    action(Act::CloseProject, "file.close_project", "Close project", "Back to the folder beside the program", None, Anywhere),
    action(
        Act::ExportStep,
        "file.export_step",
        "Export STEP…",
        "The model's bodies for other CADs (AP242, mm), with volume, area and centre of mass to check them by; \
         what STEP has no exact type for is written as B-splines only if you agree",
        None,
        Anywhere,
    ),
    action(Act::ExportPdf, "file.export_pdf", "Export PDF…", "Export the drawing sheets as a vector PDF", None, Anywhere),
    action(
        Act::Print,
        "file.print",
        "Print",
        "Print PDF books of all open standalone drawing tabs into the project's pdf folder without a dialog; existing files are overwritten",
        ctrl(Key::P),
        Anywhere,
    ),
    action(Act::Drawing, "view.drawing", "Drawing", "Show sheets and their unfold views", None, Anywhere),
    action(
        Act::Home,
        "view.home",
        "Home view",
        "The default direction, the whole model in view; the house over the navigation cube",
        plain(Key::F6),
        Model,
    ),
    action(Act::LookAt, "view.look_at", "Look at", "Then click a face or a plane: the view straight at it", plain(Key::PageUp), Model),
    action(
        Act::WorkPlane,
        "model.plane",
        "Plane",
        "A work plane: click an origin plane, a work plane or a plane face, then type its offset (a number or a formula)",
        plain(Key::P),
        Model,
    ),
    action(Act::WorkAxis, "model.axis", "Axis", "Create an axis from a cylindrical face or a point in a planar sketch", plain(Key::Backslash), Model),
    action(
        Act::Flange,
        "sheet.flange",
        "Flange",
        "A bend and a wall on edges of sheet metal: its ends or its walls along its sides; click the edges (Shift adds), Enter",
        None,
        Model,
    ),
    action(Act::Loft, "sheet.loft", "Loft flange", "A sheet metal transition between two sketch profiles", plain(Key::L), Model),
    action(
        Act::EdgeFinish,
        "model.edge_finish",
        "Edge",
        "Pick edges or a flat end face. Tab switches between fillet and chamfer. Enter 2×5 or 2×30d, use M or Space to swap sides and Up or Down to select a preset",
        plain(Key::F),
        Model,
    ),
    action(
        Act::Rib,
        "sheet.rib",
        "Rib",
        "A rib rolled by a punch press tool along the open lines of a sketch on a flat wall; the blank does not change",
        plain(Key::B),
        Model,
    ),
    action(
        Act::ToolTable,
        "view.tool_table",
        "Tools",
        "The punch press's tools of the library: diameter, depth, shoulder radius, shortest path",
        None,
        Anywhere,
    ),
    action(
        Act::FilletPresets,
        "view.fillet_presets",
        "Fillet presets",
        "The fillet radii and chamfer sizes offered by the arrow keys, stored in settings.json (D283, D284)",
        None,
        Anywhere,
    ),
    action(
        Act::Trim,
        "sheet.trim",
        "Trim by plane",
        "Rolled sheet metal cut by a work plane: click the plane; the part on the side of its arrow goes, Other side keeps it instead",
        None,
        Model,
    ),
    action(
        Act::MirrorPart,
        "part.mirror",
        "Mirror",
        "Select a part or sheet operations, press M, then click a plane or a flat face. A selected flange proposes a midplane. Mirror a part or turn it half a turn in Bodies mode. Mirror operations into the same sheet in Elements mode.",
        plain(Key::M),
        Model,
    ),
    action(
        Act::Branch,
        "sheet.branch",
        "Pipe branch",
        "A branch pipe set on a main one, both rolled shells: click the main pipe, then the branch; the main gets a hole for the branch's bore, the branch's end is cut to sit on it",
        None,
        Model,
    ),
    action(Act::SideBar, "view.side_bar", "Side bar", "The sections of the icon chosen on the activity bar", ctrl(Key::B), Anywhere),
    action(Act::SideBarRight, "view.side_bar_right", "Side bar on the right", "The activity bar and side bar at the right edge", None, Anywhere),
    action(
        Act::FlatPane,
        "view.flat_pane",
        "Flat pattern",
        "The flat blank in a pane beside the 3D view; drag its tab to put it elsewhere",
        None,
        Anywhere,
    ),
    action(Act::LibraryPane, "view.library_pane", "Library", "Show or hide the library pane", None, Anywhere),
    action(
        Act::ResetLayout,
        "view.reset_layout",
        "Reset layout",
        "The panes, the side bar and the window back as a first run has them",
        None,
        Anywhere,
    ),
    action(Act::Group, "sketch.group", "Group", "Group selected sketch geometry or selected model features", plain(Key::G), Anywhere),
    action(
        Act::Pattern,
        "sketch.pattern",
        "Pattern",
        "Copies, by what is selected: a point or a circle — around it; one or two lines — a grid along them; \
         lines and arcs closed into a contour, or a group — filling it or along its outline; an open chain — along it, or parallel copies up to what stops them; \
         nothing — a grid along the axes. Copies selected: shifted, left out, their pattern edited. \
         Then pick what to copy. The right button held on the sketch does the same. On a sheet, pick operations to copy along the axes of the blank",
        plain(Key::A),
        ModelOrSketch,
    ),
    action(
        Act::Infer,
        "sketch.infer",
        "Infer constraints",
        "A line drawn takes the constraint it leans to (horizontal, vertical, parallel, perpendicular); off: it goes where you click",
        plain(Key::F7),
        Sketch,
    ),
    action(
        Act::Presets,
        "sketch.presets",
        "By presets",
        "A library element with presets is placed by one of them: the up and down arrow keys pick it from the list by the cursor, a click puts it",
        plain(Key::F4),
        Sketch,
    ),
    action(
        Act::Badges,
        "sketch.badges",
        "Badges",
        "Badges of the geometric constraints: click one to select it, Del removes it",
        plain(Key::F8),
        Sketch,
    ),
    action(Act::Names, "sketch.names", "Names", "The names of points, curves, groups and patterns", plain(Key::F9), Sketch),
    action(
        Act::Dimensions,
        "sketch.dimensions",
        "Dimensions",
        "The dimensions' values; hidden, a crowded sketch reads (the dimension tool shows them)",
        plain(Key::F10),
        Sketch,
    ),
    action(
        Act::Grid,
        "sketch.grid",
        "Grid",
        "Show the sketch grid as dots and snap the cursor to its visible step; the step and snap are in Settings, Part",
        plain(Key::F5),
        Sketch,
    ),
    action(
        Act::ImportDxf,
        "sketch.import_dxf",
        "Import DXF…",
        "Import lines, arcs, circles and polylines from a DXF as the sketch's own geometry; endpoints and centres closer than 0.001 mm are joined",
        None,
        Sketch,
    ),
    action(
        Act::ParameterTable,
        "view.parameter_table",
        "Parameters table",
        "The model's parameters in a window of their own: Excel ranges paste in and copy out",
        None,
        Anywhere,
    ),
    action(
        Act::MaterialTable,
        "view.material_table",
        "Materials",
        "The library's materials in a window of their own: name, designation, density, description",
        None,
        Anywhere,
    ),
    action(Act::RuleTable, "view.rule_table", "Rules", "Rules of the library by material: sheet (thickness, bend radius) or part", None, Anywhere),
    action(
        Act::CreateStamp,
        "feature.create_stamp",
        "Create stamp",
        "Select the section, then Ctrl-click the boundary in the tree",
        plain(Key::C),
        Model,
    ),
    action(
        Act::Rename,
        "feature.rename",
        "Rename",
        "A feature's title in the tree: any text; the key stays (F2 or a second click on the row)",
        plain(Key::F2),
        Model,
    ),
    action(
        Act::Construction,
        "sketch.construction",
        "Construction",
        "The selected lines, arcs and circles between profile and construction geometry; nothing selected: draw construction geometry or not",
        plain(Key::Q),
        Sketch,
    ),
    action(Act::Metadata, "sketch.metadata", "Metadata", "Properties of the selected tree feature or sketch elements", plain(Key::F12), Anywhere),
    action(Act::NextTab, "view.next_tab", "Next tab", "The tab after this one: the window shows it", ctrl(Key::Tab), Anywhere),
    action(
        Act::PreviousTab,
        "view.previous_tab",
        "Previous tab",
        "The tab before this one: the window shows it",
        Some(KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Tab)),
        Anywhere,
    ),
    action(
        Act::Settings,
        "view.settings",
        "Settings…",
        "The window's settings: keys, language, theme, zoom, presets and the settings file",
        Some(KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::P)),
        Anywhere,
    ),
    action(Act::NewDrawing, "file.new_drawing", "New drawing…", "An empty standalone drawing saved to a file", ctrl(Key::D), Anywhere),
    action(
        Act::DrawingFromModel,
        "file.drawing_from_model",
        "Drawing from model…",
        "A standalone drawing of the active model, saved to a file; the model and its file stay unchanged",
        None,
        Anywhere,
    ),
    action(
        Act::DrawingSheetAdd,
        "drawing.sheet_add",
        "Add sheet",
        "A new sheet with the selected sheet's standard and format",
        plain(Key::S),
        Drawing,
    ),
    action(Act::DrawingSheetRemove, "drawing.sheet_remove", "Remove sheet", "The selected sheet; the last sheet cannot be removed", None, Anywhere),
    action(
        Act::DrawingReload,
        "drawing.reload",
        "Refresh drawing",
        "Read the drawing and linked models again; unsaved changes are asked about",
        None,
        Anywhere,
    ),
    action(
        Act::DrawingDimension,
        "drawing.dimension",
        "Smart dimension",
        "Click drawing geometry: one or two picks, then where the dimension goes; Tab switches the type, D or Esc ends",
        plain(Key::D),
        Drawing,
    ),
    action(
        Act::DrawingSplit,
        "view.drawing_split",
        "Split drawing view",
        "Show the part beside the drawing, or the drawing alone",
        plain(Key::F11),
        Anywhere,
    ),
    action(
        Act::DrawingSplitAxis,
        "view.drawing_split_axis",
        "Switch split orientation",
        "Put the part above the drawing or beside it",
        Some(KeyboardShortcut::new(Modifiers::SHIFT, Key::F11)),
        Anywhere,
    ),
    action(
        Act::DrawingForPart,
        "drawing.for_part",
        "Part drawing",
        "Open the drawing of the selected body and execution; choose one when several match, create one when none does",
        None,
        Anywhere,
    ),
    action(
        Act::DrawingToPart,
        "drawing.to_part",
        "Part",
        "Show the model of the selected drawing view beside the drawing, turned to the view's direction",
        None,
        Anywhere,
    ),
    action(
        Act::DrawingViewAuxiliary,
        "drawing.view_auxiliary",
        "Auxiliary view",
        "Create an auxiliary view looking perpendicular to a picked edge or inclined surface",
        None,
        Drawing,
    ),
    action(
        Act::DrawingViewLocal,
        "drawing.view_local",
        "Local view",
        "Create a local view showing a selected region of a parent view",
        None,
        Drawing,
    ),
    action(
        Act::DrawingViewDetail,
        "drawing.view_detail",
        "Detail view",
        "Create an enlarged detail view from a circle or boundary on a parent view",
        None,
        Drawing,
    ),
    action(Act::DrawingViewCrop, "drawing.view_crop", "Crop view", "Crop a drawing view along a boundary line or closed contour", None, Drawing),
    action(
        Act::DrawingViewLocalSection,
        "drawing.view_local_section",
        "Local section",
        "Create a local section cut inside a closed boundary on a parent view",
        None,
        Drawing,
    ),
    action(
        Act::DrawingViewPartBreak,
        "drawing.view_part_break",
        "Part break",
        "Shorten a long drawing view by breaking out a segment along an axis",
        None,
        Drawing,
    ),
    action(
        Act::DrawingViewComplexSection,
        "drawing.view_complex_section",
        "Complex section",
        "Create a stepped, broken or planar section cut along a polyline",
        None,
        Drawing,
    ),
    action(Act::DrawingViewFlat, "drawing.view_flat", "Flat pattern view", "Place an unfold flat pattern on the active sheet", None, Drawing),
    action(
        Act::DrawingSmartView,
        "drawing.smart_view",
        "Smart view",
        "Context-aware drawing view tool: base, projection, detail, section, crop and part break (Tab switches mode, Space cycles optimal slots)",
        plain(Key::A),
        Drawing,
    ),
    action(
        Act::LinkedProperties,
        "document.linked_properties",
        "Linked properties",
        "Edit properties of linked models, variants and project files in a table",
        alt(Key::C),
        Anywhere,
    ),
    action(
        Act::DrawingLeader,
        "drawing.leader",
        "Leader / note",
        "Click a contour, surface or point (N adds another pointer), then the shelf position; type above/below inline, Enter places it and keeps the tool active, Esc cancels/closes",
        plain(Key::L),
        Drawing,
    ),
    action(
        Act::DrawingRoughness,
        "drawing.roughness",
        "Roughness",
        "Click a contour, hole or surface to place a GOST 2.309 sign (it turns to the surface, or moves onto a leader); N adds another leader pointer, Esc closes",
        plain(Key::R),
        Drawing,
    ),
    action(
        Act::DrawingThickness,
        "drawing.thickness",
        "Thickness (s)",
        "Click an edge equal to the sheet thickness for a thickness dimension (Space/click places it), or click inside the part for a thickness s callout; Esc closes",
        plain(Key::T),
        Drawing,
    ),
];

impl Act {
    pub fn action(self) -> &'static Action {
        &ACTIONS[self as usize]
    }
}

/// The key of every action in force, by [`Act`].
pub struct Keys([Option<KeyboardShortcut>; ACTIONS.len()]);

impl Default for Keys {
    fn default() -> Self {
        Self(ACTIONS.map(|a| a.key))
    }
}

impl Keys {
    pub fn get(&self, act: Act) -> Option<&KeyboardShortcut> {
        self.0[act as usize].as_ref()
    }

    /// Gives `act` `key` (none: no key), taken from the actions it would run with too; returns
    /// those.
    pub fn set(&mut self, act: Act, key: Option<KeyboardShortcut>) -> Vec<Act> {
        let mut taken = Vec::new();
        if key.is_some() {
            for a in &ACTIONS {
                if a.act != act && a.context.overlaps(act.action().context) && self.0[a.act as usize] == key {
                    self.0[a.act as usize] = None;
                    taken.push(a.act);
                }
            }
        }
        self.0[act as usize] = key;
        taken
    }

    /// The actions whose key is `key`.
    pub fn with(&self, key: &KeyboardShortcut) -> Vec<Act> {
        ACTIONS.iter().map(|a| a.act).filter(|a| self.get(*a) == Some(key)).collect()
    }

    /// The label with its key, as a checkbox shows it: "Tangent arc (T)".
    pub fn labelled(&self, ctx: &egui::Context, i18n: &crate::i18n::I18n, act: Act) -> String {
        let label = i18n.label(act);
        match self.get(act) {
            Some(k) => format!("{label} ({})", ctx.format_shortcut(k)),
            None => label.to_string(),
        }
    }

    /// The hover text: what it does, its key and its name.
    pub fn hint(&self, ctx: &egui::Context, i18n: &crate::i18n::I18n, act: Act) -> String {
        let a = act.action();
        let about = if a.about.is_empty() { i18n.label(act) } else { i18n.about(act) };
        match self.get(act) {
            Some(k) => format!("{about} ({})\n{}", ctx.format_shortcut(k), a.name),
            None => format!("{about}\n{}", a.name),
        }
    }
}

/// Whether `key` was pressed with exactly its modifiers, taking the press: Ctrl+Shift+S is not
/// Ctrl+S, and Shift+S is not S. Matches `physical_key` first so shortcuts work on non-Latin
/// keyboard layouts (e.g. Russian `ы` for `S`).
pub fn pressed(input: &mut egui::InputState, key: &KeyboardShortcut) -> bool {
    let before = input.events.len();
    input.events.retain(|e| {
        !matches!(
            e,
            egui::Event::Key { key: k, physical_key, pressed: true, modifiers, .. }
                if physical_key.unwrap_or(*k) == key.logical_key && modifiers.matches_exact(key.modifiers)
        )
    });
    input.events.len() < before
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listed_in_order_named_once() {
        for (k, a) in ACTIONS.iter().enumerate() {
            assert_eq!(a.act as usize, k, "{}", a.name);
            assert!(ACTIONS.iter().filter(|b| b.name == a.name).count() == 1, "{} twice", a.name);
        }
    }

    /// No default key runs two actions.
    #[test]
    fn no_key_twice() {
        for (i, a) in ACTIONS.iter().enumerate() {
            for b in &ACTIONS[i + 1..] {
                assert!(!(a.context.overlaps(b.context) && a.key.is_some() && a.key == b.key), "{} and {}", a.name, b.name);
            }
        }
    }

    #[test]
    fn l_starts_loft_in_model_line_in_sketch_and_leader_in_drawing() {
        let keys = Keys::default();
        let key = KeyboardShortcut::new(Modifiers::NONE, Key::L);
        assert_eq!(keys.with(&key), [Act::Line, Act::Loft, Act::DrawingLeader]);
        assert_eq!(Act::Loft.action().context, Context::Model);
        assert_eq!(Act::Line.action().context, Context::Sketch);
        assert_eq!(Act::DrawingLeader.action().context, Context::Drawing);
    }

    #[test]
    fn r_starts_revolve_in_model_and_roughness_in_drawing() {
        let keys = Keys::default();
        let key = KeyboardShortcut::new(Modifiers::NONE, Key::R);
        assert_eq!(keys.with(&key), [Act::Revolve, Act::DrawingRoughness]);
        assert_eq!(Act::Revolve.action().context, Context::ModelOrSketch);
        assert_eq!(Act::DrawingRoughness.action().context, Context::Drawing);
    }

    #[test]
    fn t_starts_tangent_in_sketch_and_thickness_in_drawing() {
        let keys = Keys::default();
        let key = KeyboardShortcut::new(Modifiers::NONE, Key::T);
        assert_eq!(keys.with(&key), [Act::Tangent, Act::DrawingThickness]);
        assert_eq!(Act::Tangent.action().context, Context::Sketch);
        assert_eq!(Act::DrawingThickness.action().context, Context::Drawing);
    }

    #[test]
    fn d_is_smart_dimension_in_a_drawing_and_dimension_in_a_sketch() {
        let keys = Keys::default();
        let key = KeyboardShortcut::new(Modifiers::NONE, Key::D);
        assert_eq!(keys.with(&key), [Act::Dimension, Act::DrawingDimension]);
        assert_eq!(Act::Dimension.action().context, Context::Sketch);
        assert_eq!(Act::DrawingDimension.action().context, Context::Drawing);
    }

    #[test]
    fn n_is_free_for_extra_pointer_in_a_drawing() {
        let key = KeyboardShortcut::new(Modifiers::NONE, Key::N);
        assert!(!Keys::default().with(&key).contains(&Act::DrawingLeader));
        assert!(Keys::default().with(&key).contains(&Act::Polygon));
    }

    #[test]
    fn f_finishes_part_edges_and_sketch_corners() {
        let key = KeyboardShortcut::new(Modifiers::NONE, Key::F);
        assert_eq!(Keys::default().with(&key), [Act::Fillet, Act::EdgeFinish]);
        assert_eq!(Act::EdgeFinish.action().context, Context::Model);
        assert_eq!(Act::Fillet.action().context, Context::Sketch);
    }

    #[test]
    fn work_geometry_shortcuts_respect_the_sketch_context() {
        let keys = Keys::default();
        assert_eq!(keys.with(&KeyboardShortcut::new(Modifiers::NONE, Key::P)), [Act::Project, Act::WorkPlane]);
        assert_eq!(keys.with(&KeyboardShortcut::new(Modifiers::NONE, Key::Backslash)), [Act::WorkAxis]);
        assert_eq!(Act::Project.action().context, Context::Sketch);
        assert_eq!(Act::WorkPlane.action().context, Context::Model);
        assert_eq!(Act::WorkAxis.action().context, Context::Model);
    }

    /// A key given to one action is taken from another it would run with, not from one in
    /// another context.
    #[test]
    fn a_key_taken() {
        let mut keys = Keys::default();
        let s = KeyboardShortcut::new(Modifiers::NONE, Key::S);
        assert_eq!(keys.set(Act::Line, Some(s)), [], "S of the model is not the sketch's");
        assert_eq!(keys.with(&s), [Act::NewSketch, Act::Line, Act::DrawingSheetAdd]);
        let ctrl_s = Act::Save.action().key;
        assert_eq!(keys.set(Act::Line, ctrl_s), [Act::Save], "Ctrl+S works in a sketch too");
        assert_eq!((keys.get(Act::Save), keys.get(Act::Line)), (None, ctrl_s.as_ref()));
    }

    #[test]
    fn new_part_and_new_drawing_have_separate_shortcuts() {
        let keys = Keys::default();
        assert_eq!(keys.with(&KeyboardShortcut::new(Modifiers::COMMAND, Key::N)), [Act::New]);
        assert_eq!(keys.with(&KeyboardShortcut::new(Modifiers::COMMAND, Key::D)), [Act::NewDrawing]);
    }

    #[test]
    fn ctrl_p_prints_without_export_dialog_shortcut() {
        let keys = Keys::default();
        let key = KeyboardShortcut::new(Modifiers::COMMAND, Key::P);
        assert_eq!(keys.with(&key), [Act::Print]);
        assert_eq!(keys.get(Act::ExportPdf), None);
        assert_eq!(Act::Print.action().context, Context::Anywhere);
    }

    #[test]
    fn f11_splits_the_drawing_workspace() {
        let keys = Keys::default();
        let key = KeyboardShortcut::new(Modifiers::NONE, Key::F11);
        assert_eq!(keys.with(&key), [Act::DrawingSplit]);
        assert_eq!(Act::DrawingSplit.action().context, Context::Anywhere);
        assert_eq!(Act::DrawingSplit.action().name, "view.drawing_split");
        let shift = KeyboardShortcut::new(Modifiers::SHIFT, Key::F11);
        assert_eq!(keys.with(&shift), [Act::DrawingSplitAxis]);
        assert_eq!(Act::DrawingSplitAxis.action().context, Context::Anywhere);
        assert_eq!(Act::DrawingSplitAxis.action().name, "view.drawing_split_axis");
    }

    #[test]
    fn modifiers_exactly() {
        let run = |modifiers, key: Option<KeyboardShortcut>| {
            let mut input = egui::InputState::default();
            input.events = vec![egui::Event::Key { key: Key::S, physical_key: None, pressed: true, repeat: false, modifiers }];
            pressed(&mut input, &key.unwrap())
        };
        let (save, save_as, sketch) = (Act::Save.action().key, Act::SaveAs.action().key, Act::NewSketch.action().key);
        let ctrl_shift = Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT;
        assert!(run(ctrl_shift, save_as));
        assert!(!run(ctrl_shift, save), "Ctrl+Shift+S is not Ctrl+S");
        assert!(run(Modifiers::CTRL | Modifiers::COMMAND, save));
        assert!(!run(Modifiers::SHIFT, sketch), "Shift+S is not S");
        assert!(run(Modifiers::NONE, sketch));
    }

    #[test]
    fn pressed_matches_physical_key_on_non_latin_layouts() {
        let s = plain(Key::S).unwrap();
        let mut input = egui::InputState::default();
        // Simulates pressing Russian `ы` where `physical_key` is `Key::S`.
        input.events =
            vec![egui::Event::Key { key: Key::Questionmark, physical_key: Some(Key::S), pressed: true, repeat: false, modifiers: Modifiers::NONE }];
        assert!(pressed(&mut input, &s), "shortcut should match physical_key on non-Latin layout");
        assert!(input.events.is_empty(), "matched key event should be consumed");
    }
}
