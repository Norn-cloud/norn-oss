//! Exact, closed wire decoding for [`ObservationEvent`].
//!
//! `#[serde(tag = "op")]` on a derived `Deserialize` buffers through Serde's
//! internal `Content` enum, which breaks `RawValue`-backed exact `Decimal`
//! decoding inside nested [`FactEvent`] payloads. Decode directly from the
//! object's `MapAccess` (matching [`FactEvent`]'s own wire decoder) while
//! preserving `deny_unknown_fields`, per-variant closed member sets, and
//! non-nullable field validation.

use norn_ir::provenance::InstanceProvenance;
use norn_ir::{DataQualityFinding, PropertyId, TransitionId};
use serde::{Deserialize, Serialize};

use super::ObservationSynthesis;
use crate::cell_host::FactKey;
use crate::constitution::ObservationTimeRoles;
use crate::decision_commit::FactEvent;

/// Provenance-bearing ledger facts from an observed snapshot.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "op",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ObservationEvent {
    /// Ordinary property observations (creation still uses initial states).
    ObservedFact {
        /// The resolved fact change.
        event: FactEvent,
        /// The source snapshot.
        provenance: InstanceProvenance,
        /// C2: phenomenon, result and knowledge times; omitted when absent.
        #[serde(skip_serializing_if = "Option::is_none")]
        time_roles: Option<ObservationTimeRoles>,
    },
    /// One step of the unique shortest declared path, with guards skipped.
    ObservedTransition {
        /// The object.
        key: FactKey,
        /// The lifecycle property.
        property: PropertyId,
        /// The declared transition identity.
        transition: norn_ir::TransitionId,
        /// The state it left.
        from: String,
        /// The state it entered.
        to: String,
        /// The snapshot reconciliation marker.
        synthesized: ObservationSynthesis,
        /// The same provenance and observed time on every synthesized step.
        provenance: InstanceProvenance,
        /// C2: phenomenon, result and knowledge times; omitted when absent.
        #[serde(skip_serializing_if = "Option::is_none")]
        time_roles: Option<ObservationTimeRoles>,
    },
    /// One source observation violated a declared constraint or built-in rule.
    /// The source snapshot is retained as lineage; external state is committed.
    DataQualityFinding {
        /// The typed, versioned finding.
        fact: DataQualityFinding,
    },
    /// The source deleted the object. Nothing is erased: either its
    /// lifecycle reached the mapping's `onDelete` terminal state through
    /// observed transitions (emitted before this event), or it was
    /// tombstoned ([`super::OBSERVED_TOMBSTONE_TYPE`]).
    ObservedDeleted {
        /// The object.
        key: FactKey,
        /// Whether a tombstone records the delete (no declared path to an
        /// `onDelete` state).
        tombstoned: bool,
        /// The source delete.
        provenance: InstanceProvenance,
        /// C2: phenomenon, result and knowledge times; omitted when absent.
        #[serde(skip_serializing_if = "Option::is_none")]
        time_roles: Option<ObservationTimeRoles>,
    },
    /// The source delete was consumed without applying it because a later
    /// source version had already landed or ordering could not be established.
    ObservedDeleteSuperseded {
        /// The object targeted by the delete.
        key: FactKey,
        /// The source delete.
        provenance: InstanceProvenance,
    },
    /// A tombstoned object was observed again under the same key: the
    /// tombstone is lifted.
    ObservedRecreated {
        /// The object.
        key: FactKey,
        /// The source record that recreated it.
        provenance: InstanceProvenance,
        /// C2: phenomenon, result and knowledge times; omitted when absent.
        #[serde(skip_serializing_if = "Option::is_none")]
        time_roles: Option<ObservationTimeRoles>,
    },
    /// A governed operator decision resolved a mapping dispute (#1549).
    /// Immutable conflict/identity evidence stays retained in the inbox.
    DisputeResolved {
        /// The resolved dispute's inbox observation id (`mapping-conflict:` or `mapping-identity:`).
        dispute_id: String,
        /// The operator's decision (`accept-first`, `accept-second-as-correction`, or `reject`).
        decision: String,
        /// The actor who authorized the resolution.
        actor: String,
        /// The operator-supplied reason recorded for audit.
        reason: String,
    },
}

