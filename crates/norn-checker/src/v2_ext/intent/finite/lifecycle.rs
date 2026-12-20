use std::collections::{BTreeMap, BTreeSet};

use norn_core::Value as Cell;
use norn_ir::v2::ty::CoreType;
use serde_json::Value;

use super::{Result, Row, Shape, limited};

const STATUS: &str = "status";

pub(super) struct Lifecycle {
    states: BTreeSet<String>,
    initial: String,
    edges: BTreeMap<String, BTreeSet<String>>,
}

impl Lifecycle {
    pub(super) fn load(object: &Value, stored: &Value, shape: &Shape) -> Result<Option<Self>> {
        let pair = (object.get("lifecycle"), stored.get("lifecycles"));
        if matches!(pair, (None, None)) {
            return Ok(None);
        }
        let (Some(declaration), Some([raw]), Some(CoreType::Enum { values })) = (
            pair.0,
            pair.1.and_then(Value::as_array).map(Vec::as_slice),
            shape.get(STATUS),
        ) else {
            return Err("need one matching status lifecycle".to_owned());
        };
        limited(
            raw,
            &["property", "initial", "terminal", "transitions", "endings"],
        )?;
        if let Some(edges) = raw.get("transitions").and_then(Value::as_array) {
            for edge in edges {
                limited(edge, &["id", "from", "to"])?;
            }
        }
        limited(declaration, &["states", "initial", "endings"])?;
        let lc: norn_ir::Lifecycle =
            serde_json::from_value(raw.clone()).map_err(|why| why.to_string())?;
        let ([initial], Some(states)) = (
            lc.initial.as_slice(),
            declaration.get("states").and_then(Value::as_array),
        ) else {
            return Err("invalid lifecycle states".to_owned());
        };
        let declared: BTreeSet<_> = states.iter().filter_map(Value::as_str).collect();
        if lc.property.as_str() != STATUS
            || declaration.get("initial").and_then(Value::as_str) != Some(initial.as_str())
            || !values.contains(initial)
            || values.len() != states.len()
            || !values.iter().map(String::as_str).eq(declared)
            || raw.get("endings") != declaration.get("endings")
        {
            return Err("inconsistent status lifecycle".to_owned());
        }
        let mut model = Self {
            states: values.clone(),
            initial: initial.clone(),
            edges: BTreeMap::new(),
        };
        model.check_edges(&lc)?;
        Ok(Some(model))
    }

    fn check_edges(&mut self, lc: &norn_ir::Lifecycle) -> Result<()> {
        let mut ids = BTreeSet::new();
        for edge in &lc.transitions {
            if edge.from.is_empty()
                || !self.states.contains(&edge.to)
                || !ids.insert(edge.id.as_str())
            {
                return Err("invalid transition".to_owned());
            }
            for from in &edge.from {
                if from == &edge.to
                    || !self.states.contains(from)
                    || !self
                        .edges
                        .entry(from.clone())
                        .or_default()
                        .insert(edge.to.clone())
                {
                    return Err("invalid or ambiguous lifecycle route".to_owned());
                }
            }
        }
        let terminal: BTreeSet<_> = self
            .states
            .iter()
            .filter(|s| !self.edges.contains_key(*s))
            .collect();
        if terminal.len() != lc.terminal.len() || terminal != lc.terminal.iter().collect() {
            return Err("inconsistent lifecycle terminals".to_owned());
        }
        let mut seen = BTreeSet::new();
        for ending in &lc.endings {
            if !self.states.contains(&ending.state)
                || !seen.insert(&ending.state)
                || ending.outcome.is_final() != terminal.contains(&ending.state)
            {
                return Err("inconsistent lifecycle ending".to_owned());
            }
        }
        if !seen.is_empty() && !terminal.is_subset(&seen) {
            return Err("missing lifecycle ending".to_owned());
        }
        Ok(())
    }

    pub(super) fn allows(&self, before: &Row, after: &Row) -> bool {
        let Some(Cell::Text(to)) = after.get(STATUS) else {
            return false;
        };
        if before.is_empty() {
            return to == &self.initial;
        }
        let Some(Cell::Text(from)) = before.get(STATUS) else {
            return false;
        };
        (from == to && self.states.contains(from))
            || self
                .edges
                .get(from)
                .is_some_and(|targets| targets.contains(to))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Cell, CoreType, Lifecycle, Result, Row, STATUS, Shape};

    #[test]
    fn only_exact_unambiguous_lifecycle_routes_enter_row_proofs() -> Result<()> {
        let states = ["draft", "open", "closed"];
        let shape = Shape::from([(
            STATUS.to_owned(),
            CoreType::Enum {
                values: states.map(String::from).into(),
            },
        )]);
        let endings =
            json!([{"state":"open","outcome":"resting"},{"state":"closed","outcome":"completed"}]);
        let declaration =
            json!({"lifecycle":{"states":states,"initial":"draft","endings":endings}});
        let stored = json!({"lifecycles":[{"property":"status","initial":["draft"],"terminal":["closed"],
            "transitions":[{"id":"activate","from":["draft"],"to":"open"},{"id":"close","from":["draft","open"],"to":"closed"}],
            "endings":endings}]});
        let model = Lifecycle::load(&declaration, &stored, &shape)?.ok_or("missing lifecycle")?;
        let [draft, open, closed] =
            states.map(|s| Row::from([(STATUS.to_owned(), Cell::Text(s.to_owned()))]));
        assert!(model.allows(&Row::new(), &draft) && !model.allows(&Row::new(), &open));
        assert!(model.allows(&draft, &open) && model.allows(&open, &open));
        assert!(model.allows(&open, &closed) && !model.allows(&closed, &open));
        assert!(Lifecycle::load(&declaration, &json!({}), &shape).is_err());
        assert!(Lifecycle::load(&json!({}), &stored, &shape).is_err());
        for (path, replacement) in [
            ("initial", json!(["open"])),
            ("terminal", json!(["closed", "draft"])),
            ("endings/0/outcome", json!("completed")),
            ("transitions/1/from", json!(["open", "open"])),
            ("transitions/0/to", json!("closed")),
            (
                "transitions/0",
                json!({"id":"activate","from":["draft"],"to":"open","guards":[]}),
            ),
        ] {
            let mut changed = stored.clone();
            *changed
                .pointer_mut(&format!("/lifecycles/0/{path}"))
                .ok_or("missing path")? = replacement;
            assert!(
                Lifecycle::load(&declaration, &changed, &shape).is_err(),
                "{path}"
            );
        }
        Ok(())
    }
}
