//! Full-population checks over governed Action, approval and Commitment evidence.

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
};

use serde::{Deserialize, Serialize};

use super::{
    IntelligenceError, ObjectRef, Receipt, Snapshot, identifier, invalid, receipt, sha256, unique,
};

/// Action classifications from the governing policy.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub enum EventKind {
    Action {
        approval_event_id: Option<String>,
        /// The specific Commitment discharged by a compliant execution.
        commitment_id: Option<String>,
    },
    Approval {
        approved_action: String,
    },
}

/// One verified ledger event. Sequence breaks same-millisecond ordering ties.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Event {
    pub id: String,
    pub sequence: u64,
    pub timestamp_ms: i64,
    pub object: ObjectRef,
    pub actor: String,
    pub action: String,
    pub kind: EventKind,
    pub receipt_sha256: String,
}

/// A Commitment to complete the named Action on the Object by a deadline.
/// Completion requires a compliant Action naming this Commitment.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Deadline {
    pub commitment_id: String,
    pub object: ObjectRef,
    pub action: String,
    pub opened_ms: i64,
    pub due_ms: i64,
}

/// Admitted policy for checks over the supplied population.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Policy {
    pub id: String,
    /// Unordered pairs of incompatible action identities.
    pub segregation_of_duties: BTreeSet<(String, String)>,
    /// Privileged Action → governed approval Action.
    pub privileged_actions: BTreeMap<String, String>,
}

/// Violation with the specific governed evidence needed to investigate it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum Finding {
    SegregationOfDuties {
        object: ObjectRef,
        actor: String,
        first_event: String,
        second_event: String,
    },
    UnapprovedAction {
        object: ObjectRef,
        event_id: String,
        approval_event_id: Option<String>,
    },
    DeadlineBreach {
        object: ObjectRef,
        commitment_id: String,
        due_ms: i64,
        completion_event_id: Option<String>,
    },
}

/// Population counts and findings for the declared policy and cutoff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Audit {
    pub checked_events: usize,
    pub checked_deadlines: usize,
    pub findings: Vec<Finding>,
}

type EventIndex<'a> = BTreeMap<(&'a str, &'a ObjectRef, &'a str), Vec<&'a Event>>;

/// Check every supplied event as of the cutoff. Approval requires a separate
/// actor, the identical Object and Action, and a prior unused approval event.
pub fn project(
    snapshot: &Snapshot,
    policy: &Policy,
    events: &[Event],
    deadlines: &[Deadline],
    cutoff_ms: i64,
) -> Result<Receipt<Audit>, IntelligenceError> {
    identifier(&policy.id)?;
    let incompatible = normalize_policy(policy)?;
    let mut ordered: Vec<_> = events.iter().collect();
    ordered.sort_by_key(|event| event.sequence);
    unique(ordered.iter().map(|event| event.id.as_str()))?;
    let mut deadlines: Vec<_> = deadlines.iter().collect();
    deadlines.sort_by_key(|item| &item.commitment_id);
    unique(deadlines.iter().map(|item| item.commitment_id.as_str()))?;

    let mut findings = Vec::new();
    let mut first_actions = BTreeMap::new();
    let mut approvals = BTreeMap::new();
    let mut used = BTreeSet::new();
    let mut actions = EventIndex::new();
    let mut previous: Option<&Event> = None;
    for &event in &ordered {
        if event.sequence > snapshot.sequence
            || event.timestamp_ms > cutoff_ms
            || previous.is_some_and(|prior| {
                prior.sequence == event.sequence || prior.timestamp_ms > event.timestamp_ms
            })
        {
            return Err(invalid(
                "ledger sequence or timestamp outside audit ordering",
            ));
        }
        previous = Some(event);
        event.object.validate()?;
        identifier(&event.actor)?;
        identifier(&event.action)?;
        sha256(&event.receipt_sha256)?;

        let segregated = audit_segregation(event, &incompatible, &mut first_actions, &mut findings);

        match &event.kind {
            EventKind::Approval { approved_action } => {
                identifier(approved_action)?;
                if policy.privileged_actions.get(approved_action) != Some(&event.action) {
                    return Err(invalid(format!(
                        "unrecognized approval action at {}",
                        event.id
                    )));
                }
                if segregated {
                    approvals.insert(event.id.as_str(), (event, approved_action));
                }
            }
            EventKind::Action {
                approval_event_id,
                commitment_id,
            } => {
                if let Some(id) = commitment_id {
                    identifier(id)?;
                }
                if let Some(required) = policy.privileged_actions.get(&event.action)
                    && !grants_approval(
                        event,
                        required,
                        approval_event_id.as_deref(),
                        &approvals,
                        &mut used,
                    )
                {
                    findings.push(Finding::UnapprovedAction {
                        object: event.object.clone(),
                        event_id: event.id.clone(),
                        approval_event_id: approval_event_id.clone(),
                    });
                    continue;
                }
                if segregated && let Some(id) = commitment_id {
                    actions
                        .entry((id.as_str(), &event.object, event.action.as_str()))
                        .or_default()
                        .push(event);
                }
            }
        }
    }

    for &deadline in &deadlines {
        audit_deadline(deadline, cutoff_ms, &actions, &mut findings)?;
    }
    let evidence = Audit {
        checked_events: ordered.len(),
        checked_deadlines: deadlines.len(),
        findings,
    };
    receipt(
        b"norn.intelligence.compliance.v1\0",
        snapshot,
        &(
            &policy.id,
            incompatible,
            &policy.privileged_actions,
            ordered,
            deadlines,
            cutoff_ms,
        ),
        evidence,
    )
}