#[derive(Clone, Copy)]
enum ObservationEventOp {
    ObservedFact,
    ObservedTransition,
    DataQualityFinding,
    ObservedDeleted,
    ObservedDeleteSuperseded,
    ObservedRecreated,
    DisputeResolved,
}

impl ObservationEventOp {
    const VARIANTS: &[&str] = &[
        "observed_fact",
        "observed_transition",
        "data_quality_finding",
        "observed_deleted",
        "observed_delete_superseded",
        "observed_recreated",
        "dispute_resolved",
    ];

    fn parse<E: serde::de::Error>(op: &str) -> Result<Self, E> {
        match op {
            "observed_fact" => Ok(Self::ObservedFact),
            "observed_transition" => Ok(Self::ObservedTransition),
            "data_quality_finding" => Ok(Self::DataQualityFinding),
            "observed_deleted" => Ok(Self::ObservedDeleted),
            "observed_delete_superseded" => Ok(Self::ObservedDeleteSuperseded),
            "observed_recreated" => Ok(Self::ObservedRecreated),
            "dispute_resolved" => Ok(Self::DisputeResolved),
            other => Err(E::unknown_variant(other, Self::VARIANTS)),
        }
    }

    const fn members(self) -> &'static [&'static str] {
        match self {
            Self::ObservedFact => &["event", "provenance", "timeRoles"],
            Self::ObservedTransition => &[
                "key",
                "property",
                "transition",
                "from",
                "to",
                "synthesized",
                "provenance",
                "timeRoles",
            ],
            Self::DataQualityFinding => &["fact"],
            Self::ObservedDeleted => &["key", "tombstoned", "provenance", "timeRoles"],
            Self::ObservedDeleteSuperseded => &["key", "provenance"],
            Self::ObservedRecreated => &["key", "provenance", "timeRoles"],
            Self::DisputeResolved => &["disputeId", "decision", "actor", "reason"],
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ObservationEventWire {
    op: String,
    #[serde(default, deserialize_with = "present_field")]
    event: Option<FactEvent>,
    #[serde(default, deserialize_with = "present_field")]
    provenance: Option<InstanceProvenance>,
    #[serde(default, deserialize_with = "present_field")]
    key: Option<FactKey>,
    #[serde(default, deserialize_with = "present_field")]
    property: Option<PropertyId>,
    #[serde(default, deserialize_with = "present_field")]
    transition: Option<TransitionId>,
    #[serde(default, deserialize_with = "present_field")]
    from: Option<String>,
    #[serde(default, deserialize_with = "present_field")]
    to: Option<String>,
    #[serde(default, deserialize_with = "present_field")]
    synthesized: Option<ObservationSynthesis>,
    #[serde(default, deserialize_with = "present_field")]
    fact: Option<DataQualityFinding>,
    #[serde(default, deserialize_with = "present_field")]
    tombstoned: Option<bool>,
    #[serde(default, deserialize_with = "present_field")]
    time_roles: Option<ObservationTimeRoles>,
    #[serde(default, deserialize_with = "present_field")]
    dispute_id: Option<String>,
    #[serde(default, deserialize_with = "present_field")]
    decision: Option<String>,
    #[serde(default, deserialize_with = "present_field")]
    actor: Option<String>,
    #[serde(default, deserialize_with = "present_field")]
    reason: Option<String>,
}

fn present_field<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

fn required_field<T, E: serde::de::Error>(value: Option<T>, name: &'static str) -> Result<T, E> {
    value.ok_or_else(|| E::missing_field(name))
}

impl ObservationEventWire {
    fn checked_op<E: serde::de::Error>(&self) -> Result<ObservationEventOp, E> {
        let op = ObservationEventOp::parse::<E>(&self.op)?;
        let allowed = op.members();
        let present = [
            ("event", self.event.is_some()),
            ("provenance", self.provenance.is_some()),
            ("key", self.key.is_some()),
            ("property", self.property.is_some()),
            ("transition", self.transition.is_some()),
            ("from", self.from.is_some()),
            ("to", self.to.is_some()),
            ("synthesized", self.synthesized.is_some()),
            ("fact", self.fact.is_some()),
            ("tombstoned", self.tombstoned.is_some()),
            ("timeRoles", self.time_roles.is_some()),
            ("disputeId", self.dispute_id.is_some()),
            ("decision", self.decision.is_some()),
            ("actor", self.actor.is_some()),
            ("reason", self.reason.is_some()),
        ];
        if let Some((name, _)) = present
            .into_iter()
            .find(|(name, is_present)| *is_present && !allowed.contains(name))
        {
            return Err(E::unknown_field(name, allowed));
        }
        Ok(op)
    }
}

struct ObservationEventVisitor;

impl<'de> serde::de::Visitor<'de> for ObservationEventVisitor {
    type Value = ObservationEventWire;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("an observation event object")
    }

    fn visit_map<M: serde::de::MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
        ObservationEventWire::deserialize(serde::de::value::MapAccessDeserializer::new(map))
    }
}

