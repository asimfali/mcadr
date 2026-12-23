//! The input model of a flat blank for nesting: its outer outline, inner curves, bend guides,
//! material, thickness and body id.

use mcadr_ops::{BendDirection, Flat, FlatPiece};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A sheet metal blank as nesting sees it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PartBlank {
    /// The name of the body's final feature, as in `Session::flats`.
    pub id: String,
    /// The material of the body's sheet rule.
    pub material: String,
    /// The thickness in millimetres of the body's sheet rule.
    pub thickness: f64,
    /// The closed outer outline.
    pub outer: Vec<FlatPiece>,
    /// Every other curve of the blank: inner windows and cuts.
    pub inner: Vec<FlatPiece>,
    /// The bend lines and their directions.
    pub bends: Vec<BendGuide>,
}

/// A bend guide on the blank: where it bends and to which side.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BendGuide {
    /// The centre line of the bend on the blank.
    pub curve: FlatPiece,
    /// Up or down as seen from the side the blank is laid from.
    pub direction: BendDirection,
}

impl PartBlank {
    /// The blank of `flat`: its outer outline, every other piece as inner curves, and the bend
    /// centres and bend curves zipped with their directions.
    pub fn from_flat(id: impl Into<String>, material: impl Into<String>, thickness: f64, flat: &Flat) -> Self {
        let outer = flat.pieces[flat.outer.clone()].to_vec();
        let mut inner = flat.pieces[..flat.outer.start].to_vec();
        inner.extend_from_slice(&flat.pieces[flat.outer.end..]);
        let bends = flat
            .bend_centers
            .iter()
            .map(|center| BendGuide { curve: FlatPiece::Line(center.ends[0], center.ends[1]), direction: center.direction })
            .chain(flat.bend_curves.iter().zip(&flat.bend_curve_directions).map(|(curve, &direction)| BendGuide { curve: curve.clone(), direction }))
            .collect();
        Self { id: id.into(), material: material.into(), thickness, outer, inner, bends }
    }

    /// Checks that the id and material are not blank, the thickness is finite and positive, and
    /// the outer outline is not empty.
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("part `id` must not be empty".into());
        }
        if self.material.trim().is_empty() {
            return Err(format!("part `{}`: `material` must not be empty", self.id));
        }
        if !self.thickness.is_finite() || self.thickness <= 0.0 {
            return Err(format!("part `{}`: `thickness` must be a finite number greater than 0", self.id));
        }
        if self.outer.is_empty() {
            return Err(format!("part `{}`: `outer` must not be empty", self.id));
        }
        Ok(())
    }
}
