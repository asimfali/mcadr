//! The window's main panes (D161): the 3D view, the flat pattern, the drawing and the library,
//! each a tab of a dock (`egui_dock`): put left or right, below, together as tabs, closed and
//! opened again from the View menu. The layout is kept between runs. The model's sections live in
//! the side bar (D162).

use egui_dock::DockState;
use serde::{Deserialize, Serialize};

use crate::i18n::I18n;

/// A pane of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Pane {
    /// The model in 3D.
    Model,
    /// The flat pattern of a body.
    Flat,
    /// Drawing sheets of the active document.
    Drawing,
    /// Sketch elements while editing a sketch (D163), part elements in the 3D view (D325).
    Library,
}

impl Pane {
    pub fn title(self, i18n: &I18n) -> &str {
        match self {
            Pane::Model => "3D",
            Pane::Flat => i18n.t("pane-flat", "Flat pattern"),
            Pane::Drawing => i18n.t("pane-drawing", "Drawing"),
            Pane::Library => i18n.t("pane-library", "Library"),
        }
    }
}

/// The dock's look derived from the window's style, with a separator that is easy to grab: a
/// visible line and a wider interaction zone, hover highlight from `egui`, and a small minimum
/// pane size so a pane can be narrowed freely.
pub fn style(base: &egui::Style) -> egui_dock::Style {
    let mut style = egui_dock::Style::from_egui(base);
    style.separator.width = 3.0;
    style.separator.extra_interact_width = 10.0;
    style.separator.extra = 24.0;
    style
}

/// The layout a first run starts with: the 3D view; the flat pattern opens beside it when asked
/// for.
pub fn default_layout() -> DockState<Pane> {
    DockState::new(vec![Pane::Model])
}

/// Whether `pane` is open.
pub fn is_open(dock: &DockState<Pane>, pane: Pane) -> bool {
    dock.find_tab(&pane).is_some()
}

/// How the main split divides the 3D view and the drawing: a vertical divider (left and
/// right) or a horizontal one (top and bottom).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitAxis {
    /// The 3D view on the left, the drawing on the right (the root split is horizontal).
    Vertical,
    /// The 3D view above, the drawing below (the root split is vertical).
    Horizontal,
}

impl SplitAxis {
    pub fn toggled(self) -> Self {
        match self {
            Self::Vertical => Self::Horizontal,
            Self::Horizontal => Self::Vertical,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Vertical => "vertical",
            Self::Horizontal => "horizontal",
        }
    }

    pub fn from_word(word: &str) -> Self {
        if word == "horizontal" { Self::Horizontal } else { Self::Vertical }
    }
}

/// Opens `pane` where it belongs (the flat pattern and the library to the right of the 3D view),
/// or brings it to the front if open.
pub fn open(dock: &mut DockState<Pane>, pane: Pane) {
    open_along(dock, pane, SplitAxis::Vertical, 0.5);
}

fn open_along(dock: &mut DockState<Pane>, pane: Pane, axis: SplitAxis, split: f32) {
    if let Some(path) = dock.find_tab(&pane) {
        let _ = dock.set_active_tab(path);
        return;
    }
    let sibling = match pane {
        Pane::Flat => Some(Pane::Drawing),
        Pane::Drawing => Some(Pane::Flat),
        _ => None,
    };
    if let Some(path) = sibling.and_then(|sibling| dock.find_tab(&sibling)) {
        dock[path.node_path()].append_tab(pane);
        if let Some(path) = dock.find_tab(&pane) {
            let _ = dock.set_active_tab(path);
        }
        return;
    }
    match dock.find_main_surface_tab(&Pane::Model) {
        Some((model, _)) if matches!(pane, Pane::Flat | Pane::Drawing) => {
            let surface = dock.main_surface_mut();
            match axis {
                SplitAxis::Vertical => {
                    surface.split_right(model, split, vec![pane]);
                }
                SplitAxis::Horizontal => {
                    surface.split_below(model, split, vec![pane]);
                }
            }
        }
        Some((model, _)) if pane == Pane::Library => {
            dock.main_surface_mut().split_right(model, 0.8, vec![pane]);
        }
        _ => dock.push_to_first_leaf(pane),
    }
}

/// Opens `pane` beside the 3D view along `axis` with the main split at `fraction` (0..=1): the
/// layout a drawing keeps when shown beside the part again. A drawing already open turns the
/// main split to `axis` when the 3D view and the drawing are its two sides.
pub fn open_with_split(dock: &mut DockState<Pane>, pane: Pane, axis: SplitAxis, fraction: f32) {
    if pane != Pane::Drawing {
        open(dock, pane);
        return;
    }
    let fraction = clamped_fraction(fraction);
    open_along(dock, pane, axis, fraction);
    if set_split_axis(dock, axis) {
        set_split_fraction(dock, fraction);
    }
}

