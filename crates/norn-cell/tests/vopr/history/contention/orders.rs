use serde::{Deserialize, Serialize};

use super::super::super::VoprRng;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Payment {
    pub(super) debit: u8,
    pub(super) credit: u8,
    pub(super) pin: Option<u8>,
    pub(super) amount: u16,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) enum Step {
    Send(Payment),
    Hold(Payment),
    Deliver(usize),
    Retry(usize),
}

impl Step {
    pub(super) const fn kind(self) -> &'static str {
        match self {
            Self::Send(_) => "send",
            Self::Hold(_) => "hold",
            Self::Deliver(_) => "deliver",
            Self::Retry(_) => "retry",
        }
    }

    pub(super) fn shape(self) -> u8 {
        match self {
            Self::Send(p) => u8::from(p.pin.is_some()),
            Self::Hold(p) => 2 | u8::from(p.pin.is_some()),
            Self::Deliver(0) => 4,
            Self::Deliver(_) => 5,
            Self::Retry(_) => 6,
        }
    }
}

pub(super) fn schedule(campaign: u64, index: u32) -> (u64, Vec<Step>) {
    assert!(index < 1 << 24);
    let salt = VoprRng(campaign ^ 0x7261_6365).next_u64() & 0xffff_ffff_0000_0000;
    let seed = salt | (u64::from(index) << 8);
    let length = if index & 31 == (index >> 5) & 3 {
        256
    } else {
        64
    };
    let mut pending = 0_usize;
    let mut attempts = 0_usize;
    let mut steps = Vec::with_capacity(length);
    for remaining in (1..=length).rev() {
        let draw = seed | u64::try_from(steps.len()).unwrap_or(u64::MAX);
        let [tag, a, b, c, lo, hi, first, last] = VoprRng(draw).next_u64().to_le_bytes();
        let choice = usize::from(u16::from_le_bytes([first, last]));
        let debit = a & 3;
        let credit = debit.wrapping_add(1).wrapping_add(b % 3) & 3;
        let pin = (c & 1 == 1).then(|| {
            let other = debit.wrapping_add(1).wrapping_add((c >> 1) & 1) & 3;
            if other == credit {
                debit.wrapping_add(3) & 3
            } else {
                other
            }
        });
        let payment = Payment {
            debit,
            credit,
            pin,
            amount: u16::from_le_bytes([lo, hi]).max(1),
        };
        let step = if remaining == pending || (pending > 0 && tag < 64) {
            let slot = choice.checked_rem(pending).unwrap_or_default();
            pending = pending.saturating_sub(1);
            Step::Deliver(slot)
        } else if attempts > 0 && (64..96).contains(&tag) {
            Step::Retry(choice.checked_rem(attempts).unwrap_or_default())
        } else if (96..168).contains(&tag) && remaining > pending.saturating_add(1) {
            pending = pending.saturating_add(1);
            Step::Hold(payment)
        } else {
            Step::Send(payment)
        };
        if !matches!(step, Step::Hold(_)) {
            attempts = attempts.saturating_add(1);
        }
        steps.push(step);
    }
    assert_eq!(pending, 0);
    (seed, steps)
}
