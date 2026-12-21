mod alignment;
pub(super) mod coupled;
mod private;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Abs, Date, Dec, TurnFuel, Value as Cell};
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::core::{Literal, Op};
use norn_ir::v2::ty::CoreType;

use super::super::program::{Analysis, FUEL_ERROR, Program, Row, Shape};
use super::Action;

const MAX_TRIALS: usize = 4096;
pub(super) const MAX_ROWS: usize = 64;
const SEED_ROWS: usize = 32;
const MAX_SAMPLES: usize = 32;

type Writer<'a> = (&'a str, &'a Action, Samples);

struct Samples {
    rows: Vec<Row>,
    alignment: alignment::Alignment,
}

pub(super) fn guarded_samples(
    action: &Action,
    columns: &super::blind::Columns,
    hints: &[Cell],
    fuel: &mut TurnFuel,
) -> Analysis<Vec<Row>> {
    let mut rows = sample_inputs(action, columns, hints)?;
    private::select(action, columns, &mut rows, fuel)?;
    Ok(rows)
}

impl Samples {
    fn new(
        action: &Action,
        columns: &super::blind::Columns,
        hints: &[Cell],
        fuel: &mut TurnFuel,
    ) -> Analysis<Self> {
        Ok(Self {
            rows: guarded_samples(action, columns, hints, fuel)?,
            alignment: alignment::Alignment::collect(action, fuel)?,
        })
    }

    fn attempt<T>(
        &self,
        input: &Row,
        local: Option<&Row>,
        peer: Option<&Row>,
        trials: &mut usize,
        mut propose: impl FnMut(&Row) -> Analysis<Option<T>>,
    ) -> Analysis<Option<T>> {
        if *trials >= MAX_TRIALS {
            return Ok(None);
        }
        *trials = trials.saturating_add(1);
        let result = propose(input)?;
        if result.is_none()
            && *trials < MAX_TRIALS
            && let Some(candidate) = self.alignment.aligned(input, local, peer)
        {
            *trials = trials.saturating_add(1);
            return propose(&candidate);
        }
        Ok(result)
    }
}

#[derive(Default)]
struct Published {
    groups: Vec<Vec<Row>>,
    count: usize,
}

impl Published {
    fn insert(&mut self, row: Row) -> Analysis<()> {
        let group = self.groups.last_mut().ok_or("missing witness context")?;
        if self.count < MAX_ROWS && !group.contains(&row) {
            group.push(row);
            self.count = self.count.saturating_add(1);
        }
        Ok(())
    }
}

struct Search<'a> {
    laws: &'a BTreeMap<String, Program>,
    effective: Option<&'a super::EffectiveObjectType>,
    target: usize,
    trials: usize,
    limit: usize,
    published: Option<Published>,
    reached: Vec<Row>,
    witnessed: BTreeSet<&'a str>,
}

impl Action {
    fn propose(
        &self,
        before: &Row,
        input: &Row,
        peer: Option<&Row>,
        fuel: &mut TurnFuel,
    ) -> Analysis<Option<Row>> {
        if self.needs_peer && peer.is_none() {
            return Ok(None);
        }
        let mut inputs = std::borrow::Cow::Borrowed(input);
        for program in self.refusals.iter().chain(self.writes.values()) {
            program.bind_peer(peer, &mut inputs)?;
        }
        self.result(before, &inputs, fuel)
    }
}

