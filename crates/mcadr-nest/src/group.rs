//! Deterministic grouping of blanks by the pair (material, thickness).

use std::collections::BTreeSet;

use crate::PartBlank;

/// The blanks of one material and thickness.
#[derive(Clone, Debug, PartialEq)]
pub struct MaterialGroup {
    pub material: String,
    pub thickness: f64,
    pub parts: Vec<PartBlank>,
}

/// Groups `parts` by the pair (material, thickness), deterministically: groups are sorted by
/// (material, thickness) and parts within a group by id. Every part is validated and ids must
/// not repeat.
pub fn group_parts(parts: &[PartBlank]) -> Result<Vec<MaterialGroup>, String> {
    let mut seen = BTreeSet::new();
    for part in parts {
        part.validate()?;
        if !seen.insert(part.id.as_str()) {
            return Err(format!("part `{}`: duplicate id", part.id));
        }
    }
    let mut sorted: Vec<&PartBlank> = parts.iter().collect();
    sorted.sort_by(|a, b| a.material.cmp(&b.material).then_with(|| a.thickness.total_cmp(&b.thickness)).then_with(|| a.id.cmp(&b.id)));
    let mut groups: Vec<MaterialGroup> = Vec::new();
    for part in sorted {
        match groups.last_mut() {
            Some(group) if group.material == part.material && group.thickness == part.thickness => group.parts.push(part.clone()),
            _ => groups.push(MaterialGroup { material: part.material.clone(), thickness: part.thickness, parts: vec![part.clone()] }),
        }
    }
    Ok(groups)
}
