//! The side bar (D162, D163), as in VS Code: an activity bar of icons at the window's edge, each a
//! set of sections shown in the side bar one under another, folded or open, each as tall as what
//! it holds (pressed to the one above; a long one scrolls). The part's set holds its parts,
//! parameters and features, and while a sketch is edited the sketch under them. The side bar goes
//! left or right, hides, and is kept between runs.

use serde::{Deserialize, Serialize};

use crate::i18n::I18n;

/// A set of sections, by its icon: the environments, as in Inventor (a part; a drawing), and
/// diagnostics/agent tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Container {
    Part,
    Drawing,
    Diagnostics,
}

impl Container {
    pub const ALL: [Container; 3] = [Container::Part, Container::Drawing, Container::Diagnostics];

    pub fn title(self, i18n: &I18n) -> &str {
        match self {
            Container::Part => i18n.t("container-part", "Part: its parts, parameters, features and the sketch being edited"),
            Container::Drawing => i18n.t("container-drawing", "Drawing: its sheets, views, dimensions and commands"),
            Container::Diagnostics => i18n.t("container-diagnostics", "Diagnostics & agent: version, log path and action recording"),
        }
    }

    pub fn sections(self) -> &'static [Section] {
        match self {
            Container::Part => &[Section::Parts, Section::Parameters, Section::Features, Section::PartCommands, Section::Sketch],
            Container::Drawing => {
                &[Section::DrawingSheet, Section::DrawingViews, Section::DrawingDimensions, Section::DrawingDecoration, Section::DrawingDocument]
            }
            Container::Diagnostics => &[Section::Diagnostics],
        }
    }
}

/// A section of the side bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Section {
    Parts,
    Parameters,
    Features,
    PartCommands,
    Sketch,
    DrawingSheet,
    DrawingViews,
    DrawingDimensions,
    DrawingDecoration,
    DrawingDocument,
    Diagnostics,
}

impl Section {
    pub fn title(self, i18n: &I18n) -> &str {
        match self {
            Section::Parts => i18n.t("section-parts", "PARTS"),
            Section::Parameters => i18n.t("section-parameters", "PARAMETERS"),
            Section::Features => i18n.t("section-features", "FEATURES"),
            Section::PartCommands => i18n.t("section-part-commands", "COMMANDS"),
            Section::Sketch => i18n.t("section-sketch", "SKETCH"),
            Section::DrawingSheet => i18n.t("section-drawing-sheet", "SHEET"),
            Section::DrawingViews => i18n.t("section-drawing-views", "VIEWS"),
            Section::DrawingDimensions => i18n.t("section-drawing-dimensions", "DIMENSIONS"),
            Section::DrawingDecoration => i18n.t("section-drawing-decoration", "DECORATION"),
            Section::DrawingDocument => i18n.t("section-drawing-document", "DOCUMENT"),
            Section::Diagnostics => i18n.t("section-diagnostics", "DIAGNOSTICS"),
        }
    }
}

/// Where the side bar is and what it shows; what is folded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SideBar {
    pub right: bool,
    pub visible: bool,
    pub container: Container,
    pub folded: Vec<Section>,
}

impl Default for SideBar {
    fn default() -> Self {
        Self { right: false, visible: true, container: Container::Part, folded: Vec::new() }
    }
}

/// Pixels of a section's title row.
pub const HEADER: f32 = 22.0;

impl SideBar {
    pub fn is_open(&self, s: Section) -> bool {
        !self.folded.contains(&s)
    }

    pub fn toggle(&mut self, s: Section) {
        if self.is_open(s) {
            self.folded.push(s);
        } else {
            self.folded.retain(|f| *f != s);
        }
    }

    /// An icon clicked: its set shown; its set again, the side bar hidden (or shown back).
    pub fn click(&mut self, c: Container) {
        if self.container == c {
            self.visible = !self.visible;
        } else {
            self.container = c;
            self.visible = true;
        }
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn from_text(text: &str) -> Self {
        serde_json::from_str(text).unwrap_or_default()
    }
}

/// A section's title row: a fold arrow and the title, the hint on hover; clicked, true.
pub fn header(ui: &mut egui::Ui, title: &str, open: bool, hint: &str) -> bool {
    let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), HEADER), egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::CollapsingHeader, true, title));
    let visuals = ui.visuals();
    let fill = if r.hovered() { visuals.widgets.hovered.weak_bg_fill } else { visuals.faint_bg_color };
    let colour = visuals.strong_text_color();
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, fill);
    // The arrow, drawn: down when open, right when folded.
    let c = egui::pos2(rect.left() + 12.0, rect.center().y);
    let arrow = if open {
        vec![c + egui::vec2(-4.0, -2.0), c + egui::vec2(4.0, -2.0), c + egui::vec2(0.0, 3.0)]
    } else {
        vec![c + egui::vec2(-2.0, -4.0), c + egui::vec2(3.0, 0.0), c + egui::vec2(-2.0, 4.0)]
    };
    painter.add(egui::Shape::convex_polygon(arrow, colour, egui::Stroke::NONE));
    painter.text(egui::pos2(rect.left() + 22.0, rect.center().y), egui::Align2::LEFT_CENTER, title, egui::FontId::proportional(11.5), colour);
    let r = if hint.is_empty() { r } else { r.on_hover_text(hint) };
    r.clicked()
}

