//! Default draws for host-supplied turn data.
//!
//! Weights favour the main world and the v1 envelope so most turns exercise
//! the domain, while forks, historical views, and tight caps appear often
//! enough to cover every kernel refusal in a modest case budget.

use hegel::TestCase;
use norn_kernel::{CommitId, Entropy, EnvelopeLimits, LogicalTime, Observations, World, WorldId};

use crate::draw;

/// Logical times in `[0, 1_000_000)` ms.
pub fn logical_time(tc: &TestCase) -> LogicalTime {
    LogicalTime::from_millis(draw::int(tc, 0_u64, 999_999))
}

/// Arbitrary 32-byte entropy.
pub fn entropy(tc: &TestCase) -> Entropy {
    let mut bytes = [0_u8; 32];
    for byte in &mut bytes {
        *byte = draw::any(tc);
    }
    Entropy::from_bytes(bytes)
}

/// Worlds: main (weight 6), fork (2), historical (1). Shrinks toward main.
pub fn world(tc: &TestCase) -> World {
    match draw::pick(tc, &[6, 2, 1]) {
        0 => World::Main,
        1 => World::Fork {
            id: WorldId(format!("fork-{}", draw::int(tc, 0_u8, 3))),
        },
        _ => World::Historical {
            commit: CommitId(format!("commit-{}", draw::int(tc, 0_u8, 3))),
        },
    }
}

/// Observations built from [`logical_time`], [`entropy`], and [`world`].
pub fn observations(tc: &TestCase) -> Observations {
    Observations {
        now: logical_time(tc),
        entropy: entropy(tc),
        world: world(tc),
    }
}

/// Envelope caps: [`EnvelopeLimits::V1`] (weight 4) or tight caps in `0..=2`
/// per kind (1), so every `EnvelopeExceeded` kind is reachable. Shrinks
/// toward `V1`.
pub fn limits(tc: &TestCase) -> EnvelopeLimits {
    if draw::pick(tc, &[4, 1]) == 0 {
        return EnvelopeLimits::V1;
    }
    EnvelopeLimits {
        max_events: draw::int(tc, 0, 2),
        max_commands: draw::int(tc, 0, 2),
        max_timers: draw::int(tc, 0, 2),
        ..EnvelopeLimits::V1
    }
}
