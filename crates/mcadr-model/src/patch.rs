//! An `edit_sketch` patch being made: new names clear of the sketch's and of each other. The
//! window builds one per click, a library element placed (D98) builds one; both send it as
//! `edit_sketch`.

use serde_json::{Map, Value, json};

pub struct SketchPatch {
    taken: Vec<String>,
    params: Map<String, Value>,
    active_layer: Option<String>,
}

impl SketchPatch {
    /// A patch to sketch feature `feature` (its JSON: `sketch` and `project`).
    pub fn new(feature: &Value) -> Self {
        let sketch = &feature["sketch"];
        let mut taken: Vec<String> = ["points", "lines", "arcs", "circles", "beziers", "texts", "measures", "groups", "patterns"]
            .iter()
            .filter_map(|k| sketch[k].as_object())
            .flat_map(|m| m.keys().cloned())
            .collect();
        taken.extend(feature["project"].as_object().into_iter().flat_map(|m| m.keys().cloned()));
        Self { taken, params: Map::new(), active_layer: None }
    }

    /// Sets the active layer applied to newly added curves (`"0"` or `None` means default layer).
    pub fn set_active_layer(&mut self, layer: Option<&str>) {
        self.active_layer = layer.filter(|l| !l.is_empty() && *l != mcadr_sketch::DEFAULT_LAYER).map(String::from);
    }

    /// `prefix` numbered past every `prefix<k>` taken. A name freed by a removal is not given
    /// again: what referred to the removed element downstream reports it lost rather than
    /// latching onto the new one (D108).
    pub fn fresh(&mut self, prefix: &str) -> String {
        let last = self.taken.iter().filter_map(|n| n.strip_prefix(prefix)?.parse::<u64>().ok()).max().unwrap_or(0);
        let n = format!("{prefix}{}", last + 1);
        self.taken.push(n.clone());
        n
    }

    /// Name `name` given on purpose (a section replaced keeps the name of the one removed, and
    /// with it what referred to it): an error if the sketch has it already.
    pub fn claim(&mut self, name: &str) -> Result<(), String> {
        if name.is_empty() || name.contains('.') || name == mcadr_ops::ORIGIN || self.taken.iter().any(|t| t == name) {
            return Err(format!("the name `{name}` is taken or not a name"));
        }
        self.taken.push(name.to_string());
        Ok(())
    }

    /// `name` claimed, or `name (2)`, `name (3)`, … if it is taken: the first free.
    pub fn claim_free(&mut self, name: &str) -> String {
        let free =
            std::iter::once(name.to_string()).chain((2..).map(|k| format!("{name} ({k})"))).find(|n| !self.taken.contains(n)).unwrap_or_default();
        self.taken.push(free.clone());
        free
    }

    /// Entry `name` of map `key` (`points`, `lines`, …, `project`) of the patch.
    pub fn set(&mut self, key: &str, name: &str, value: Value) {
        self.params.entry(key).or_insert_with(|| json!({}))[name] = value;
    }

    /// A line, arc or circle, as construction geometry if `construction`, placed on `active_layer`.
    pub fn add(&mut self, key: &str, name: &str, mut value: Value, construction: bool) {
        if construction {
            value["construction"] = json!(true);
        }
        if let Some(layer) = &self.active_layer
            && matches!(key, "lines" | "arcs" | "circles" | "beziers" | "texts")
            && value.get("layer").is_none()
        {
            value["layer"] = json!(layer);
        }
        self.set(key, name, value);
    }

    pub fn constrain(&mut self, c: Value) {
        if let Value::Array(a) = self.params.entry("add_constraints").or_insert_with(|| json!([])) {
            a.push(c);
        }
    }

    /// Constraint `c` taken away, as the sketch has it.
    pub fn unconstrain(&mut self, c: Value) {
        if let Value::Array(a) = self.params.entry("remove_constraints").or_insert_with(|| json!([]))
            && !a.contains(&c)
        {
            a.push(c);
        }
    }

    /// The patch, unless it changes nothing.
    pub fn done(self) -> Option<Map<String, Value>> {
        (!self.params.is_empty()).then_some(self.params)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_skips_text_and_group_names() {
        let feature = json!({"sketch": {
            "points": {"dxf_p1": [0, 0]},
            "texts": {"dxf_p2": {}},
            "groups": {"dxf_l1": ["dxf_p1"]}
        }});
        let mut patch = SketchPatch::new(&feature);
        assert_eq!(patch.fresh("dxf_p"), "dxf_p3");
        assert_eq!(patch.fresh("dxf_l"), "dxf_l2");
    }
}
