use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde_json::{Value, json};

use super::Assessment;
use super::finite::{Inputs, Model, Step};
use super::program::{Result, Row, display};

const MAX_TRACE: usize = 12;

struct Reachable<'a> {
    path: BTreeMap<usize, &'a Step>,
    writers: BTreeSet<&'a str>,
    first_bad: Option<&'a Step>,
}

impl<'a> Reachable<'a> {
    fn explore(model: &'a Model) -> Self {
        let mut edges = BTreeMap::<Option<usize>, Vec<&Step>>::new();
        for step in &model.steps {
            edges.entry(step.before).or_default().push(step);
        }
        let mut queue = VecDeque::from([None]);
        let mut path = BTreeMap::new();
        let mut writers = BTreeSet::new();
        let mut first_bad = None;
        while let Some(from) = queue.pop_front() {
            for &step in edges.get(&from).into_iter().flatten() {
                if !model.permitted.contains(&step.after) {
                    first_bad.get_or_insert(step);
                    continue;
                }
                writers.insert(step.action.as_str());
                if step.consumes {
                    continue;
                }
                if let std::collections::btree_map::Entry::Vacant(free) = path.entry(step.after) {
                    free.insert(step);
                    queue.push_back(Some(step.after));
                }
            }
        }
        Self {
            path,
            writers,
            first_bad,
        }
    }

    fn trace(&self, last: &Step) -> Value {
        let mut steps = Vec::new();
        let mut next = Some(last);
        while let Some(step) = next {
            if steps.len() == MAX_TRACE {
                return json!({"status":"trace_limit"});
            }
            steps.push(json!({"action":step.action, "input":display(&step.input)}));
            next = step.before.and_then(|from| self.path.get(&from).copied());
        }
        steps.reverse();
        json!({"status":"model_witness", "steps":steps})
    }
}

fn strengthen(model: &Model) -> Option<Value> {
    for (left, ty) in &model.shape {
        for (right, other) in &model.shape {
            if left >= right || ty != other {
                continue;
            }
            let equal = |index: usize| {
                model
                    .states
                    .get(index)
                    .is_some_and(|row| row.get(left) == row.get(right))
            };
            if model.steps.iter().all(|step| {
                !step.before.is_none_or(equal)
                    || (equal(step.after) && model.permitted.contains(&step.after))
            }) {
                return Some(json!({
                    "kind":"invariant", "left":left, "operator":"eq", "right":right,
                    "reason":"every constructor establishes equality and every writer preserves the strengthened laws"
                }));
            }
        }
    }
    None
}

fn fields(step: &Step, model: &Model, spec: &Inputs) -> Row {
    let mut fields = Row::new();
    if let Some(row) = step.before.and_then(|index| model.states.get(index)) {
        for (name, value) in row {
            fields.insert(format!("{}.{}", spec.alias, name), value.clone());
        }
    }
    for (name, value) in &step.input {
        fields.insert(format!("input.{name}"), value.clone());
    }
    fields
}

fn writer_fix(model: &Model, action: &str, all_live: bool) -> Option<Value> {
    let spec = model.writers.get(action)?;
    if spec.alias == "input" || spec.alias.contains('.') {
        return None;
    }
    let mut shape = BTreeMap::new();
    for (key, ty) in &spec.shape {
        shape.insert(format!("input.{key}"), ty);
    }
    let mut rows = Vec::new();
    for step in &model.steps {
        if step.action != action {
            if !model.permitted.contains(&step.after) {
                return None;
            }
            continue;
        }
        if step.before.is_some() && rows.is_empty() {
            for (key, ty) in &model.shape {
                shape.insert(format!("{}.{}", spec.alias, key), ty);
            }
        }
        rows.push((
            fields(step, model, spec),
            model.states.get(step.after)?,
            model.permitted.contains(&step.after),
        ));
    }
    if rows.is_empty() || !all_live {
        return None;
    }
    for (left, ty) in &shape {
        for (right, other) in &shape {
            if left < right
                && ty == other
                && rows
                    .iter()
                    .all(|(source, _, ok)| (source.get(left) == source.get(right)) == *ok)
            {
                return Some(json!({
                    "kind":"refusal", "action":action, "left":left, "operator":"ne", "right":right,
                    "reason":"rejects exactly the violating proposals and retains every legal result"
                }));
            }
        }
    }
    for field in &spec.writes {
        for (key, ty) in &shape {
            if model.shape.get(field) == Some(*ty)
                && rows.iter().all(|(source, result, ok)| {
                    let Some(cell) = source.get(key) else {
                        return false;
                    };
                    if *ok {
                        return result.get(field) == Some(cell);
                    }
                    let mut changed = (*result).clone();
                    changed.insert(field.clone(), cell.clone());
                    model
                        .permitted
                        .iter()
                        .any(|index| model.states.get(*index) == Some(&changed))
                })
            {
                return Some(json!({
                    "kind":"assignment", "action":action, "binding":spec.alias, "field":field, "from":key,
                    "reason":"rechecking this assignment preserves every legal result and repairs every violating proposal"
                }));
            }
        }
    }
    None
}

pub(super) fn assess(model: &Model, samples: &mut Vec<Row>, limit: usize) -> Result<Assessment> {
    let reachable = Reachable::explore(model);
    let mut evidence = json!({
        "method":"simultaneous_row_induction",
        "states":model.states.len(), "satisfying":model.permitted.len(), "cases":model.cases,
        "proposals":model.steps.len(), "reachable":reachable.path.len(),
        "reachableWriters":reachable.writers,
    });
    let missing: Vec<_> = model
        .writers
        .keys()
        .filter(|id| !reachable.writers.contains(id.as_str()))
        .collect();
    let violation = reachable.first_bad.or_else(|| {
        model
            .steps
            .iter()
            .find(|step| !model.permitted.contains(&step.after))
    });
    if let Some(step) = violation {
        let source = step
            .before
            .and_then(|index| model.states.get(index))
            .map(display);
        let proposed = model.states.get(step.after).map(display);
        let fields = evidence.as_object_mut().ok_or("missing evidence fields")?;
        fields.insert("witness".into(), json!({"action":step.action, "before":source, "input":display(&step.input), "proposed":proposed,"violatedLaws":model.violations.get(&step.after)}));
        if reachable.first_bad.is_some() {
            fields.insert("scenario".into(), reachable.trace(step));
            if let Some(fix) = writer_fix(model, &step.action, missing.is_empty()) {
                fields.insert("suggestion".into(), fix);
            }
            return Ok(Assessment {
                status: "counterexample",
                evidence,
            });
        }
        if missing.is_empty()
            && let Some(fix) = strengthen(model)
        {
            fields.insert("suggestion".into(), fix);
        }
        return Ok(Assessment {
            status: "induction_gap",
            evidence,
        });
    }
    if !missing.is_empty() {
        return Err(format!(
            "no reachable legal proposal from {}",
            missing
                .into_iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    for &index in reachable.path.keys().take(limit) {
        samples.push(
            model
                .states
                .get(index)
                .ok_or("missing reachable record")?
                .clone(),
        );
    }
    Ok(Assessment {
        status: super::EXHAUSTIVE,
        evidence,
    })
}
