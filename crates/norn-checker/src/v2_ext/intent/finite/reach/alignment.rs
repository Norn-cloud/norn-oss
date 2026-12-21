use std::collections::BTreeMap;

use norn_core::{Abs, TurnFuel};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Op};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ingress::SYSTEM_PREFIX;

use super::super::context::sample_allowed;
use super::{Action, Analysis, FUEL_ERROR, MAX_SAMPLES, Program, Row};

enum Leaf<'a> {
    Input(&'a str),
    Field(bool, &'a str),
}

struct Hint(String, Abs, bool, String);

pub(super) struct Alignment(Vec<Hint>);

type Candidates = BTreeMap<String, Option<(bool, String)>>;

impl Alignment {
    pub(super) fn collect(action: &Action, fuel: &mut TurnFuel) -> Analysis<Self> {
        let mut candidates = Candidates::new();
        for refusal in &action.refusals {
            let program = refusal.total_program()?;
            let mut defs = BTreeMap::new();
            let ctx = (program, refusal, action);
            scan_block(&program.body, ctx, &mut defs, &mut candidates, fuel)?;
        }
        let mut hints = Vec::new();
        for (input, target) in candidates {
            if hints.len() >= MAX_SAMPLES {
                break;
            }
            if let Some((peer, field)) = target
                && let Some(ty) = action.inputs.get(&input)
            {
                hints.push(Hint(input, Abs::of(ty)?, peer, field));
            }
        }
        Ok(Self(hints))
    }

    pub(super) fn aligned(
        &self,
        input: &Row,
        local: Option<&Row>,
        peer: Option<&Row>,
    ) -> Option<Row> {
        let mut out: Option<Row> = None;
        for Hint(key, domain, is_peer, field) in &self.0 {
            let row = if *is_peer { peer } else { local };
            if let Some(value) = row.and_then(|fields| fields.get(field))
                && input.get(key).is_some_and(|cur| cur != value)
                && domain.contains(value)
                && sample_allowed(key, value)
            {
                out.get_or_insert_with(|| input.clone())
                    .insert(key.clone(), value.clone());
            }
        }
        out
    }
}

fn scan_block<'a>(
    block: &'a Block,
    ctx: (&'a CoreProgram, &'a Program, &Action),
    defs: &mut BTreeMap<ValueId, Leaf<'a>>,
    candidates: &mut Candidates,
    fuel: &mut TurnFuel,
) -> Analysis<()> {
    let (program, refusal, action) = ctx;
    fuel.charge(u64::try_from(block.lets.len()).map_err(|_err| FUEL_ERROR)?)
        .map_err(|_err| FUEL_ERROR)?;
    for term in &block.lets {
        if let Op::Param { param } = &term.op
            && let Some(slot) = program.params.get(*param)
            && !slot.name.starts_with(SYSTEM_PREFIX)
            && action.inputs.get(&slot.name) == Some(&slot.ty)
        {
            defs.insert(term.id, Leaf::Input(slot.name.as_str()));
        } else if let Op::Read { path } = &term.op
            && path.hops.is_empty()
        {
            let peer = refusal.peer_field(path);
            defs.insert(
                term.id,
                Leaf::Field(peer.is_some(), peer.unwrap_or(&path.property.0)),
            );
        } else if let Op::Bin {
            fun: BinOp::Ne,
            lhs,
            rhs,
        } = &term.op
            && let (Some(l), Some(r)) = (defs.get(lhs), defs.get(rhs))
        {
            record(l, r, candidates);
        } else if let Op::If {
            then, otherwise, ..
        } = &term.op
        {
            scan_block(then, ctx, defs, candidates, fuel)?;
            scan_block(otherwise, ctx, defs, candidates, fuel)?;
        }
    }
    Ok(())
}

fn record(lhs: &Leaf<'_>, rhs: &Leaf<'_>, candidates: &mut Candidates) {
    let (input, peer, field) = match (lhs, rhs) {
        (Leaf::Input(input), Leaf::Field(peer, field))
        | (Leaf::Field(peer, field), Leaf::Input(input)) => (*input, *peer, *field),
        (Leaf::Input(_), Leaf::Input(_)) | (Leaf::Field(_, _), Leaf::Field(_, _)) => return,
    };
    if let Some(slot) = candidates.get_mut(input) {
        if slot.as_ref().is_some_and(|x| x.0 != peer || x.1 != field) {
            *slot = None;
        }
    } else {
        candidates.insert(input.to_owned(), Some((peer, field.to_owned())));
    }
}
