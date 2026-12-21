use std::collections::{BTreeSet, VecDeque};

use norn_core::TurnFuel;
use norn_ir::v2::claims::BindingMode;

use super::super::{EffectiveObjectType, Prepared, named};
use super::{Action, Analysis, FUEL_ERROR, MAX_ROWS, MAX_SAMPLES, MAX_TRIALS, Row};

type State = [Option<Row>; 2];

struct Side<'a> {
    action: &'a Action,
    record: &'a Prepared,
    effective: Option<&'a EffectiveObjectType>,
}

struct Writer<'a> {
    name: &'a str,
    sides: [Option<Side<'a>>; 2],
    inputs: super::Samples,
}

impl Writer<'_> {
    fn enabled(&self, before: &State) -> bool {
        let [child, parent] = before;
        self.sides
            .iter()
            .zip([(child, parent), (parent, child)])
            .all(|(side, (row, peer))| {
                let Some(side) = side else {
                    return true;
                };
                let bound = match side.action.binding.mode {
                    BindingMode::Produce => row.is_none(),
                    BindingMode::Pin => row.is_some(),
                    BindingMode::Consume => false,
                };
                bound && (!side.action.needs_peer || peer.is_some())
            })
    }

    fn transition(
        &self,
        before: &State,
        input: &Row,
        fuel: &mut TurnFuel,
    ) -> Analysis<Option<State>> {
        let empty = Row::new();
        let [child, parent] = before;
        let mut after: State = before.clone();
        let reads = [(child, parent), (parent, child)];
        for ((slot, (local, peer)), side) in after.iter_mut().zip(reads).zip(&self.sides) {
            let Some(side) = side else {
                continue;
            };
            let Some(row) = side.action.propose(
                local.as_ref().unwrap_or(&empty),
                input,
                peer.as_ref(),
                fuel,
            )?
            else {
                return Ok(None);
            };
            if side.effective.is_some_and(|ty| !named::accepts(ty, &row)) {
                return Ok(None);
            }
            *slot = Some(row);
        }
        let [child, parent] = &after;
        for ((row, peer), side) in [(child, parent), (parent, child)]
            .into_iter()
            .zip(&self.sides)
        {
            if let (Some(row), Some(side)) = (row, side) {
                let mut linked = std::borrow::Cow::Borrowed(&empty);
                for (id, law) in &side.record.laws {
                    law.bind_peer(peer.as_ref(), &mut linked)?;
                    if !law.test(row, &linked, fuel)? {
                        return Err(format!("reached a concrete row violating law {id}").into());
                    }
                }
            }
        }
        Ok(Some(after))
    }
}

fn writers<'a>(
    records: [&'a Prepared; 2],
    types: [Option<&'a EffectiveObjectType>; 2],
    fuel: &mut TurnFuel,
) -> Analysis<Vec<Writer<'a>>> {
    let mut hints = Vec::new();
    let mut ids = BTreeSet::new();
    for record in records {
        if !record
            .actions
            .values()
            .any(|a| a.binding.mode == BindingMode::Produce)
        {
            return Err("no constructor action can produce a concrete initial row".into());
        }
        ids.extend(record.actions.keys().map(String::as_str));
        for sample in super::literals(&record.laws, &record.actions)? {
            if !hints.contains(&sample) && hints.len() < MAX_SAMPLES / 2 {
                hints.push(sample);
            }
        }
    }
    let [source, target] = records;
    let [left, right] = types;
    let mut out = Vec::with_capacity(ids.len());
    for name in ids {
        let child = source.actions.get(name);
        let parent = target.actions.get(name);
        if let (Some(a), Some(b)) = (child, parent)
            && (a.inputs != b.inputs || a.sampled_day != b.sampled_day)
        {
            return Err(format!("{name}: incompatible paired action inputs").into());
        }
        let action = child.or(parent).ok_or("missing paired writer")?;
        let inputs = super::Samples::new(action, &source.columns, &hints, fuel)
            .map_err(|why| why.writer(name))?;
        let sides = [
            child.map(|action| Side {
                action,
                record: source,
                effective: left,
            }),
            parent.map(|action| Side {
                action,
                record: target,
                effective: right,
            }),
        ];
        out.push(Writer {
            name,
            sides,
            inputs,
        });
    }
    Ok(out)
}

pub(in super::super) fn establish(
    source: &Prepared,
    target: &Prepared,
    types: [Option<&EffectiveObjectType>; 2],
    fuel: &mut TurnFuel,
) -> Analysis<Vec<Row>> {
    if fuel.remaining() == 0 {
        return Err(FUEL_ERROR.into());
    }
    let writers = writers([source, target], types, fuel)?;
    let mut missing: BTreeSet<_> = writers.iter().map(|w| w.name).collect();
    let mut states: Vec<State> = vec![State::default()];
    let mut frontier = VecDeque::from([(0usize, 0usize)]);
    let mut trials = 0usize;
    while let Some((position, sample)) = frontier.pop_front() {
        let mut more = false;
        for writer in &writers {
            let before = states.get(position).ok_or("missing joint pre-state")?;
            if !writer.enabled(before)
                || (states.len() > MAX_ROWS && !missing.contains(writer.name))
            {
                continue;
            }
            let Some(input) = writer.inputs.rows.get(sample) else {
                continue;
            };
            if trials >= MAX_TRIALS {
                return Err("trial limit for coupled writer reachability".into());
            }
            more |= writer.inputs.rows.len() > sample.saturating_add(1);
            let [child, parent] = before;
            let (local, peer) = if matches!(&writer.sides, [Some(_), _]) {
                (child, parent)
            } else {
                (parent, child)
            };
            let Some(after) = writer
                .inputs
                .attempt(
                    input,
                    local.as_ref(),
                    peer.as_ref(),
                    &mut trials,
                    |candidate| writer.transition(before, candidate, fuel),
                )
                .map_err(|why| why.writer(writer.name))?
            else {
                continue;
            };
            missing.remove(writer.name);
            let reserve = missing.len();
            if states.len().saturating_add(reserve) <= MAX_ROWS && !states.contains(&after) {
                frontier.push_back((states.len(), 0));
                states.push(after);
            }
            if missing.is_empty() {
                let mut samples = Vec::new();
                for [_, parent] in states {
                    if let Some(row) = parent
                        && !samples.contains(&row)
                    {
                        samples.push(row);
                    }
                }
                if samples.is_empty() {
                    return Err("no reachable linked target".into());
                }
                return Ok(samples);
            }
        }
        if more {
            frontier.push_back((position, sample.saturating_add(1)));
        }
    }
    let names = missing.into_iter().collect::<Vec<_>>().join(", ");
    Err(format!("could not witness reachable execution for {names} (bounded joint samples)").into())
}