fn clamped_fraction(fraction: f32) -> f32 {
    if fraction.is_finite() { fraction.clamp(0.05, 0.95) } else { 0.5 }
}

/// The main split's fraction, when the 3D view is one side of a split along either axis.
pub fn split_fraction(dock: &DockState<Pane>) -> Option<f32> {
    match dock.main_surface().root_node()? {
        egui_dock::Node::Horizontal(split) | egui_dock::Node::Vertical(split) => Some(split.fraction),
        _ => None,
    }
}

/// The main split's axis, when the root divides two sides.
pub fn split_axis(dock: &DockState<Pane>) -> Option<SplitAxis> {
    match dock.main_surface().root_node()? {
        egui_dock::Node::Horizontal(_) => Some(SplitAxis::Vertical),
        egui_dock::Node::Vertical(_) => Some(SplitAxis::Horizontal),
        _ => None,
    }
}

/// Sets the main split's fraction along either axis; kept inside what the dock can draw.
pub fn set_split_fraction(dock: &mut DockState<Pane>, fraction: f32) {
    let fraction = clamped_fraction(fraction);
    if let Some(egui_dock::Node::Horizontal(split) | egui_dock::Node::Vertical(split)) = dock.main_surface_mut().root_node_mut() {
        split.fraction = fraction;
    }
}

/// Turns the main split to `axis` when the 3D view and the drawing are its first and second
/// sides (left/top and right/bottom); a layout the engineer rearranged otherwise stays as it
/// is, and the caller keeps its own record unchanged.
pub fn set_split_axis(dock: &mut DockState<Pane>, axis: SplitAxis) -> bool {
    use egui_dock::{Node, NodeIndex};
    let Some(current) = split_axis(dock) else { return false };
    if current == axis {
        return true;
    }
    let first = NodeIndex::root().left();
    let second = NodeIndex::root().right();
    let pair = subtree_has(dock, first, Pane::Model)
        && subtree_has(dock, second, Pane::Drawing)
        && !subtree_has(dock, first, Pane::Drawing)
        && !subtree_has(dock, second, Pane::Model);
    if !pair {
        crate::log::write("dock: the main split is not the 3D view and the drawing; its axis is kept");
        return false;
    }
    let Some(root) = dock.main_surface_mut().root_node_mut() else { return false };
    let split = match &*root {
        Node::Horizontal(split) | Node::Vertical(split) => split.clone(),
        _ => return false,
    };
    *root = match axis {
        SplitAxis::Vertical => Node::Horizontal(split),
        SplitAxis::Horizontal => Node::Vertical(split),
    };
    true
}

fn subtree_has(dock: &DockState<Pane>, index: egui_dock::NodeIndex, pane: Pane) -> bool {
    let tree = dock.main_surface();
    if index.0 >= tree.len() {
        return false;
    }
    match &tree[index] {
        egui_dock::Node::Empty => false,
        egui_dock::Node::Leaf(leaf) => leaf.tabs.contains(&pane),
        egui_dock::Node::Horizontal(_) | egui_dock::Node::Vertical(_) => {
            subtree_has(dock, index.left(), pane) || subtree_has(dock, index.right(), pane)
        }
    }
}

/// Closes `pane` if it is open.
pub fn close(dock: &mut DockState<Pane>, pane: Pane) {
    if let Some(path) = dock.find_tab(&pane) {
        dock.remove_tab(path);
    }
}

/// The layout as kept between runs, and back; a layout that does not read (or lacks the 3D
/// view) gives the default. The flat pattern and drawing open on request.
pub fn to_text(dock: &DockState<Pane>) -> String {
    serde_json::to_string(dock).unwrap_or_default()
}

pub fn from_text(text: &str) -> DockState<Pane> {
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(text) else { return default_layout() };
    unbounded(&mut v);
    let mut dock = serde_json::from_value::<DockState<Pane>>(v).ok().filter(|d| is_open(d, Pane::Model)).unwrap_or_else(default_layout);
    close(&mut dock, Pane::Flat);
    close(&mut dock, Pane::Drawing);
    dock
}

