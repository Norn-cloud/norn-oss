use std::borrow::Cow;
use std::collections::BTreeMap;

use norn_core::fuel::V2_RULE_FUEL;
use norn_ir::v2::{
    core::{Block, Op, Param, RulePayloadV3},
    idx::{IdxVec, ParamId},
};

use super::{Result, Shape};
use crate::v2_ext::{ProgramFacts, each_op, env};

const PREFIX: &str = "~setting:";

pub(super) enum Mode {
    Closed,
    EffectiveDay,
}

impl Mode {
    pub(super) fn bind<'a>(
        &self,
        rule: &mut RulePayloadV3,
        inputs: &'a Shape,
    ) -> Result<Cow<'a, Shape>> {
        if matches!(self, Self::Closed) {
            return Ok(Cow::Borrowed(inputs));
        }
        let mut reads = false;
        each_op(&rule.program, &mut |op| {
            reads |= matches!(op, Op::ReadSetting { .. });
        });
        if !reads {
            return Ok(Cow::Borrowed(inputs));
        }
        let mut context = env(&rule.slice);
        context.budget = V2_RULE_FUEL;
        let facts = ProgramFacts::admit_rule(rule, &context).map_err(|why| why.to_string())?;
        let mut extended = inputs.clone();
        for (key, ty) in facts.admitted().settings() {
            if key.is_empty() || key.trim() != key {
                return Err("expected a canonical setting key".into());
            }
            let name = format!("{PREFIX}{key}");
            if extended.insert(name.clone(), ty.clone()).is_some()
                || rule.params.insert(name.clone(), ty.clone()).is_some()
            {
                return Err("setting overlaps a named input".into());
            }
        }
        let previous = std::mem::take(&mut rule.program.params);
        let mut slots = BTreeMap::new();
        for (name, ty) in &rule.params {
            let param = rule
                .program
                .params
                .push(Param {
                    name: name.clone(),
                    ty: ty.clone(),
                })
                .map_err(|why| why.to_string())?;
            slots.insert(name.as_str(), param);
        }
        replace(&mut rule.program.body, &slots, &previous)?;
        Ok(Cow::Owned(extended))
    }
}

pub(super) fn check_inputs(inputs: &Shape) -> Result<()> {
    if inputs.keys().any(|name| name.starts_with(PREFIX)) {
        return Err("named input overlaps a setting".into());
    }
    Ok(())
}

fn replace(
    block: &mut Block,
    slots: &BTreeMap<&str, ParamId>,
    previous: &IdxVec<ParamId, Param>,
) -> Result<()> {
    for term in &mut block.lets {
        if let Op::ReadSetting { key, as_of } = &term.op {
            if as_of.is_some() {
                return Err("dated settings require a separate snapshot".into());
            }
            let name = format!("{PREFIX}{key}");
            let param = *slots.get(name.as_str()).ok_or("missing setting slot")?;
            term.op = Op::Param { param };
        } else if let Op::Param { param } = &mut term.op {
            let input = previous.get(*param).ok_or("missing action parameter")?;
            *param = *slots.get(input.name.as_str()).ok_or("missing input slot")?;
        } else if let Op::If {
            then, otherwise, ..
        } = &mut term.op
        {
            replace(then, slots, previous)?;
            replace(otherwise, slots, previous)?;
        } else if let Op::Fold { step, .. } | Op::AgreeBy { step, .. } = &mut term.op {
            replace(step, slots, previous)?;
        }
    }
    Ok(())
}
