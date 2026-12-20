use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Abs, Date, Dec, TurnFuel, Value as Cell};
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::core::{Literal, Op};
use norn_ir::v2::ty::CoreType;

use super::super::program::{Analysis, FUEL_ERROR, Program, Row, Shape};
use super::Action;

const MAX_TRIALS: usize = 4096;
const MAX_ROWS: usize = 64;
const SEED_ROWS: usize = 32;
const MAX_SAMPLES: usize = 32;

type Writer<'a> = (&'a str, &'a Action, Vec<Row>);

struct Search<'a> {
    laws: &'a BTreeMap<String, Program>,
    effective: Option<&'a super::EffectiveObjectType>,
    target: usize,
    trials: usize,
    reached: Vec<Row>,
    witnessed: BTreeSet<&'a str>,
}

impl<'a> Search<'a> {
    fn run(
        &mut self,
        writers: &[Writer<'a>],
        before: &Row,
        cap: usize,
        peer: Option<&Row>,
        fuel: &mut TurnFuel,
    ) -> Analysis<bool> {
        let empty = Row::new();
        let max_in = writers.iter().map(|(_, _, v)| v.len()).max().unwrap_or(0);
        for idx in 0..max_in {
            for (id, action, inputs) in writers {
                if cap < MAX_ROWS && self.reached.len() >= cap && self.witnessed.contains(*id) {
                    continue;
                }
                let Some(input) = inputs.get(idx) else {
                    continue;
                };
                if self.trials >= MAX_TRIALS {
                    return Ok(false);
                }
                self.trials = self.trials.saturating_add(1);
                let mut inputs = std::borrow::Cow::Borrowed(input);
                for (alias, key) in action
                    .refusals
                    .iter()
                    .chain(action.writes.values())
                    .flat_map(Program::peer_reads)
                {
                    let value = peer
                        .and_then(|row| row.get(key))
                        .ok_or("missing required peer field")?;
                    inputs
                        .to_mut()
                        .insert(super::super::program::peer_key(alias, key), value.clone());
                }
                let Some(after) = action
                    .result(before, &inputs, fuel)
                    .map_err(|why| why.writer(id))?
                else {
                    continue;
                };
                if self
                    .effective
                    .is_some_and(|ty| !super::named::accepts(ty, &after))
                {
                    continue;
                }
                for (law_id, law) in self.laws {
                    if !law.test(&after, &empty, fuel)? {
                        return Err(
                            format!("{id} reached a concrete row violating law {law_id}").into(),
                        );
                    }
                }
                let fresh = self.witnessed.insert(*id);
                let store = self.reached.len() < cap || (fresh && self.reached.len() < MAX_ROWS);
                if store && !self.reached.contains(&after) {
                    self.reached.push(after);
                }
                if self.witnessed.len() == self.target {
                    return Ok(true);
                }
            }
        }
        Ok(self.witnessed.len() == self.target)
    }
}

fn literals(
    laws: &BTreeMap<String, Program>,
    actions: &BTreeMap<String, Action>,
) -> Analysis<Vec<Cell>> {
    let mut hints = Vec::new();
    let rules = actions
        .values()
        .flat_map(|action| action.refusals.iter().chain(action.writes.values()));
    for rule in rules.chain(laws.values()) {
        for term in &rule.total_program()?.body.lets {
            let Op::Const { value } = &term.op else {
                continue;
            };
            let sample = match value {
                Literal::Text(s) | Literal::Enum(s) if s.len() <= 128 => Cell::Text(s.clone()),
                Literal::Date(s) => Cell::Date(Date::parse(s).ok_or("invalid date")?),
                Literal::Text(_)
                | Literal::Enum(_)
                | Literal::Bool(_)
                | Literal::Decimal(_)
                | Literal::Int(_)
                | Literal::None => continue,
            };
            if !hints.contains(&sample) {
                hints.push(sample);
                if hints.len() == MAX_SAMPLES / 2 {
                    return Ok(hints);
                }
            }
        }
    }
    Ok(hints)
}

fn field_samples(name: &str, ty: &CoreType, hints: &[Cell]) -> Analysis<Vec<Cell>> {
    let domain = Abs::of(ty)?;
    let mut out = Vec::new();
    let mut push = |val: Cell| {
        if out.len() < MAX_SAMPLES && domain.contains(&val) && !out.contains(&val) {
            out.push(val);
        }
    };
    for hint in hints {
        push(hint.clone());
    }
    match &domain {
        Abs::Bool => [false, true].into_iter().for_each(|b| push(Cell::Bool(b))),
        Abs::Int { lo, hi } => [0, 1, -1, *lo, *hi, lo.midpoint(*hi)]
            .into_iter()
            .chain([lo.checked_add(1), hi.checked_sub(1)].into_iter().flatten())
            .for_each(|n| push(Cell::Int(n))),
        Abs::Dec { scale, lo, hi, .. } => {
            let u = 10_i128.checked_pow(u32::from(*scale));
            let nbrs = [
                u,
                u.and_then(i128::checked_neg),
                lo.checked_add(1),
                hi.checked_sub(1),
            ];
            [0, 1, -1, *lo, *hi, lo.midpoint(*hi)]
                .into_iter()
                .chain(nbrs.into_iter().flatten())
                .filter_map(|m| Dec::new(m, *scale))
                .for_each(|d| push(Cell::Dec(d)));
        }
        Abs::Enum(opts) => opts
            .iter()
            .take(MAX_SAMPLES)
            .for_each(|s| push(Cell::Text(s.clone()))),
        Abs::Text { .. } => ["a", "", "ab"]
            .into_iter()
            .for_each(|s| push(Cell::Text(s.to_owned()))),
        Abs::Date { lo, hi } => [
            Date::new(2026, 1, 1),
            Date::new(2000, 1, 1),
            Some(*lo),
            Some(*hi),
        ]
        .into_iter()
        .flatten()
        .for_each(|d| push(Cell::Date(d))),
        Abs::Opt { may_none, .. } => {
            let CoreType::Option { inner } = ty else {
                return Err(format!("unsupported input domain for {name}").into());
            };
            if matches!(inner.as_ref(), CoreType::Option { .. }) {
                return Err(format!("unsupported input domain for {name}").into());
            }
            if *may_none {
                push(Cell::None);
            }
            for val in field_samples(name, inner, hints)? {
                push(Cell::Some(Box::new(val)));
            }
        }
        Abs::Currency => norn_ir::ISO_4217
            .iter()
            .take(MAX_SAMPLES)
            .for_each(|&code| push(Cell::Text(code.to_owned()))),
        Abs::Instant | Abs::Duration | Abs::List { .. } | Abs::Record(_) | Abs::Json => {
            return Err(format!("unsupported input domain for {name}").into());
        }
    }
    if out.is_empty() {
        return Err(format!("no valid sample values for {name}").into());
    }
    Ok(out)
}

fn sample_shape(shape: &Shape, hints: &[Cell]) -> Analysis<Vec<Row>> {
    if shape.is_empty() {
        return Ok(vec![Row::new()]);
    }
    let fields = shape
        .iter()
        .map(|(k, ty)| Ok((k.as_str(), field_samples(k, ty, hints)?)))
        .collect::<Analysis<Vec<_>>>()?;
    let max_len = fields.iter().map(|(_, v)| v.len()).max().unwrap_or(0);
    let mut rows = Vec::new();
    for idx in 0..max_len.min(MAX_SAMPLES) {
        let row = fields
            .iter()
            .filter_map(|(k, v)| Some(((*k).to_owned(), v.get(idx.checked_rem(v.len())?)?.clone())))
            .collect();
        if !rows.contains(&row) {
            rows.push(row);
        }
    }
    if fields.len() > 1 {
        for tpl in rows.clone() {
            for (k, vals) in &fields {
                for val in vals {
                    if rows.len() >= MAX_SAMPLES {
                        return Ok(rows);
                    }
                    let mut row = tpl.clone();
                    row.insert((*k).to_owned(), val.clone());
                    if !rows.contains(&row) {
                        rows.push(row);
                    }
                }
            }
        }
    }
    Ok(rows)
}

pub(super) fn establish(
    laws: &BTreeMap<String, Program>,
    actions: &BTreeMap<String, Action>,
    effective: Option<&super::EffectiveObjectType>,
    peers: Option<&[Row]>,
    fuel: &mut TurnFuel,
) -> Analysis<Vec<Row>> {
    if fuel.remaining() == 0 {
        return Err(FUEL_ERROR.into());
    }
    let hints = literals(laws, actions)?;
    let (mut producers, mut pins) = (Vec::new(), Vec::new());
    for (id, action) in actions {
        let inputs = sample_shape(&action.inputs, &hints).map_err(|why| why.writer(id))?;
        match action.binding.mode {
            BindingMode::Produce => producers.push((id.as_str(), action, inputs)),
            BindingMode::Pin => pins.push((id.as_str(), action, inputs)),
            BindingMode::Consume => {
                return Err(
                    format!("{id} is a consume action and cannot be witnessed here").into(),
                );
            }
        }
    }
    if producers.is_empty() {
        return Err("no constructor action can produce a concrete initial row".into());
    }
    let mut search = Search {
        laws,
        effective,
        target: actions.len(),
        trials: 0,
        reached: Vec::new(),
        witnessed: BTreeSet::new(),
    };
    let cap = if pins.is_empty() { MAX_ROWS } else { SEED_ROWS };
    let direct = peers.is_none().then_some(None);
    for peer in direct
        .into_iter()
        .chain(peers.into_iter().flatten().map(Some))
    {
        if search.trials >= MAX_TRIALS {
            break;
        }
        search.reached.clear();
        search.witnessed.clear();
        if search.run(&producers, &Row::new(), cap, peer, fuel)? {
            return Ok(search.reached);
        }
        let mut cursor = 0_usize;
        while !pins.is_empty() && search.trials < MAX_TRIALS {
            let Some(before) = search.reached.get(cursor).cloned() else {
                break;
            };
            cursor = cursor.saturating_add(1);
            if search.run(&pins, &before, MAX_ROWS, peer, fuel)? {
                return Ok(search.reached);
            }
        }
    }
    let missing: Vec<&str> = actions
        .keys()
        .filter(|id| !search.witnessed.contains(id.as_str()))
        .map(String::as_str)
        .collect();
    let why = if search.trials >= MAX_TRIALS {
        format!("reached {MAX_TRIALS}-trial limit")
    } else if search.reached.is_empty() {
        "no constructor produced a concrete law-satisfying row".into()
    } else if search.reached.len() >= MAX_ROWS {
        format!("reached {MAX_ROWS}-row limit")
    } else {
        "exhausted bounded samples".into()
    };
    Err(format!(
        "could not witness reachable execution for {} ({why})",
        missing.join(", ")
    )
    .into())
}