/// An icon of the activity bar, drawn (the window's font may lack a glyph), about 20 pixels.
pub fn icon(painter: &egui::Painter, c: egui::Pos2, container: Container, colour: egui::Color32) {
    let s = crate::icons::scale(painter.ctx());
    let stroke = egui::Stroke::new(1.8 * s, colour);
    let at = |x: f32, y: f32| c + egui::vec2(x * s, y * s);
    match container {
        // A part: a block seen from a corner.
        Container::Part => {
            let front = [at(-7.0, -2.0), at(2.0, -2.0), at(2.0, 8.0), at(-7.0, 8.0)];
            painter.add(egui::Shape::closed_line(front.to_vec(), stroke));
            painter.add(egui::Shape::line(vec![at(-7.0, -2.0), at(-2.0, -7.0), at(7.0, -7.0), at(2.0, -2.0)], stroke));
            painter.add(egui::Shape::line(vec![at(7.0, -7.0), at(7.0, 3.0), at(2.0, 8.0)], stroke));
        }
        // A drawing: a sheet with its frame and title block.
        Container::Drawing => {
            painter.add(egui::Shape::closed_line(vec![at(-7.0, -7.0), at(7.0, -7.0), at(7.0, 7.0), at(-7.0, 7.0)], stroke));
            painter.add(egui::Shape::closed_line(vec![at(-4.5, -4.5), at(4.5, -4.5), at(4.5, 4.5), at(-4.5, 4.5)], stroke));
            let title = stroke.width * 0.8;
            painter.line_segment([at(-1.0, 3.0), at(4.5, 3.0)], egui::Stroke::new(title, colour));
            painter.line_segment([at(1.5, 3.0), at(1.5, 4.5)], egui::Stroke::new(title, colour));
        }
        Container::Diagnostics => {
            crate::icons::paint(painter, c, crate::icons::Icon::Diagnostics, colour);
        }
    }
}

#[cfg(test)]
mod tests {
    /// Every section has a title in Russian, and English where there is no catalog.
    #[test]
    fn sections_are_titled_in_the_language() {
        let (ru, en) = (I18n::of("ru"), I18n::default());
        for c in Container::ALL {
            assert_ne!(c.title(&ru), c.title(&en), "{c:?}");
            for s in c.sections() {
                assert_ne!(s.title(&ru), s.title(&en), "{s:?}");
            }
        }
        assert_eq!((Section::Parts.title(&en), Section::Parts.title(&ru)), ("PARTS", "ДЕТАЛИ"));
        assert_eq!((Section::PartCommands.title(&en), Section::PartCommands.title(&ru)), ("COMMANDS", "КОМАНДЫ"));
        assert_eq!(
            Container::Part.sections().iter().map(|s| s.title(&en)).collect::<Vec<_>>(),
            ["PARTS", "PARAMETERS", "FEATURES", "COMMANDS", "SKETCH"]
        );
        assert_eq!(
            Container::Drawing.sections().iter().map(|s| s.title(&en)).collect::<Vec<_>>(),
            ["SHEET", "VIEWS", "DIMENSIONS", "DECORATION", "DOCUMENT"]
        );
        assert_eq!(
            Container::Drawing.sections().iter().map(|s| s.title(&ru)).collect::<Vec<_>>(),
            ["ЛИСТ", "ВИДЫ", "РАЗМЕРЫ", "ОФОРМЛЕНИЕ", "ДОКУМЕНТ"]
        );
        assert_eq!(Container::Diagnostics.sections().iter().map(|s| s.title(&en)).collect::<Vec<_>>(), ["DIAGNOSTICS"]);
        assert_eq!(Container::Diagnostics.sections().iter().map(|s| s.title(&ru)).collect::<Vec<_>>(), ["ДИАГНОСТИКА"]);
    }

    use super::*;

    #[test]
    fn sections_fold_and_are_kept() {
        let mut b = SideBar::default();
        assert!(b.is_open(Section::Parts));
        b.toggle(Section::Parts);
        assert!(!b.is_open(Section::Parts));
        b.click(Container::Part);
        assert!(!b.visible, "its icon again: hidden");
        b.click(Container::Part);
        assert!(b.visible);
        assert!(b.is_open(Section::DrawingSheet));
        b.toggle(Section::DrawingSheet);
        assert!(!b.is_open(Section::DrawingSheet));
        assert!(b.is_open(Section::Parameters), "drawing sections fold independently of the part's");
        b.right = true;
        assert_eq!(SideBar::from_text(&b.to_text()), b);
        assert_eq!(SideBar::from_text("nonsense"), SideBar::default());
        assert!(SideBar::from_text(r#"{"right": true, "weight": {"Parts": 2.0}}"#).right, "an older one read");
    }
}
