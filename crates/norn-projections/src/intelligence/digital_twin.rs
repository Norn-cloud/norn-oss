//! Deterministic FIFO discrete-event simulation of bounded fork workloads.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap},
};

use serde::{Deserialize, Serialize};

use super::{IntelligenceError, Receipt, Snapshot, identifier, invalid, receipt, sha256, unique};

/// The frozen fork identity and workload to simulate.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Workload {
    pub fork_world: String,
    pub fork_head_sha256: String,
    pub horizon_ms: u64,
    pub seed: u64,
    pub pools: BTreeMap<String, u16>,
    pub arrivals: Vec<Arrival>,
}

/// A simulated job requiring one server from a named resource pool.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Arrival {
    pub id: String,
    pub pool: String,
    pub at_ms: u64,
    pub service_ms: u32,
    pub additional_service_ms: u32,
    pub sla_ms: u64,
}

/// Horizon-clipped queue and service metrics. The utilization denominator is
/// the pool's server count times the simulation horizon.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct PoolMetrics {
    pub arrived: u64,
    pub completed: u64,
    pub queued_at_horizon: u64,
    pub in_service_at_horizon: u64,
    pub sla_met: u64,
    pub sla_breached: u64,
    pub sla_pending: u64,
    pub total_wait_ms: u64,
    pub busy_ms: u64,
    pub capacity_ms: u64,
}

struct Pool {
    available: BinaryHeap<Reverse<u64>>,
    metrics: PoolMetrics,
}

/// Replay arrivals in event-time order, breaking simultaneous-arrival ties by identity.
pub fn project(
    snapshot: &Snapshot,
    workload: &Workload,
) -> Result<Receipt<BTreeMap<String, PoolMetrics>>, IntelligenceError> {
    identifier(&workload.fork_world)?;
    sha256(&workload.fork_head_sha256)?;
    if workload.fork_world == "main" || workload.horizon_ms == 0 {
        return Err(invalid("simulation requires a fork and a positive horizon"));
    }
    let server_count = workload.pools.values().fold(0_u32, |count, capacity| {
        count.saturating_add(u32::from(*capacity))
    });
    if server_count > 4_096 || workload.arrivals.len() > 100_000 {
        return Err(invalid(
            "simulation workload exceeds resource or event limits",
        ));
    }
    let mut pools: BTreeMap<_, _> = workload
        .pools
        .iter()
        .map(|(id, &capacity)| Ok((id.as_str(), make_pool(id, capacity, workload.horizon_ms)?)))
        .collect::<Result<_, IntelligenceError>>()?;
    let mut arrivals: Vec<_> = workload
        .arrivals
        .iter()
        .filter(|arrival| arrival.at_ms < workload.horizon_ms)
        .collect();
    unique(arrivals.iter().map(|arrival| arrival.id.as_str()))?;
    arrivals.sort_unstable_by(|a, b| a.at_ms.cmp(&b.at_ms).then_with(|| a.id.cmp(&b.id)));

    let mut random = workload.seed;
    for arrival in &arrivals {
        let pool = pools
            .get_mut(arrival.pool.as_str())
            .ok_or_else(|| invalid("arrival requires an undeclared resource pool"))?;
        let jitter = next_random(&mut random)
            .checked_rem(u64::from(arrival.additional_service_ms).saturating_add(1))
            .ok_or(IntelligenceError::Arithmetic)?;
        pool.record(arrival, workload.horizon_ms, jitter)?;
    }
    receipt(
        b"norn.intelligence.digital_twin.v1\0",
        snapshot,
        &(
            &workload.fork_world,
            &workload.fork_head_sha256,
            workload.horizon_ms,
            workload.seed,
            &workload.pools,
            arrivals,
        ),
        pools
            .into_iter()
            .map(|(id, pool)| (id.to_owned(), pool.metrics))
            .collect(),
    )
}

fn make_pool(id: &str, capacity: u16, horizon: u64) -> Result<Pool, IntelligenceError> {
    identifier(id)?;
    if capacity == 0 {
        return Err(invalid("simulation pool must have positive capacity"));
    }
    Ok(Pool {
        available: BinaryHeap::from(vec![Reverse(0); usize::from(capacity)]),
        metrics: PoolMetrics {
            capacity_ms: horizon
                .checked_mul(u64::from(capacity))
                .ok_or(IntelligenceError::Arithmetic)?,
            ..PoolMetrics::default()
        },
    })
}

impl Pool {
    fn record(
        &mut self,
        arrival: &Arrival,
        horizon: u64,
        jitter: u64,
    ) -> Result<(), IntelligenceError> {
        if arrival.service_ms == 0 {
            return Err(invalid("simulated job must have positive service duration"));
        }
        let mut available = self
            .available
            .peek_mut()
            .ok_or(IntelligenceError::Arithmetic)?;
        let start = available.0.max(arrival.at_ms);
        let finish = start
            .checked_add(u64::from(arrival.service_ms).saturating_add(jitter))
            .ok_or(IntelligenceError::Arithmetic)?;
        *available = Reverse(finish);

        let metrics = &mut self.metrics;
        metrics.arrived = metrics.arrived.saturating_add(1);
        metrics.total_wait_ms = metrics
            .total_wait_ms
            .checked_add(start.min(horizon).saturating_sub(arrival.at_ms))
            .ok_or(IntelligenceError::Arithmetic)?;
        metrics.busy_ms = metrics
            .busy_ms
            .saturating_add(finish.min(horizon).saturating_sub(start.min(horizon)));
        if finish <= horizon {
            metrics.completed = metrics.completed.saturating_add(1);
        } else if start >= horizon {
            metrics.queued_at_horizon = metrics.queued_at_horizon.saturating_add(1);
        } else {
            metrics.in_service_at_horizon = metrics.in_service_at_horizon.saturating_add(1);
        }
        if finish <= horizon && finish.saturating_sub(arrival.at_ms) <= arrival.sla_ms {
            metrics.sla_met = metrics.sla_met.saturating_add(1);
        } else if horizon.saturating_sub(arrival.at_ms) >= arrival.sla_ms {
            metrics.sla_breached = metrics.sla_breached.saturating_add(1);
        } else {
            metrics.sla_pending = metrics.sla_pending.saturating_add(1);
        }
        Ok(())
    }
}

fn next_random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}
