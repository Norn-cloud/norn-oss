use std::collections::BTreeMap;

use norn_core::{AdmittedCore, Totality, admit_core};
use norn_ir::v2::{
    core::{Block, Op, Param, UnOp},
    idx::{IdxVec, ParamId, ValueId},
    ty::CoreType,
};

use super::Result;
use crate::v2_ext::env;

const MAX_OBSERVATIONS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Observation {
    Trim(ValueId),
    Len(ValueId),
}

#[derive(Default)]
struct Abstraction {
    text: BTreeMap<ValueId, (ValueId, u32)>,
    observations: BTreeMap<Observation, (ValueId, ParamId)>,
}

impl Abstraction {
    fn parameter(
        &mut self,
        params: &mut IdxVec<ParamId, Param>,
        key: Observation,
        id: ValueId,
        ty: &CoreType,
    ) -> Result<(ValueId, ParamId)> {
        if let Some(&(canonical, param)) = self.observations.get(&key) {
            if params.get(param).map(|p| &p.ty) != Some(ty) {
                return Err("inconsistent types for identical text observation".into());
            }
            return Ok((canonical, param));
        }
        if self.observations.len() >= MAX_OBSERVATIONS {
            return Err("too many text observations in writer condition".into());
        }
        let param = params
            .push(Param {
                name: format!("v{}", params.len()),
                ty: ty.clone(),
            })
            .map_err(|why| why.to_string())?;
        self.observations.insert(key, (id, param));
        Ok((id, param))
    }

    fn rewrite(&mut self, block: &mut Block, params: &mut IdxVec<ParamId, Param>) -> Result<()> {
        for term in &mut block.lets {
            let mut canonical = term.id;
            if let Op::If {
                then, otherwise, ..
            } = &mut term.op
            {
                self.rewrite(then, params)?;
                self.rewrite(otherwise, params)?;
            } else if let Op::Un { fun, arg } = &term.op
                && matches!(fun, UnOp::Trim | UnOp::Len)
            {
                let &(source, max) = self.text.get(arg).ok_or("expected a direct text operand")?;
                let key = if *fun == UnOp::Trim
                    && matches!(&term.ty, CoreType::Text { max_bytes } if *max_bytes >= max)
                {
                    Observation::Trim(source)
                } else if *fun == UnOp::Len
                    && matches!(&term.ty, CoreType::Int(range) if range.lo <= 0 && range.hi >= i64::from(max))
                {
                    Observation::Len(source)
                } else {
                    return Err("observation domain must cover every possible text result".into());
                };
                let (first, param) = self.parameter(params, key, term.id, &term.ty)?;
                term.op = Op::Param { param };
                canonical = first;
            }
            if let CoreType::Text { max_bytes } = &term.ty
                && self.text.insert(term.id, (canonical, *max_bytes)).is_some()
            {
                return Err("duplicate text binding in writer condition".into());
            }
        }
        Ok(())
    }
}

pub(super) fn abstract_text(core: AdmittedCore) -> Result<(AdmittedCore, usize)> {
    if core.totality() != Totality::Total || !core.program().tables.is_empty() {
        return Err("text abstraction requires a total formula without tables".into());
    }
    let mut program = core.program().clone();
    let mut state = Abstraction::default();
    state.rewrite(&mut program.body, &mut program.params)?;
    let count = state.observations.len();
    if count == 0 {
        return Ok((core, 0));
    }
    let admitted = admit_core(program, &env(&[])).map_err(|why| why.to_string())?;
    if admitted.totality() != Totality::Total {
        return Err("text-abstracted formula may trap or exceed budget".into());
    }
    Ok((admitted, count))
}
