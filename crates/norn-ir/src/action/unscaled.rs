#![doc = " Exact quantity derivations cross the action boundary as integer strings."]
use super::ActionInputDerivation;
use crate::v2::core::{Block, CoreProgram, Let, Literal, Op, ReadPath};
use crate::v2::idx::{Idx, IdxVec, ValueId};
use crate::v2::ty::{CoreType, DecimalTy, widest_decimal};
use crate::{DecimalLiteral, PropertyId, Rounding};

impl ActionInputDerivation {
    #[doc = " Recognize only the canonical unscaled calculation on a generated amount field."]
    #[must_use]
    pub fn is_unscaled_amount(&self) -> bool {
        if self.input_required
            || !(self.field == "amount_unscaled"
                || self
                    .field
                    .strip_prefix("$nornLedgerAmount")
                    .is_some_and(|s| s.parse::<u32>().is_ok_and(|i| i.to_string() == s)))
        {
            return false;
        }
        let Some(Let {
            op: Op::Read { path },
            ty: CoreType::Decimal(decimal),
            ..
        }) = self.expression.body.lets.first()
        else {
            return false;
        };
        self.expression
            == decimal_to_unscaled_core(path.property.as_str(), usize::from(decimal.scale))
    }
}

#[doc = " Lowers an exact decimal input field `input.<field>` at `scale` to an exact"]
#[doc = " scale-0 unscaled decimal [`CoreProgram`], trapping with `RoundingRequired`"]
#[doc = " if fractional digits exceed `scale`."]
#[must_use]
pub fn decimal_to_unscaled_core(field: &str, scale: usize) -> CoreProgram {
    let scale_u8 = u8::try_from(scale).unwrap_or(18).min(18);
    let mut in_dec = widest_decimal(scale_u8);
    in_dec.rounding = Some(Rounding::Refuse);
    let read_let = Let {
        id: ValueId::from_raw(0),
        ty: CoreType::Decimal(Box::new(in_dec)),
        op: Op::Read {
            path: ReadPath {
                alias: "input".to_owned(),
                hops: Vec::new(),
                property: PropertyId(field.to_owned()),
            },
        },
    };
    let unit_step = if scale_u8 == 0 {
        DecimalLiteral("1".to_owned())
    } else {
        DecimalLiteral(format!(
            "0.{}1",
            "0".repeat(usize::from(scale_u8.saturating_sub(1)))
        ))
    };
    let den_let = Let {
        id: ValueId::from_raw(1),
        ty: CoreType::Decimal(Box::new(DecimalTy {
            scale: scale_u8,
            lo: unit_step.clone(),
            hi: unit_step.clone(),
            rounding: None,
        })),
        op: Op::Const {
            value: Literal::Decimal(unit_step),
        },
    };
    let mut out_dec = widest_decimal(0);
    out_dec.rounding = Some(Rounding::Refuse);
    let div_let = Let {
        id: ValueId::from_raw(2),
        ty: CoreType::Decimal(Box::new(out_dec)),
        op: Op::Div {
            num: ValueId::from_raw(0),
            den: ValueId::from_raw(1),
            rounding: Rounding::Refuse,
            scale: 0,
        },
    };
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![read_let, den_let, div_let],
            result: ValueId::from_raw(2),
        },
    }
}
