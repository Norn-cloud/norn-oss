use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use super::super::VoprRng;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) enum Cut {
    None,
    Conflict,
    LostReply,
    Io(u32),
    Crash(u32),
    BeforeCommit,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) enum Op {
    Transfer(i16, Cut),
    Advance(i16),
    Schedule(u8, u16),
    Cancel(u8),
    Fire,
    Inject(u8, u16),
    Consume(u8),
    Publish(u8),
    Reopen,
}

impl Op {
    pub(super) const fn kind(self) -> &'static str {
        match self {
            Self::Transfer(_, cut) => match cut {
                Cut::None => "transfer",
                Cut::Conflict => "conflict",
                Cut::LostReply => "lost reply",
                Cut::Io(_) => "io",
                Cut::Crash(_) => "crash",
                Cut::BeforeCommit => "before commit",
            },
            Self::Advance(_) => "advance",
            Self::Schedule(..) => "schedule",
            Self::Cancel(_) => "cancel",
            Self::Fire => "fire",
            Self::Inject(..) => "inject",
            Self::Consume(_) => "consume",
            Self::Publish(_) => "publish",
            Self::Reopen => "reopen",
        }
    }

    pub(super) fn decode([tag, slot, lo, hi]: [u8; 4]) -> Self {
        let amount = i16::from_le_bytes([lo, hi]);
        let value = u16::from_le_bytes([lo, hi]);
        let id = (slot & 7).saturating_add(2);
        match tag & 31 {
            0 => Self::Transfer(amount, Cut::Crash(u32::from(slot & 31))),
            1 => Self::Transfer(amount, Cut::Io(u32::from(slot & 31))),
            2 => Self::Transfer(amount, Cut::BeforeCommit),
            3 => Self::Transfer(amount, Cut::LostReply),
            4 | 5 => Self::Transfer(amount, Cut::Conflict),
            6..=11 => Self::Transfer(amount, Cut::None),
            12..=15 => Self::Advance(amount),
            16..=18 => Self::Schedule(id, value),
            19 | 20 => Self::Cancel(id),
            21 | 22 => Self::Fire,
            23..=25 => Self::Inject(id, value),
            26..=28 => Self::Consume(id),
            29 | 30 => Self::Publish(id),
            _ => Self::Reopen,
        }
    }
}

const INDEX_BITS: u32 = 11;
const DRAW_BITS: u32 = 9;
const STREAM_BITS: u32 = 2;
const PLAN_BITS: u32 = DRAW_BITS + STREAM_BITS;
const LAST_SALT: u64 = u64::MAX >> (INDEX_BITS + PLAN_BITS);

#[derive(Clone, Copy)]
enum Stream {
    Length,
    Setup,
    Operation,
    Order,
}

impl Stream {
    fn draw(self, seed: u64, index: usize) -> VoprRng {
        let domain: u64 = match self {
            Self::Length => 0,
            Self::Setup => 1,
            Self::Operation => 2,
            Self::Order => 3,
        };
        let draw = u64::try_from(index).unwrap_or(u64::MAX);
        assert!(draw < 1 << DRAW_BITS && seed <= u64::MAX >> PLAN_BITS);
        VoprRng((seed << PLAN_BITS) | (domain << DRAW_BITS) | draw)
    }
}

fn campaign_seed(campaign: u64, index: u64) -> u64 {
    assert!(index < 1 << INDEX_BITS);
    let salt = if index < 64 {
        0
    } else {
        (VoprRng(campaign).next_u64() & LAST_SALT).max(1)
    };
    let swap = ((index >> 2) ^ (index >> 6)) & 1;
    (salt << INDEX_BITS) | (index ^ swap)
}

#[test]
fn campaign_streams_have_disjoint_counter_ranges() {
    for campaign in [0, 1, 7_957_704_884_121_269_101, u64::MAX] {
        let mut blocks = std::collections::BTreeSet::new();
        for index in 0..2_000 {
            let seed = campaign_seed(campaign, index);
            assert_eq!(
                seed == campaign_seed(campaign.wrapping_add(1), index),
                index < 64
            );
            for channel in [
                Stream::Length,
                Stream::Setup,
                Stream::Operation,
                Stream::Order,
            ] {
                let first = channel.draw(seed, 0).0;
                let last = channel.draw(seed, 511).0;
                assert_eq!(first & 511, 0);
                assert_eq!(last, first | 511);
                assert!(blocks.insert(first));
            }
        }
        assert_eq!(blocks.len(), 8_000);
    }
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Trace {
    pub(super) seed: u64,
    pub(super) full: bool,
    pub(super) steps: Vec<Op>,
    pub(super) require_paths: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) expected_statement: Option<u32>,
}

impl Trace {
    pub(super) fn campaign(campaign: u64, index: u64) -> Self {
        let seed = campaign_seed(campaign, index);
        let extra = if index & 63 < 4 {
            360
        } else {
            64_usize.saturating_add(
                usize::try_from(Stream::Length.draw(seed, 0).pick(64)).unwrap_or_default(),
            )
        };
        Self::seeded(seed, extra, true)
    }

    pub(super) fn seeded(seed: u64, extra: usize, full: bool) -> Self {
        use Op::{Advance, Cancel, Consume, Fire, Inject, Publish, Reopen, Schedule, Transfer};
        let [low, high, time, crash, next_low, next_high, io, amount] =
            Stream::Setup.draw(seed, 0).next_u64().to_le_bytes();
        let delta = i16::from_le_bytes([low, high]);
        let skew = i16::from(time).saturating_add(1);
        let mut lanes = [
            VecDeque::from([
                Transfer(delta, Cut::Crash(u32::from(crash & 7))),
                Transfer(delta.saturating_neg(), Cut::None),
                Transfer(delta, Cut::LostReply),
                Transfer(
                    i16::from_le_bytes([next_low, next_high]),
                    Cut::Io(u32::from(io & 7)),
                ),
                Transfer(delta, Cut::Conflict),
                Transfer(i16::from(amount), Cut::BeforeCommit),
            ]),
            VecDeque::from([
                Inject(0, u16::from(low)),
                Inject(1, u16::from(high)),
                Consume(1),
                Inject(1, u16::from(time)),
                Consume(1),
                Consume(0),
            ]),
            VecDeque::from([
                Schedule(0, 0),
                Schedule(1, 0),
                Schedule(1, 0),
                Fire,
                Schedule(0, u16::from(next_high)),
                Cancel(0),
                Fire,
            ]),
            VecDeque::from([
                Advance(skew),
                Publish(0),
                Advance(skew.saturating_neg()),
                Reopen,
                Publish(0),
            ]),
            (0..extra)
                .map(|index| {
                    let [tag, id, lo, hi, ..] =
                        Stream::Operation.draw(seed, index).next_u64().to_le_bytes();
                    Op::decode([tag, id, lo, hi])
                })
                .collect(),
        ];
        let length: usize = lanes.iter().map(VecDeque::len).sum();
        let mut steps = Vec::with_capacity(length);
        for remaining in (1..=length).rev() {
            let draw = Stream::Order
                .draw(seed, steps.len())
                .pick(u32::try_from(remaining).unwrap_or(u32::MAX));
            let mut slot = usize::try_from(draw).unwrap_or_default();
            for lane in &mut lanes {
                if slot < lane.len() {
                    steps.extend(lane.pop_front());
                    break;
                }
                slot = slot.saturating_sub(lane.len());
            }
        }
        assert_eq!(steps.len(), length);
        Self {
            seed,
            full,
            steps,
            require_paths: true,
            expected_statement: None,
        }
    }
}