impl<'a> Search<'a> {
    fn run(
        &mut self,
        writers: &[Writer<'a>],
        before: &Row,
        cap: usize,
        peer: Option<&Row>,
        fuel: &mut TurnFuel,
    ) -> Analysis<()> {
        let empty = Row::new();
        let mut linked = std::borrow::Cow::Borrowed(&empty);
        for law in self.laws.values() {
            law.bind_peer(peer, &mut linked)?;
        }
        let max_in = writers
            .iter()
            .map(|(_, _, samples)| samples.rows.len())
            .max()
            .unwrap_or(0);
        for idx in 0..max_in {
            for (id, action, inputs) in writers {
                if cap < MAX_ROWS && self.reached.len() >= cap && self.witnessed.contains(*id) {
                    continue;
                }
                let Some(input) = inputs.rows.get(idx) else {
                    continue;
                };
                if self.trials >= self.limit {
                    return Ok(());
                }
                let Some(after) = inputs
                    .attempt(input, Some(before), peer, &mut self.trials, |candidate| {
                        Ok(action
                            .propose(before, candidate, peer, fuel)?
                            .filter(|row| {
                                self.effective
                                    .is_none_or(|ty| super::named::accepts(ty, row))
                            }))
                    })
                    .map_err(|why| why.writer(id))?
                else {
                    continue;
                };
                for (law_id, law) in self.laws {
                    if !law.test(&after, &linked, fuel)? {
                        return Err(
                            format!("{id} reached a concrete row violating law {law_id}").into(),
                        );
                    }
                }
                let fresh = self.witnessed.insert(*id);
                let live = action.binding.mode != BindingMode::Consume;
                if fresh {
                    if live && let Some(samples) = &mut self.published {
                        samples.insert(after.clone())?;
                    }
                    if self.witnessed.len() == self.target {
                        let extra = if self.published.is_some() {
                            SEED_ROWS
                        } else {
                            0
                        };
                        self.limit = self.trials.saturating_add(extra).min(MAX_TRIALS);
                    }
                }
                let store = self.reached.len() < cap || (fresh && self.reached.len() < MAX_ROWS);
                if live && store && !self.reached.contains(&after) {
                    self.reached.push(after);
                }
                if self.witnessed.len() == self.target && self.reached.len() >= MAX_ROWS {
                    self.limit = self.trials;
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

fn literals(record: &super::Prepared) -> Analysis<Vec<Cell>> {
    let mut hints = Vec::new();
    let mut rules = Vec::new();
    for action in record.actions.values() {
        rules.extend(record.columns.public_rules(action)?);
    }
    for rule in rules.into_iter().chain(record.laws.values()) {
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
        if out.len() < MAX_SAMPLES
            && domain.contains(&val)
            && super::context::sample_allowed(name, &val)
            && !out.contains(&val)
        {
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
    if matches!(domain, Abs::Text { .. }) {
        out.sort_by_key(|value| matches!(value, Cell::Text(text) if text.trim().is_empty()));
    }
    if out.is_empty() {
        return Err(format!("no valid sample values for {name}").into());
    }
    Ok(out)
}

struct FieldSamples<'a> {
    key: &'a str,
    optional: bool,
    values: Vec<Cell>,
}

fn push_unique(rows: &mut Vec<Row>, row: Row) {
    if rows.len() < MAX_SAMPLES && !rows.contains(&row) {
        rows.push(row);
    }
}

fn push_variant(rows: &mut Vec<Row>, base: &Row, key: &str, value: &Cell) {
    if rows.len() >= MAX_SAMPLES {
        return;
    }
    let mut row = base.clone();
    row.insert(key.to_owned(), value.clone());
    push_unique(rows, row);
}

fn diagonal_row(fields: &[FieldSamples<'_>], idx: usize) -> Option<Row> {
    fields
        .iter()
        .map(|field| {
            let slot = idx.checked_rem(field.values.len())?;
            Some((field.key.to_owned(), field.values.get(slot)?.clone()))
        })
        .collect()
}

fn vary_at(
    rows: &mut Vec<Row>,
    base: &Row,
    fields: &[FieldSamples<'_>],
    order: &[usize],
    val_idx: usize,
    optional_only: bool,
) {
    for &fi in order {
        if rows.len() >= MAX_SAMPLES {
            return;
        }
        if let Some(field) = fields.get(fi)
            && (!optional_only || field.optional)
            && let Some(val) = field.values.get(val_idx)
        {
            push_variant(rows, base, field.key, val);
        }
    }
}

fn sample_shape(shape: &Shape, hints: &[Cell]) -> Analysis<Vec<Row>> {
    if shape.is_empty() {
        return Ok(vec![Row::new()]);
    }
    let fields = shape
        .iter()
        .map(|(k, ty)| {
            Ok(FieldSamples {
                key: k.as_str(),
                optional: matches!(ty, CoreType::Option { .. }),
                values: field_samples(k, ty, hints)?,
            })
        })
        .collect::<Analysis<Vec<_>>>()?;
    if let [only] = fields.as_slice() {
        return Ok(only
            .values
            .iter()
            .take(MAX_SAMPLES)
            .map(|val| Row::from([(only.key.to_owned(), val.clone())]))
            .collect());
    }
    let max_len = fields
        .iter()
        .map(|field| field.values.len())
        .max()
        .unwrap_or(0);
    let order: Vec<usize> = fields
        .iter()
        .enumerate()
        .filter(|(_, field)| field.optional && field.values.len() > 1)
        .chain(
            fields
                .iter()
                .enumerate()
                .filter(|(_, field)| !field.optional && field.values.len() > 1),
        )
        .map(|(idx, _)| idx)
        .collect();
    let diag_count = max_len.min(MAX_SAMPLES.saturating_sub(order.len()).clamp(2, 4));
    let mut rows = Vec::new();
    for idx in 0..diag_count {
        if let Some(row) = diagonal_row(&fields, idx) {
            push_unique(&mut rows, row);
        }
    }
    let anchors = rows.clone();
    if let Some(base) = anchors.first() {
        vary_at(&mut rows, base, &fields, &order, 1, false);
    }
    if let Some(base) = anchors.get(1) {
        vary_at(&mut rows, base, &fields, &order, 0, false);
    }
    for anchor in anchors.iter().skip(2) {
        vary_at(&mut rows, anchor, &fields, &order, 0, true);
    }
    for val_idx in 2..max_len {
        if rows.len() >= MAX_SAMPLES {
            return Ok(rows);
        }
        if val_idx >= diag_count
            && let Some(row) = diagonal_row(&fields, val_idx)
        {
            push_unique(&mut rows, row);
        }
        if let Some(base) = anchors.first() {
            vary_at(&mut rows, base, &fields, &order, val_idx, false);
        }
    }
    if rows.len() < MAX_SAMPLES {
        let seed = rows.clone();
        for val_idx in 0..max_len {
            for tpl in &seed {
                if rows.len() >= MAX_SAMPLES {
                    return Ok(rows);
                }
                vary_at(&mut rows, tpl, &fields, &order, val_idx, false);
            }
        }
    }
    Ok(rows)
}

pub(super) fn sample_inputs(
    action: &Action,
    columns: &super::blind::Columns,
    hints: &[Cell],
) -> Analysis<Vec<Row>> {
    let private = columns.inputs(action)?;
    if private.is_empty() && action.sampled_day.is_none() {
        return sample_shape(&action.inputs, hints);
    }
    let mut plain = action.inputs.clone();
    let mut fixed = Row::new();
    if let Some(today) = action.sampled_day {
        plain.remove(norn_ir::v2::ingress::TODAY);
        fixed.insert(norn_ir::v2::ingress::TODAY.to_owned(), Cell::Date(today));
    }
    for key in private.into_keys() {
        let ty = plain.remove(key).ok_or("missing dedicated input")?;
        let seed = field_samples(key, &ty, &[])?
            .into_iter()
            .next()
            .ok_or("no valid private input")?;
        fixed.insert(key.to_owned(), seed);
    }
    let mut rows = sample_shape(&plain, hints)?;
    for input in &mut rows {
        input.extend(fixed.clone());
    }
    Ok(rows)
}

pub(super) fn establish(
    prepared: &super::Prepared,
    effective: Option<&super::EffectiveObjectType>,
    peers: Option<&[Vec<Row>]>,
    retain: bool,
    fuel: &mut TurnFuel,
) -> Analysis<Vec<Vec<Row>>> {
    if fuel.remaining() == 0 {
        return Err(FUEL_ERROR.into());
    }
    let super::Prepared {
        laws,
        actions,
        columns,
        ..
    } = prepared;
    let hints = literals(prepared)?;
    let (mut producers, mut pins) = (Vec::new(), Vec::new());
    for (id, action) in actions {
        let inputs = Samples::new(action, columns, &hints, fuel).map_err(|why| why.writer(id))?;
        match action.binding.mode {
            BindingMode::Produce => producers.push((id.as_str(), action, inputs)),
            BindingMode::Pin | BindingMode::Consume => pins.push((id.as_str(), action, inputs)),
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
        limit: MAX_TRIALS,
        published: retain.then(Published::default),
        reached: Vec::new(),
        witnessed: BTreeSet::new(),
    };
    let cap = if pins.is_empty() { MAX_ROWS } else { SEED_ROWS };
    let mut peak_rows = 0;
    let direct = peers.is_none().then_some(None);
    for peer in direct
        .into_iter()
        .chain(peers.into_iter().flatten().flatten().map(Some))
    {
        if search.trials >= MAX_TRIALS {
            break;
        }
        search.reached.clear();
        if let Some(samples) = &mut search.published {
            samples.groups.push(Vec::new());
        }
        search.run(&producers, &Row::new(), cap, peer, fuel)?;
        let mut cursor = 0_usize;
        while !pins.is_empty() && search.trials < search.limit {
            let Some(before) = search.reached.get(cursor).cloned() else {
                break;
            };
            cursor = cursor.saturating_add(1);
            search.run(&pins, &before, MAX_ROWS, peer, fuel)?;
        }
        peak_rows = peak_rows.max(search.reached.len());
        if search.witnessed.len() == search.target {
            let Some(mut samples) = search.published else {
                return Ok(Vec::new());
            };
            for row in search.reached {
                samples.insert(row)?;
            }
            samples.groups.retain(|group| !group.is_empty());
            return Ok(samples.groups);
        }
    }
    let missing: Vec<&str> = actions
        .keys()
        .filter(|id| !search.witnessed.contains(id.as_str()))
        .map(String::as_str)
        .collect();
    let why = if search.trials >= MAX_TRIALS {
        format!("reached {MAX_TRIALS}-trial limit")
    } else if peak_rows == 0 {
        "no constructor produced a concrete law-satisfying row".into()
    } else if peak_rows >= MAX_ROWS {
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