type Approvals<'a> = BTreeMap<&'a str, (&'a Event, &'a String)>;

fn grants_approval<'a>(
    event: &Event,
    required: &str,
    approval_id: Option<&'a str>,
    approvals: &Approvals<'_>,
    used: &mut BTreeSet<&'a str>,
) -> bool {
    approval_id.is_some_and(|id| {
        approvals.get(id).is_some_and(|(approval, target)| {
            approval.object == event.object
                && approval.actor != event.actor
                && approval.action == required
                && **target == event.action
                && used.insert(id)
        })
    })
}

type ActorActions<'a> = BTreeMap<(&'a ObjectRef, &'a str, &'a str), &'a Event>;

fn audit_segregation<'a>(
    event: &'a Event,
    incompatible: &BTreeMap<&str, BTreeSet<&'a str>>,
    first_actions: &mut ActorActions<'a>,
    findings: &mut Vec<Finding>,
) -> bool {
    let mut compliant = true;
    for &peer in incompatible
        .get(event.action.as_str())
        .into_iter()
        .flatten()
    {
        if let Some(&first) = first_actions.get(&(&event.object, event.actor.as_str(), peer)) {
            compliant = false;
            findings.push(Finding::SegregationOfDuties {
                object: event.object.clone(),
                actor: event.actor.clone(),
                first_event: first.id.clone(),
                second_event: event.id.clone(),
            });
        }
    }
    first_actions
        .entry((&event.object, event.actor.as_str(), event.action.as_str()))
        .or_insert(event);
    compliant
}

fn normalize_policy(policy: &Policy) -> Result<BTreeMap<&str, BTreeSet<&str>>, IntelligenceError> {
    let mut incompatible = BTreeMap::<_, BTreeSet<_>>::new();
    for (a, b) in &policy.segregation_of_duties {
        identifier(a)?;
        identifier(b)?;
        if a == b {
            return Err(invalid("segregation of duties requires distinct actions"));
        }
        incompatible
            .entry(a.as_str())
            .or_default()
            .insert(b.as_str());
        incompatible
            .entry(b.as_str())
            .or_default()
            .insert(a.as_str());
    }
    for (action, approval) in &policy.privileged_actions {
        identifier(action)?;
        identifier(approval)?;
        if policy.privileged_actions.contains_key(approval) {
            return Err(invalid(
                "an approval action cannot itself require approval in this audit",
            ));
        }
    }
    Ok(incompatible)
}

fn audit_deadline(
    deadline: &Deadline,
    cutoff_ms: i64,
    actions: &EventIndex<'_>,
    findings: &mut Vec<Finding>,
) -> Result<(), IntelligenceError> {
    deadline.object.validate()?;
    identifier(&deadline.action)?;
    if deadline.opened_ms > deadline.due_ms || deadline.opened_ms > cutoff_ms {
        return Err(invalid("invalid Commitment deadline or opening time"));
    }
    let completion = actions
        .get(&(
            deadline.commitment_id.as_str(),
            &deadline.object,
            deadline.action.as_str(),
        ))
        .and_then(|events| {
            let index = events.partition_point(|event| event.timestamp_ms < deadline.opened_ms);
            events.get(index)
        });
    let missed = match deadline.due_ms.cmp(&cutoff_ms) {
        Ordering::Less => completion.is_none_or(|event| event.timestamp_ms > deadline.due_ms),
        Ordering::Equal | Ordering::Greater => false,
    };
    if missed {
        findings.push(Finding::DeadlineBreach {
            object: deadline.object.clone(),
            commitment_id: deadline.commitment_id.clone(),
            due_ms: deadline.due_ms,
            completion_event_id: completion.map(|event| event.id.clone()),
        });
    }
    Ok(())
}
