//! Nesting of sheet metal blanks (status/dxf-nesting.md): the input model of a blank, the JSON
//! nesting profile, grouping, placement, common cuts and bridges.

mod blank;
mod bridges;
mod cassette;
mod cut;
mod dxf;
mod dxf_import;
mod edit;
mod geom;
mod group;
mod pack;
mod profile;
mod report;

pub use blank::{BendGuide, PartBlank};
pub use bridges::apply_bridges;
pub use cassette::{Cassette, StitchEdges, build_cassettes, stitch_edges};
pub use cut::{Bridge, CutLayout, PartCuts, SharedCut, common_cuts};
pub use dxf::{nest_dxf, sheet_cut_layout, sheet_dxf, write_nest_dxf};
pub use dxf_import::{
    CONNECT_TOL, DxfGeometry, DxfLayerInfo, LoadedDxfFolder, load_dxf_file, load_dxf_folder, parse_dxf_blank, parse_dxf_geometry,
    parse_dxf_geometry_with_layers,
};
pub use edit::{
    NEST_LAYOUT_VERSION, SavedNestGroup, SavedNestLayout, clear_part_bridges, find_bridge_at, find_free_position, hit_test_part, load_nest_layout,
    mirror_part_in_place, recompute_sheet_edit, remove_bridge_from_sheet, remove_part_from_sheet, rotate_part_in_place, save_nest_layout,
    sheet_overlaps, snap_drag_offset, try_add_manual_bridge,
};
pub use geom::{PlacedBlank, Pose, StraightEdge, outline_loop, straight_edges};
pub use group::{MaterialGroup, group_parts};
pub use pack::{NestResult, PlacedPart, SheetNest, nest};
pub use profile::{
    BridgesProfile, CassetteProfile, DxfLayers, DxfProfile, FillMode, MultiSheet, NestProfile, RotationMode, RotationProfile, SheetProfile, Weights,
};
pub use report::{NestReport, PartCount, SheetReport, nest_report, report_json};

#[cfg(test)]
mod tests;
