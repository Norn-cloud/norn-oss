use super::laws::LawCandidate;
use super::markings::MarkingProposal;
use super::profiler::TableProfile;
use super::relations::LinkDraft;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(super) const STEWARD_FORMAT: &str = "norn-steward-ledger/1";
const PROPOSAL_HASH_DOMAIN: &[u8] = b"norn.steward.proposal.v1\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum StewardStatus {
    Pending,
    Current,
    Rejected,
    Overridden,
    Incompatible,
}

impl StewardStatus {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Current => "current",
            Self::Rejected => "rejected",
            Self::Overridden => "overridden",
            Self::Incompatible => "incompatible",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ProposalKind {
    Column,
    Link,
    Law,
    Marking,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PhysicalBinding {
    pub dataset: String,
    pub column: String,
    pub type_family: String,
    pub nullable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MachineOrigin {
    pub proposal_sha256: String,
    pub summary: String,
    pub confidence: String,
    pub bindings: Vec<PhysicalBinding>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StewardOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enforce: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_override: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StewardEntry {
    pub proposal_id: String,
    pub kind: ProposalKind,
    pub status: StewardStatus,
    pub proposal_sha256: String,
    pub bindings: Vec<PhysicalBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub override_spec: Option<StewardOverride>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incompatibility_reason: Option<String>,
    pub machine_origin: MachineOrigin,
}

impl StewardEntry {
    fn has_human_metadata(&self) -> bool {
        self.reviewer.is_some()
            || self.rationale.is_some()
            || self.description.is_some()
            || self.override_spec.is_some()
    }

    pub(super) fn effective_description(&self) -> Option<&str> {
        self.override_spec
            .as_ref()
            .and_then(|spec| spec.description.as_deref())
            .or(self.description.as_deref())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct StewardCounts {
    pub pending: usize,
    pub current: usize,
    pub rejected: usize,
    pub overridden: usize,
    pub incompatible: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StewardLedger {
    pub format: String,
    pub namespace: String,
    pub entries: BTreeMap<String, StewardEntry>,
}

impl StewardLedger {
    pub(super) fn from_json_str(text: &str) -> Result<Self, String> {
        let ledger: Self = serde_json::from_str(text)
            .map_err(|error| format!("invalid steward ledger: {error}"))?;
        if ledger.format != STEWARD_FORMAT {
            return Err(format!(
                "unsupported steward ledger format {:?}; expected {STEWARD_FORMAT:?}",
                ledger.format
            ));
        }
        Ok(ledger)
    }

    pub(super) fn to_canonical_json(&self) -> Result<String, String> {
        let mut json = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        json.push('\n');
        Ok(json)
    }

    pub(super) fn counts(&self) -> StewardCounts {
        let mut counts = StewardCounts::default();
        for entry in self.entries.values() {
            match entry.status {
                StewardStatus::Pending => counts.pending = counts.pending.saturating_add(1),
                StewardStatus::Current => counts.current = counts.current.saturating_add(1),
                StewardStatus::Rejected => counts.rejected = counts.rejected.saturating_add(1),
                StewardStatus::Overridden => {
                    counts.overridden = counts.overridden.saturating_add(1);
                }
                StewardStatus::Incompatible => {
                    counts.incompatible = counts.incompatible.saturating_add(1);
                }
            }
        }
        counts
    }

    pub(super) fn link_entry(&self, link: &LinkDraft) -> Option<&StewardEntry> {
        self.entries.get(&link_proposal_id(link))
    }

    pub(super) fn law_entry(&self, law: &LawCandidate) -> Option<&StewardEntry> {
        self.entries.get(&law_proposal_id(law))
    }

    pub(super) fn column_entry(&self, dataset: &str, column: &str) -> Option<&StewardEntry> {
        self.entries.get(&column_proposal_id(dataset, column))
    }

    fn entry_is_active(entry: &StewardEntry) -> bool {
        match entry.status {
            StewardStatus::Current => entry.incompatibility_reason.is_none(),
            StewardStatus::Overridden => {
                entry.incompatibility_reason.is_none()
                    && entry
                        .override_spec
                        .as_ref()
                        .and_then(|spec| spec.enforce)
                        .unwrap_or(true)
            }
            StewardStatus::Pending | StewardStatus::Rejected | StewardStatus::Incompatible => false,
        }
    }

    pub(super) fn link_is_active(&self, link: &LinkDraft) -> bool {
        self.link_entry(link).is_some_and(Self::entry_is_active)
    }

    pub(super) fn law_is_active(&self, law: &LawCandidate) -> bool {
        self.law_entry(law).is_some_and(Self::entry_is_active)
    }

    pub(super) fn law_invariant<'a>(&'a self, law: &'a LawCandidate) -> &'a str {
        if let Some(entry) = self.law_entry(law)
            && entry.status == StewardStatus::Overridden
            && entry.incompatibility_reason.is_none()
            && let Some(expr) = entry
                .override_spec
                .as_ref()
                .and_then(|spec| spec.expression.as_deref())
                .filter(|expr| !expr.trim().is_empty())
        {
            return expr;
        }
        &law.invariant
    }
}

pub(super) fn column_proposal_id(dataset: &str, column: &str) -> String {
    format!("column:{dataset}.{column}")
}

pub(super) fn link_proposal_id(link: &LinkDraft) -> String {
    format!(
        "link:{}.{}->{}.{}",
        link.dataset, link.column, link.target, link.target_column
    )
}

pub(super) fn law_proposal_id(law: &LawCandidate) -> String {
    format!("law:{}.{}", law.dataset, law.id)
}

pub(super) fn marking_proposal_id(marking: &MarkingProposal) -> String {
    format!("marking:{}.{}", marking.dataset, marking.column)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProposalDigestInput<'a> {
    proposal_id: &'a str,
    kind: ProposalKind,
    summary: &'a str,
    confidence: &'a str,
    bindings: &'a [PhysicalBinding],
}

fn compute_proposal_sha256(
    proposal_id: &str,
    kind: ProposalKind,
    summary: &str,
    confidence: &str,
    bindings: &[PhysicalBinding],
) -> Result<String, String> {
    let payload = ProposalDigestInput {
        proposal_id,
        kind,
        summary,
        confidence,
        bindings,
    };
    let encoded = serde_json::to_string(&payload).map_err(|error| error.to_string())?;
    let mut bytes = Vec::with_capacity(PROPOSAL_HASH_DOMAIN.len().saturating_add(encoded.len()));
    bytes.extend_from_slice(PROPOSAL_HASH_DOMAIN);
    bytes.extend_from_slice(encoded.as_bytes());
    Ok(norn_api::uploads::sha256_hex(&bytes))
}

struct FreshProposal {
    proposal_id: String,
    kind: ProposalKind,
    summary: String,
    confidence: String,
    bindings: Vec<PhysicalBinding>,
    proposal_sha256: String,
}

fn binding_for(tables: &[TableProfile], dataset: &str, column: &str) -> Option<PhysicalBinding> {
    let table = tables.iter().find(|t| t.dataset == dataset)?;
    let col = table.columns.iter().find(|c| c.name == column)?;
    Some(PhysicalBinding {
        dataset: dataset.to_owned(),
        column: column.to_owned(),
        type_family: col.kind.as_str().to_owned(),
        nullable: col.nullable(),
    })
}

fn push_fresh(
    fresh: &mut BTreeMap<String, FreshProposal>,
    proposal_id: String,
    kind: ProposalKind,
    summary: String,
    confidence: &str,
    bindings: Vec<PhysicalBinding>,
) -> Result<(), String> {
    let proposal_sha256 =
        compute_proposal_sha256(&proposal_id, kind, &summary, confidence, &bindings)?;
    fresh.insert(
        proposal_id.clone(),
        FreshProposal {
            proposal_id,
            kind,
            summary,
            confidence: confidence.to_owned(),
            bindings,
            proposal_sha256,
        },
    );
    Ok(())
}

fn collect_column_proposals(
    tables: &[TableProfile],
    fresh: &mut BTreeMap<String, FreshProposal>,
) -> Result<(), String> {
    for table in tables {
        for col in &table.columns {
            let proposal_id = column_proposal_id(&table.dataset, &col.name);
            let bindings = vec![PhysicalBinding {
                dataset: table.dataset.clone(),
                column: col.name.clone(),
                type_family: col.kind.as_str().to_owned(),
                nullable: col.nullable(),
            }];
            let summary = format!(
                "{}.{} : {} (nullable={})",
                table.dataset,
                col.name,
                col.kind.as_str(),
                col.nullable()
            );
            let confidence = if col.type_outlier_rows == 0
                && !col.ambiguous_date_format
                && !col.mixed_date_formats
            {
                "high"
            } else {
                "medium"
            };
            push_fresh(
                fresh,
                proposal_id,
                ProposalKind::Column,
                summary,
                confidence,
                bindings,
            )?;
        }
    }
    Ok(())
}

fn collect_link_proposals(
    tables: &[TableProfile],
    links: &[LinkDraft],
    fresh: &mut BTreeMap<String, FreshProposal>,
) -> Result<(), String> {
    for link in links {
        let proposal_id = link_proposal_id(link);
        let mut bindings = Vec::new();
        for col in &link.columns {
            if let Some(binding) = binding_for(tables, &link.dataset, col) {
                bindings.push(binding);
            }
        }
        for col in &link.target_columns {
            if let Some(binding) = binding_for(tables, &link.target, col) {
                bindings.push(binding);
            }
        }
        bindings.sort();
        bindings.dedup();
        let summary = format!(
            "{}.{} -> {}.{} ({}, {})",
            link.dataset,
            link.column,
            link.target,
            link.target_column,
            link.cardinality,
            link.evidence.method
        );
        push_fresh(
            fresh,
            proposal_id,
            ProposalKind::Link,
            summary,
            link.confidence,
            bindings,
        )?;
    }
    Ok(())
}

fn collect_law_proposals(
    tables: &[TableProfile],
    laws: &[LawCandidate],
    fresh: &mut BTreeMap<String, FreshProposal>,
) -> Result<(), String> {
    for law in laws {
        let proposal_id = law_proposal_id(law);
        let mut bindings: Vec<PhysicalBinding> = law
            .bound_columns
            .iter()
            .filter_map(|col| binding_for(tables, &law.dataset, col))
            .collect();
        bindings.sort();
        bindings.dedup();
        let summary = format!("{} : {}", law.kind, law.expression);
        push_fresh(
            fresh,
            proposal_id,
            ProposalKind::Law,
            summary,
            law.confidence,
            bindings,
        )?;
    }
    Ok(())
}

fn collect_marking_proposals(
    tables: &[TableProfile],
    markings: &[MarkingProposal],
    fresh: &mut BTreeMap<String, FreshProposal>,
) -> Result<(), String> {
    for marking in markings {
        let proposal_id = marking_proposal_id(marking);
        let bindings: Vec<PhysicalBinding> = binding_for(tables, &marking.dataset, &marking.column)
            .into_iter()
            .collect();
        let summary = format!(
            "{}.{} marked {} ({})",
            marking.dataset, marking.column, marking.marking, marking.detector
        );
        push_fresh(
            fresh,
            proposal_id,
            ProposalKind::Marking,
            summary,
            "medium",
            bindings,
        )?;
    }
    Ok(())
}

fn collect_fresh_proposals(
    tables: &[TableProfile],
    links: &[LinkDraft],
    laws: &[LawCandidate],
    markings: &[MarkingProposal],
) -> Result<BTreeMap<String, FreshProposal>, String> {
    let mut fresh = BTreeMap::new();
    collect_column_proposals(tables, &mut fresh)?;
    collect_link_proposals(tables, links, &mut fresh)?;
    collect_law_proposals(tables, laws, &mut fresh)?;
    collect_marking_proposals(tables, markings, &mut fresh)?;
    Ok(fresh)
}

fn detect_binding_drift(
    bindings: &[PhysicalBinding],
    live_columns: &BTreeMap<(&str, &str), (&'static str, bool)>,
) -> Option<String> {
    for binding in bindings {
        match live_columns.get(&(binding.dataset.as_str(), binding.column.as_str())) {
            None => {
                return Some(format!(
                    "upstream column {}.{} was dropped",
                    binding.dataset, binding.column
                ));
            }
            Some((live_type, _)) if *live_type != binding.type_family => {
                return Some(format!(
                    "upstream column {}.{} retyped from {} to {live_type}",
                    binding.dataset, binding.column, binding.type_family
                ));
            }
            Some(_) => {}
        }
    }
    None
}

fn reconcile_existing(
    mut entry: StewardEntry,
    fresh: Option<&FreshProposal>,
    live_columns: &BTreeMap<(&str, &str), (&'static str, bool)>,
) -> Option<StewardEntry> {
    let drift = detect_binding_drift(&entry.bindings, live_columns);
    match entry.status {
        StewardStatus::Current => {
            if let Some(reason) = drift {
                entry.status = StewardStatus::Incompatible;
                entry.incompatibility_reason = Some(reason);
            } else if let Some(current) = fresh {
                if current.proposal_sha256 == entry.proposal_sha256 {
                    entry.incompatibility_reason = None;
                } else {
                    entry.status = StewardStatus::Incompatible;
                    entry.incompatibility_reason = Some(format!(
                        "proposal digest drifted from {} to {}",
                        entry.proposal_sha256, current.proposal_sha256
                    ));
                }
            } else {
                entry.status = StewardStatus::Incompatible;
                entry.incompatibility_reason =
                    Some("proposal is no longer supported by re-introspection".to_owned());
            }
            Some(entry)
        }
        StewardStatus::Overridden => {
            entry.incompatibility_reason = drift;
            Some(entry)
        }
        StewardStatus::Rejected => Some(entry),
        StewardStatus::Incompatible => {
            if let Some(reason) = drift {
                entry.incompatibility_reason = Some(reason);
            }
            Some(entry)
        }
        StewardStatus::Pending => {
            if let Some(current) = fresh {
                entry.proposal_sha256.clone_from(&current.proposal_sha256);
                entry.bindings.clone_from(&current.bindings);
                entry.incompatibility_reason = None;
                Some(entry)
            } else if entry.has_human_metadata() {
                entry.status = StewardStatus::Incompatible;
                entry.incompatibility_reason = drift.or_else(|| {
                    Some("proposal is no longer supported by re-introspection".to_owned())
                });
                Some(entry)
            } else {
                None
            }
        }
    }
}

pub(super) fn reconcile(
    namespace: &str,
    existing: Option<StewardLedger>,
    tables: &[TableProfile],
    links: &[LinkDraft],
    laws: &[LawCandidate],
    markings: &[MarkingProposal],
) -> Result<StewardLedger, String> {
    if let Some(ledger) = &existing {
        if ledger.format != STEWARD_FORMAT {
            return Err(format!(
                "unsupported steward ledger format {:?}; expected {STEWARD_FORMAT:?}",
                ledger.format
            ));
        }
        if !ledger.namespace.is_empty() && ledger.namespace != namespace {
            return Err(format!(
                "steward ledger namespace {:?} does not match {namespace:?}",
                ledger.namespace
            ));
        }
    }

    let live_columns: BTreeMap<(&str, &str), (&'static str, bool)> = tables
        .iter()
        .flat_map(|table| {
            table.columns.iter().map(move |col| {
                (
                    (table.dataset.as_str(), col.name.as_str()),
                    (col.kind.as_str(), col.nullable()),
                )
            })
        })
        .collect();

    let fresh = collect_fresh_proposals(tables, links, laws, markings)?;
    let mut entries = BTreeMap::new();

    if let Some(previous) = existing {
        for (proposal_id, entry) in previous.entries {
            if let Some(updated) = reconcile_existing(entry, fresh.get(&proposal_id), &live_columns)
            {
                entries.insert(proposal_id, updated);
            }
        }
    }

    for (proposal_id, proposal) in fresh {
        entries.entry(proposal_id).or_insert_with(|| StewardEntry {
            proposal_id: proposal.proposal_id,
            kind: proposal.kind,
            status: StewardStatus::Pending,
            proposal_sha256: proposal.proposal_sha256.clone(),
            bindings: proposal.bindings.clone(),
            reviewer: None,
            rationale: None,
            description: None,
            override_spec: None,
            incompatibility_reason: None,
            machine_origin: MachineOrigin {
                proposal_sha256: proposal.proposal_sha256,
                summary: proposal.summary,
                confidence: proposal.confidence,
                bindings: proposal.bindings,
            },
        });
    }

    Ok(StewardLedger {
        format: STEWARD_FORMAT.to_owned(),
        namespace: namespace.to_owned(),
        entries,
    })
}
