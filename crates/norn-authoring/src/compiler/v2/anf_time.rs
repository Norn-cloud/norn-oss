use norn_ir::v2::core::{Literal, Op};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::{CoreType, IntRange};
use tsrs_ast::Node;
use tsrs_core::P;

use super::{Core, constant, ill_typed, is_iso_date, unbounded};
use crate::compiler::types::CompileError;

fn field(part: &str, limit: u8) -> Option<i64> {
    let n = part.parse::<u8>().ok()?;
    (part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit()) && n < limit)
        .then_some(i64::from(n))
}

fn instant_parts(text: &str) -> Option<(String, i64)> {
    let (wall, adjustment) = if let Some(wall) = text.strip_suffix(['Z', 'z']) {
        (wall, 0)
    } else {
        let (wall, offset) = text.split_at_checked(text.len().checked_sub(6)?)?;
        let (hours, minutes) = offset.get(1..)?.split_once(':')?;
        let seconds = field(hours, 24)?
            .checked_mul(3600)?
            .checked_add(field(minutes, 60)?.checked_mul(60)?)?;
        (
            wall,
            match offset.as_bytes().first()? {
                b'+' => seconds.checked_neg()?,
                b'-' => seconds,
                _ => return None,
            },
        )
    };
    let (date, time) = wall.split_once(['T', 't'])?;
    if !is_iso_date(date) || date.starts_with("0000") {
        return None;
    }
    let hms = if let Some((clock, fraction)) = time.split_once('.') {
        if !(1..=9).contains(&fraction.len()) || !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        clock
    } else {
        time
    };
    let (hour, rest) = hms.split_once(':')?;
    let (minute, second) = rest.split_once(':')?;
    field(hour, 24)?;
    field(minute, 60)?;
    field(second, 60)?;
    Some((format!("{date}T{time}"), adjustment))
}

impl Core<'_> {
    pub(super) fn instant_operand(
        &mut self,
        node: P<Node>,
        depth: usize,
    ) -> Result<ValueId, CompileError> {
        let (id, ty) = self.lower(node, depth)?;
        if ty == CoreType::Instant {
            return Ok(id);
        }
        let Some(Literal::Enum(text) | Literal::Text(text)) = self.literal_value(id) else {
            return Err(ill_typed(node, "a timestamp operation"));
        };
        let (wall, adjustment) = instant_parts(text).ok_or_else(|| {
            CompileError::new(
                "NORN-V2-LITERAL",
                "an instant requires an RFC 3339 timestamp with seconds and an explicit offset",
                node,
            )
        })?;
        let max_bytes =
            u32::try_from(wall.len()).map_err(|error| unbounded(node, &error.to_string()))?;
        let ty = CoreType::Text { max_bytes };
        let op = constant(Literal::Text(wall));
        let local = if let Some(binding) = self.lets.last_mut().filter(|binding| binding.id == id) {
            binding.ty = ty;
            binding.op = op;
            id
        } else {
            self.bind(ty, op, node)?.0
        };
        let (zone, _) = self.bind(
            CoreType::Text { max_bytes: 3 },
            constant(Literal::Text("UTC".to_owned())),
            node,
        )?;
        let (policy, _) = self.bind(
            CoreType::Text { max_bytes: 6 },
            constant(Literal::Text("reject".to_owned())),
            node,
        )?;
        let (instant, _) = self.bind(
            CoreType::Instant,
            Op::ResolveLocalTimestamp {
                local,
                zone,
                policy,
            },
            node,
        )?;
        if adjustment == 0 {
            return Ok(instant);
        }
        let (seconds, _) = self.bind(
            CoreType::Int(IntRange {
                lo: adjustment,
                hi: adjustment,
            }),
            constant(Literal::Int(adjustment)),
            node,
        )?;
        Ok(self
            .bind(CoreType::Instant, Op::AddSeconds { instant, seconds }, node)?
            .0)
    }
}