impl<'de> Deserialize<'de> for ObservationEvent {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = deserializer.deserialize_map(ObservationEventVisitor)?;
        Ok(match wire.checked_op::<D::Error>()? {
            ObservationEventOp::ObservedFact => Self::ObservedFact {
                event: required_field::<_, D::Error>(wire.event, "event")?,
                provenance: required_field::<_, D::Error>(wire.provenance, "provenance")?,
                time_roles: wire.time_roles,
            },
            ObservationEventOp::ObservedTransition => Self::ObservedTransition {
                key: required_field::<_, D::Error>(wire.key, "key")?,
                property: required_field::<_, D::Error>(wire.property, "property")?,
                transition: required_field::<_, D::Error>(wire.transition, "transition")?,
                from: required_field::<_, D::Error>(wire.from, "from")?,
                to: required_field::<_, D::Error>(wire.to, "to")?,
                synthesized: required_field::<_, D::Error>(wire.synthesized, "synthesized")?,
                provenance: required_field::<_, D::Error>(wire.provenance, "provenance")?,
                time_roles: wire.time_roles,
            },
            ObservationEventOp::DataQualityFinding => Self::DataQualityFinding {
                fact: required_field::<_, D::Error>(wire.fact, "fact")?,
            },
            ObservationEventOp::ObservedDeleted => Self::ObservedDeleted {
                key: required_field::<_, D::Error>(wire.key, "key")?,
                tombstoned: required_field::<_, D::Error>(wire.tombstoned, "tombstoned")?,
                provenance: required_field::<_, D::Error>(wire.provenance, "provenance")?,
                time_roles: wire.time_roles,
            },
            ObservationEventOp::ObservedDeleteSuperseded => Self::ObservedDeleteSuperseded {
                key: required_field::<_, D::Error>(wire.key, "key")?,
                provenance: required_field::<_, D::Error>(wire.provenance, "provenance")?,
            },
            ObservationEventOp::ObservedRecreated => Self::ObservedRecreated {
                key: required_field::<_, D::Error>(wire.key, "key")?,
                provenance: required_field::<_, D::Error>(wire.provenance, "provenance")?,
                time_roles: wire.time_roles,
            },
            ObservationEventOp::DisputeResolved => Self::DisputeResolved {
                dispute_id: required_field::<_, D::Error>(wire.dispute_id, "disputeId")?,
                decision: required_field::<_, D::Error>(wire.decision, "decision")?,
                actor: required_field::<_, D::Error>(wire.actor, "actor")?,
                reason: required_field::<_, D::Error>(wire.reason, "reason")?,
            },
        })
    }
}

/// The source delete of `key`, with no stated time roles (C2).
pub(super) fn observed_deleted(
    key: &FactKey,
    tombstoned: bool,
    provenance: &InstanceProvenance,
) -> ObservationEvent {
    ObservationEvent::ObservedDeleted {
        key: key.clone(),
        tombstoned,
        provenance: provenance.clone(),
        time_roles: None,
    }
}