/// A pane's rectangle not laid out yet is infinite, which JSON writes as null: read as 0, it is
/// laid out again on the next frame anyway.
fn unbounded(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(m) => {
            if m.len() == 2 && m.contains_key("x") && m.contains_key("y") {
                for c in m.values_mut().filter(|c| c.is_null()) {
                    *c = serde_json::json!(0.0);
                }
            }
            m.values_mut().for_each(unbounded);
        }
        serde_json::Value::Array(a) => a.iter_mut().for_each(unbounded),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawing_and_flat_pattern_share_a_dock_leaf() {
        for (first, second) in [(Pane::Flat, Pane::Drawing), (Pane::Drawing, Pane::Flat)] {
            let mut dock = default_layout();
            open(&mut dock, first);
            open(&mut dock, second);
            let first_path = dock.find_tab(&first).unwrap();
            let second_path = dock.find_tab(&second).unwrap();
            assert_eq!(first_path.node_path(), second_path.node_path());
            let restored = from_text(&to_text(&dock));
            assert!(!is_open(&restored, Pane::Drawing));
            assert!(!is_open(&restored, Pane::Flat));
        }
    }

    #[test]
    fn split_fraction_is_kept_and_opened_with_either_axis() {
        let mut dock = default_layout();
        open_with_split(&mut dock, Pane::Drawing, SplitAxis::Vertical, 0.32);
        assert_eq!(split_axis(&dock), Some(SplitAxis::Vertical));
        assert_eq!(split_fraction(&dock), Some(0.32));
        assert!(is_open(&dock, Pane::Drawing));
        set_split_fraction(&mut dock, 0.71);
        assert_eq!(split_fraction(&dock), Some(0.71));
        set_split_fraction(&mut dock, 2.0);
        assert_eq!(split_fraction(&dock), Some(0.95));
        assert!(set_split_axis(&mut dock, SplitAxis::Horizontal));
        assert_eq!(split_axis(&dock), Some(SplitAxis::Horizontal));
        assert_eq!(split_fraction(&dock), Some(0.95), "the share survives a turn");
        assert!(dock.find_tab(&Pane::Model).unwrap().node.0 < dock.find_tab(&Pane::Drawing).unwrap().node.0, "the 3D view stays the first side");
        open_with_split(&mut dock, Pane::Drawing, SplitAxis::Vertical, 0.4);
        assert_eq!(split_axis(&dock), Some(SplitAxis::Vertical));
        assert_eq!(split_fraction(&dock), Some(0.4));
        let restored = from_text(&to_text(&dock));
        assert!(!is_open(&restored, Pane::Drawing));
    }

    #[test]
    fn horizontal_axis_splits_below_the_model() {
        let mut dock = default_layout();
        open_with_split(&mut dock, Pane::Drawing, SplitAxis::Horizontal, 0.37);
        assert_eq!(split_axis(&dock), Some(SplitAxis::Horizontal));
        assert_eq!(split_fraction(&dock), Some(0.37));
        assert!(dock.main_surface().root_node().unwrap().is_vertical());
        assert!(dock.find_tab(&Pane::Model).unwrap().node.0 < dock.find_tab(&Pane::Drawing).unwrap().node.0);
    }

    #[test]
    fn axis_leaves_a_rearranged_layout_as_it_is() {
        let mut dock = default_layout();
        assert!(!set_split_axis(&mut dock, SplitAxis::Horizontal), "a single leaf has no split to turn");
        dock.main_surface_mut().split_right(egui_dock::NodeIndex::root(), 0.6, vec![Pane::Library]);
        assert_eq!(split_axis(&dock), Some(SplitAxis::Vertical));
        assert!(!set_split_axis(&mut dock, SplitAxis::Horizontal), "no drawing on the other side");
        assert_eq!(split_axis(&dock), Some(SplitAxis::Vertical));
        assert_eq!(split_fraction(&dock), Some(0.6));
        assert!(is_open(&dock, Pane::Model) && is_open(&dock, Pane::Library));

        let mut reversed = default_layout();
        reversed.main_surface_mut().split_left(egui_dock::NodeIndex::root(), 0.4, vec![Pane::Drawing]);
        assert!(!set_split_axis(&mut reversed, SplitAxis::Horizontal), "the drawing is first, the 3D view second");
        assert_eq!(split_axis(&reversed), Some(SplitAxis::Vertical));
        assert_eq!(split_fraction(&reversed), Some(0.4));
    }

    #[test]
    fn panes_open_close_and_are_kept() {
        let mut dock = default_layout();
        assert!(is_open(&dock, Pane::Model) && !is_open(&dock, Pane::Flat));
        open(&mut dock, Pane::Flat);
        assert!(is_open(&dock, Pane::Flat));
        open(&mut dock, Pane::Library);
        let back = from_text(&to_text(&dock));
        assert!(is_open(&back, Pane::Library) && is_open(&back, Pane::Model) && !is_open(&back, Pane::Flat), "the flat pattern opens when asked");
        close(&mut dock, Pane::Flat);
        assert!(!is_open(&dock, Pane::Flat));
        assert!(!is_open(&from_text("not a layout"), Pane::Flat), "the default");
    }
}
