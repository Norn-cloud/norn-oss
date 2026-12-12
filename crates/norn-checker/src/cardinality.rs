//! Object cardinality inference and the declarative seed/apply check.
//!
//! Every object type gets one operational tier from the L1 anchoring and IR it
//! already declares, with no new authoring field: a
//! [`CardinalityClass::Transactional`] type has an occurrence anchor
//! ([`TRANSACTIONAL_ANCHORS`]), an accounting leg that `Ledger.post` appends,
//! or a quantity-effect writer; a [`CardinalityClass::Master`] type has a
//! directory anchor ([`MASTER_ANCHORS`]); every other type is
//! [`CardinalityClass::Config`] ([`CONFIG_ANCHORS`], or unanchored).
//!
//! Precedence is `Transactional` over `Master` over `Config`; the [`CardinalityReason`] names
//! the deciding anchor, leg, action or key. A naming series marks a type transactional only when
//! no tier anchor classifies it, because directory types often number their keys too.
//! [`check_seed_cardinality`] checks seed and apply sources, and config writers, against the
//! tiers. Both passes are pure and not part of v1 admission.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

mod values;
pub use values::{SeedValues, check_seed_values};

use norn_ir::{
    ActionRoot, ArtifactEnvelope, ArtifactPayload, EntityRoot, InterfaceDef, ObjectTypeDef,
    WriteChange,
};
use serde_json::{Value, json};

use crate::anchoring::payload_json;
use crate::entity_artifacts::{Decoded, decode_v2};
use crate::{
    Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, RemediationHint, Span,
};

/// Format tag of [`CardinalityReport::to_json_value`].
pub const CARDINALITY_FORMAT: &str = "norn-checker/cardinality@1";

/// Stable `cardinality.*` (T3) diagnostic codes.
pub mod codes {
    /// A declarative seed or apply source declares instances of a transactional type.
    pub const SEED_TRANSACTIONAL_FORBIDDEN: &str = "cardinality.seed.transactional_forbidden";
    /// A seeded type is config only because nothing anchors its tier.
    pub const CONFIG_UNANCHORED_SPEC: &str = "cardinality.config.unanchored_spec";
    /// An action changes a config type without appending a ledger event.
    pub const CONFIG_UNTRACKED_WRITE: &str = "cardinality.config.untracked_write";
    /// A seeded master type declares no identity key to reconcile seed records by.
    pub const MASTER_MISSING_IDENTITY_KEY: &str = "cardinality.master.missing_identity_key";
}

/// Anchors of high-volume occurrence records (an entry ending in `.` is a namespace).
pub const TRANSACTIONAL_ANCHORS: &str = "core.BalancedConversion core.Change core.Claim \
    core.Commitment core.Conversion core.DualityExchange core.EconomicEvent core.Evidence \
    core.Exchange core.Hold core.LedgerEffect core.Observation core.Occurrence core.Order \
    core.ReversibleEvent core.ValuedEvent core.ValuedLedgerEffect gov.Approval gov.Attestation \
    gov.AuditFinding gov.Consent gov.Inspection rea.Commitment rea.EconomicEvent rea.Event";

/// Anchors of directory (master) records (an entry ending in `.` is a namespace).
pub const MASTER_ANCHORS: &str = "commerce.Asset core.Actor core.Agent core.HoldableResource \
    core.Item core.Organization core.Party core.Person core.Product core.Resource rea.Agent \
    rea.Resource party.";

/// Anchors of low-cardinality config managed as code (an entry ending in `.` is a namespace).
pub const CONFIG_ANCHORS: &str = "core.AgentRole core.Catalog core.Classification \
    core.Configuration core.Parameter core.Policy core.Role core.Rule core.Schedule \
    core.SpecArtifact core.Specification core.TaxonomyTerm gov.Norm gov.Policy \
    identity.BusinessUnit identity.Role location.Site org.OrgUnit ui.BrandKit ui.ScreenSpec";

/// Operational data tier of an object type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CardinalityClass {
    /// Low-cardinality specification, policy or reference data managed as code.
    Config,
    /// Directory records seeded once and maintained through actions.
    Master,
    /// High-cardinality occurrence records created only by governed actions.
    Transactional,
}

impl CardinalityClass {
    /// Stable wire label (`"config"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Master => "master",
            Self::Transactional => "transactional",
        }
    }

    /// The class whose wire label is `label`.
    #[must_use]
    pub fn parse(label: &str) -> Option<Self> {
        [Self::Config, Self::Master, Self::Transactional]
            .into_iter()
            .find(|class| class.as_str() == label)
    }
}

/// The evidence that decided an object type's [`CardinalityClass`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CardinalityReason {
    /// The type is, extends or implements this tier anchor.
    Anchor(String),
    /// This type in the lineage declares an accounting leg that `Ledger.post` appends.
    LedgerPosting(String),
    /// This quantity-effect action writes the type.
    QuantityEffect(String),
    /// This identity key draws from a naming series and no tier anchor classifies the type.
    NamingSeries(String),
    /// No anchor, accounting leg, quantity effect or naming series classifies the type.
    Unanchored,
}

impl CardinalityReason {
    /// Stable wire kind (`"anchor"`).
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Anchor(_) => "anchor",
            Self::LedgerPosting(_) => "ledger_posting",
            Self::QuantityEffect(_) => "quantity_effect",
            Self::NamingSeries(_) => "naming_series",
            Self::Unanchored => "unanchored",
        }
    }

    /// The anchor, object type, action or key the reason names.
    #[must_use]
    pub fn subject(&self) -> Option<&str> {
        match self {
            Self::Anchor(subject)
            | Self::LedgerPosting(subject)
            | Self::QuantityEffect(subject)
            | Self::NamingSeries(subject) => Some(subject),
            Self::Unanchored => None,
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Anchor(anchor) => format!("anchors to `{anchor}`"),
            Self::LedgerPosting(owner) => format!("posts the accounting leg declared on `{owner}`"),
            Self::QuantityEffect(action) => format!("is a quantity-effect target of `{action}`"),
            Self::NamingSeries(key) => format!("numbers key `{key}` from a naming series"),
            Self::Unanchored => "is unanchored".to_owned(),
        }
    }
}

/// One object type's inferred tier.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CardinalityInference {
    /// Qualified object type name.
    pub object_type: String,
    /// Inferred tier.
    pub class: CardinalityClass,
    /// Evidence that decided `class`.
    pub reason: CardinalityReason,
}

impl CardinalityInference {
    /// Canonical JSON projection.
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        json!({
            "objectType": self.object_type,
            "class": self.class.as_str(),
            "reason": { "kind": self.reason.kind(), "subject": self.reason.subject() },
        })
    }
}

/// The tier of every object type an artifact set declares, sorted by name.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct CardinalityReport {
    /// One inference per declared object type.
    pub inferences: Vec<CardinalityInference>,
}

impl CardinalityReport {
    /// The inference for `object_type`, when the set declares it.
    #[must_use]
    pub fn get(&self, object_type: &str) -> Option<&CardinalityInference> {
        self.inferences
            .iter()
            .find(|inference| inference.object_type == object_type)
    }

    /// Canonical `norn-checker/cardinality@1` JSON value.
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        let inferences = self.inferences.iter();
        json!({
            "format": CARDINALITY_FORMAT,
            "count": self.inferences.len(),
            "inferences": inferences.map(CardinalityInference::to_json_value).collect::<Vec<_>>(),
        })
    }
}

/// One declarative seed or apply declaration of object instances.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeedDeclaration {
    /// The seed or apply source (file path or artifact id) declaring the instances.
    pub source: String,
    /// JSON pointer of the declaration inside `source`.
    pub pointer: String,
    /// Qualified object type whose instances the declaration seeds.
    pub object_type: String,
}

pub(crate) fn check_catalog_anchors(
    pool: &[&ArtifactEnvelope],
    seeds: &[SeedDeclaration],
    findings: &mut Vec<crate::AnchoringFinding>,
) {
    if seeds.is_empty() {
        return;
    }
    let ontology = Ontology::build_with_base(pool, &[]);
    for seed in seeds {
        if let Some(finding) = ontology.check_seed(seed) {
            findings.push(crate::AnchoringFinding::new(
                finding.code, "catalog", &seed.source, &seed.object_type,
                finding.pointer, finding.message,
                "Use anchored configuration or keyed master data. Create transactions through actions.",
            ));
        }
    }
}

/// Classify every `EntityIR` v2 object type `artifacts` declares.
#[must_use]
pub fn infer_cardinality(artifacts: &[ArtifactEnvelope]) -> CardinalityReport {
    Ontology::build_with_base(artifacts, &[]).report()
}

/// Check declarative `seeds`, and the actions in `artifacts`, against the
/// inferred tiers: seeds hold no transactional instances, seeded master types
/// have an identity key, seeded types are anchored, and config writers ledger.
#[must_use]
pub fn check_seed_cardinality(
    artifacts: &[ArtifactEnvelope],
    seeds: &[SeedDeclaration],
) -> Vec<Diagnostic> {
    analyze_cardinality_with_base(artifacts, &[], seeds).1
}

/// Infer cardinality across `base` and `artifacts` (with `artifacts` shadowing
/// `base` by type/interface/action id), and check `seeds` plus candidate
/// actions in `artifacts` without emitting untracked-write findings for `base`.
#[must_use]
pub fn analyze_cardinality_with_base(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    seeds: &[SeedDeclaration],
) -> (CardinalityReport, Vec<Diagnostic>) {
    let ontology = Ontology::build_with_base(artifacts, base);
    let report = ontology.report();
    let mut findings = BTreeSet::new();
    for seed in seeds {
        if let Some(finding) = ontology.check_seed(seed) {
            findings.insert(finding);
        }
    }
    for (artifact_id, action, is_candidate) in ontology.actions.values() {
        if !is_candidate || action.ledgered.appends_event() {
            continue;
        }
        for target in ontology.write_targets(action) {
            if ontology.objects.contains_key(&target)
                && ontology.infer(&target).class == CardinalityClass::Config
            {
                findings.insert(Finding {
                    artifact_id: artifact_id.clone(),
                    pointer: "/payload/ledgered".to_owned(),
                    code: codes::CONFIG_UNTRACKED_WRITE,
                    message: format!(
                        "action `{}` changes config object type `{target}` without appending a ledger event",
                        action.action_id
                    ),
                });
            }
        }
    }
    let diagnostics = findings.into_iter().map(Finding::into_diagnostic).collect();
    (report, diagnostics)
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Finding {
    artifact_id: String,
    pointer: String,
    code: &'static str,
    message: String,
}

impl Finding {
    fn into_diagnostic(self) -> Diagnostic {
        let entry = crate::codes::lookup(self.code);
        let severity = entry.map_or(DiagnosticSeverity::Error, |entry| entry.severity.clone());
        Diagnostic {
            code: DiagnosticCode::new(self.code),
            severity,
            message: self.message,
            span: Some(Span::pointer(self.pointer)),
            artifact_id: Some(self.artifact_id),
            remediation: RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
            witness: None,
        }
    }
}

const V2_EXT_KEY: &str = "norn.v2/1.0.0";

#[derive(Default)]
struct Ontology {
    objects: BTreeMap<String, ObjectTypeDef>,
    v2_extends: BTreeMap<String, String>,
    v2_ledger_owners: BTreeSet<String>,
    interfaces: BTreeMap<String, InterfaceDef>,
    actions: BTreeMap<String, (String, ActionRoot, bool)>,
    quantity_writers: BTreeMap<String, BTreeSet<String>>,
    creators: BTreeMap<String, BTreeSet<String>>,
}

fn action_has_v2_quantity_effects(action: &ActionRoot) -> bool {
    action
        .extensions
        .as_ref()
        .and_then(|ext| ext.get(V2_EXT_KEY))
        .and_then(norn_ir::JsonValue::as_object)
        .and_then(|v2| v2.get("quantityEffects"))
        .and_then(norn_ir::JsonValue::as_array)
        .is_some_and(|effects| !effects.is_empty())
}

fn matches_anchor(name: &str, anchors: &str) -> bool {
    anchors
        .split_whitespace()
        .any(|entry| entry == name || (entry.ends_with('.') && name.starts_with(entry)))
}

fn anchor_in(lineage: &BTreeSet<String>, anchors: &str) -> Option<CardinalityReason> {
    lineage
        .iter()
        .find(|ancestor| matches_anchor(ancestor.as_str(), anchors))
        .map(|ancestor| CardinalityReason::Anchor(ancestor.clone()))
}

impl Ontology {
    fn build_with_base<T: std::borrow::Borrow<ArtifactEnvelope>>(
        artifacts: &[T],
        base: &[T],
    ) -> Self {
        let mut ontology = Self::default();
        for (slice, is_candidate) in [(base, false), (artifacts, true)] {
            for item in slice {
                let artifact = item.borrow();
                if let Decoded::Root(root) = decode_v2(artifact) {
                    match *root {
                        EntityRoot::V2(entity) => {
                            let name = entity.object_type.name.as_str().to_owned();
                            if let Some(v2_ext) = entity
                                .extensions
                                .as_ref()
                                .and_then(|ext| ext.get(V2_EXT_KEY))
                                .and_then(norn_ir::JsonValue::as_object)
                            {
                                if v2_ext
                                    .get("ledgers")
                                    .and_then(norn_ir::JsonValue::as_array)
                                    .is_some_and(|ledgers| !ledgers.is_empty())
                                {
                                    ontology.v2_ledger_owners.insert(name.clone());
                                } else {
                                    ontology.v2_ledger_owners.remove(&name);
                                }
                                if let Some(parent) = v2_ext
                                    .get("object")
                                    .and_then(norn_ir::JsonValue::as_object)
                                    .and_then(|obj| obj.get("extends"))
                                    .and_then(norn_ir::JsonValue::as_string)
                                {
                                    ontology.v2_extends.insert(name.clone(), parent.to_owned());
                                } else {
                                    ontology.v2_extends.remove(&name);
                                }
                            } else {
                                ontology.v2_ledger_owners.remove(&name);
                                ontology.v2_extends.remove(&name);
                            }
                            ontology.objects.insert(name, entity.object_type);
                        }
                        EntityRoot::V2Interface(iface) => {
                            let name = iface.interface.name.as_str().to_owned();
                            ontology.interfaces.insert(name, iface.interface);
                        }
                        EntityRoot::V2Extension(_)
                        | EntityRoot::V2PropertyTypes(_)
                        | EntityRoot::V2Markings(_)
                        | EntityRoot::V1(_) => {}
                    }
                } else if matches!(artifact.payload, ArtifactPayload::Action(_))
                    && let Some(action) = payload_json(artifact)
                        .and_then(|value| serde_json::from_value::<ActionRoot>(value).ok())
                {
                    ontology.actions.insert(
                        action.action_id.clone(),
                        (artifact.artifact_id.clone(), action, is_candidate),
                    );
                }
            }
        }
        for (_, action, _) in ontology.actions.values() {
            let id = &action.action_id;
            if action.quantity_effect.is_some() || action_has_v2_quantity_effects(action) {
                for target in ontology.write_targets(action) {
                    let writers = ontology.quantity_writers.entry(target).or_default();
                    writers.insert(id.clone());
                }
            }
            for write in &action.writes {
                if write.change == WriteChange::Created {
                    let target = ontology.resolve(&write.entity_kind);
                    ontology
                        .creators
                        .entry(target)
                        .or_default()
                        .insert(id.clone());
                }
            }
        }
        ontology
    }

    fn report(&self) -> CardinalityReport {
        CardinalityReport {
            inferences: self.objects.keys().map(|name| self.infer(name)).collect(),
        }
    }

    fn lineage(&self, name: &str, stop_at_config: bool) -> BTreeSet<String> {
        let mut lineage = BTreeSet::new();
        let mut queue = VecDeque::from([name.to_owned()]);
        while let Some(current) = queue.pop_front() {
            if !lineage.insert(current.clone()) {
                continue;
            }
            if stop_at_config && matches_anchor(&current, CONFIG_ANCHORS) {
                continue;
            }
            if let Some(def) = self.objects.get(&current) {
                if let Some(parent) = &def.extends {
                    queue.push_back(parent.as_str().to_owned());
                } else if let Some(parent) = self.v2_extends.get(&current) {
                    queue.push_back(parent.clone());
                }
                queue.extend(def.implements.iter().map(|i| i.as_str().to_owned()));
            }
            if let Some(iface) = self.interfaces.get(&current) {
                queue.extend(iface.extends.iter().map(|p| p.as_str().to_owned()));
            }
        }
        lineage
    }

    fn lineage_objects<'a>(
        &'a self,
        lineage: &'a BTreeSet<String>,
    ) -> impl Iterator<Item = (&'a String, &'a ObjectTypeDef)> {
        lineage
            .iter()
            .filter_map(|name| self.objects.get(name).map(|def| (name, def)))
    }

    fn infer(&self, name: &str) -> CardinalityInference {
        let lineage = self.lineage(name, false);
        let master_lineage = self.lineage(name, true);
        let ledger_leg = self
            .lineage_objects(&lineage)
            .find(|(owner, def)| {
                def.accounting_leg.is_some() || self.v2_ledger_owners.contains(owner.as_str())
            })
            .map(|(owner, _)| CardinalityReason::LedgerPosting(owner.clone()));
        let series_key = self.lineage_objects(&lineage).find_map(|(_, def)| {
            def.identity
                .iter()
                .find(|key| key.naming_series.is_some())
                .map(|key| CardinalityReason::NamingSeries(key.name.as_str().to_owned()))
        });
        let transactional = anchor_in(&lineage, TRANSACTIONAL_ANCHORS)
            .or(ledger_leg)
            .or_else(|| {
                lineage.iter().find_map(|ancestor| {
                    self.quantity_writers
                        .get(ancestor)
                        .and_then(|writers| writers.first().cloned())
                        .map(CardinalityReason::QuantityEffect)
                })
            });
        let (class, reason) = if let Some(reason) = transactional {
            (CardinalityClass::Transactional, reason)
        } else if let Some(reason) = anchor_in(&master_lineage, MASTER_ANCHORS) {
            (CardinalityClass::Master, reason)
        } else if let Some(reason) = anchor_in(&lineage, CONFIG_ANCHORS) {
            (CardinalityClass::Config, reason)
        } else if let Some(reason) = series_key {
            (CardinalityClass::Transactional, reason)
        } else {
            (CardinalityClass::Config, CardinalityReason::Unanchored)
        };
        CardinalityInference {
            object_type: name.to_owned(),
            class,
            reason,
        }
    }

    fn resolve(&self, raw: &str) -> String {
        raw.strip_suffix(".entity")
            .filter(|_| !self.objects.contains_key(raw))
            .unwrap_or(raw)
            .to_owned()
    }

    fn write_targets(&self, action: &ActionRoot) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = action
            .effect_program
            .iter()
            .map(|program| self.resolve(program.target().object_kind))
            .chain(action.writes.iter().map(|w| self.resolve(&w.entity_kind)))
            .collect();
        if let Some(writes) = action
            .extensions
            .as_ref()
            .and_then(|ext| ext.get(V2_EXT_KEY))
            .and_then(norn_ir::JsonValue::as_object)
            .and_then(|v2| v2.get("action"))
            .and_then(norn_ir::JsonValue::as_object)
            .and_then(|act| act.get("writes"))
            .and_then(norn_ir::JsonValue::as_array)
        {
            for write in writes {
                if let Some(kind) = write
                    .as_object()
                    .and_then(|obj| obj.get("objectType"))
                    .and_then(norn_ir::JsonValue::as_string)
                {
                    out.insert(self.resolve(kind));
                }
            }
        }
        out
    }

    fn check_seed(&self, seed: &SeedDeclaration) -> Option<Finding> {
        let resolved = self.resolve(seed.object_type.as_str());
        let (object_type, source) = (resolved.as_str(), seed.source.as_str());
        let inference = self.infer(object_type);
        let lineage = self.lineage(object_type, false);
        let (code, message) = if inference.class == CardinalityClass::Transactional {
            let creators: BTreeSet<&String> = lineage
                .iter()
                .filter_map(|ancestor| self.creators.get(ancestor))
                .flatten()
                .collect();
            let through = if creators.is_empty() {
                "a governed create action".to_owned()
            } else {
                let names: Vec<String> = creators.iter().map(|id| format!("`{id}`")).collect();
                format!("action {}", names.join(", "))
            };
            (
                codes::SEED_TRANSACTIONAL_FORBIDDEN,
                format!(
                    "seed `{source}` declares instances of transactional object type `{object_type}`, which {}; create them through {through}",
                    inference.reason.describe()
                ),
            )
        } else if inference.class == CardinalityClass::Master
            && self.objects.contains_key(object_type)
            && self
                .lineage_objects(&lineage)
                .all(|(_, def)| def.identity.is_empty())
        {
            (
                codes::MASTER_MISSING_IDENTITY_KEY,
                format!(
                    "seed `{source}` declares instances of master object type `{object_type}`, which declares no identity key to reconcile them by"
                ),
            )
        } else if inference.reason == CardinalityReason::Unanchored {
            (
                codes::CONFIG_UNANCHORED_SPEC,
                format!(
                    "seed `{source}` declares instances of `{object_type}`, which is config only by default: it declares no cardinality anchor"
                ),
            )
        } else {
            return None;
        };
        Some(Finding {
            artifact_id: seed.source.clone(),
            pointer: seed.pointer.clone(),
            code,
            message,
        })
    }
}

#[cfg(test)] #[rustfmt::skip] mod tests {
    use super::*;
    const SERIES: &str = r#","identity":[{"name":"number","properties":["id"],"namingSeries":{"pattern":"N-{#####}","timezone":"UTC","resetPolicy":"never","gapPolicy":"allow_gaps"}}]"#;
    const KEY: &str = r#","identity":[{"name":"primary","properties":["id"]}]"#;
    const LEG: &str = r#","accountingLeg":{"journalIdProperty":"id","legProperty":"id"}"#;
    const QTY: &str = r#","quantityEffect":{"ledgerId":"m","balanceVersionsField":"b","operation":{"kind":"post_reservation","reservationIdField":"r","postingIdField":"p"}}"#;
    fn env(id: &str, kind: &str, payload: &str) -> ArtifactEnvelope { serde_json::from_str(&format!(r#"{{"irVersion":"0.1","artifactId":"{id}","kind":"{kind}","namespace":"acme","name":"{id}","version":"0.1.0","lifecycle":"draft","scope":{{"orgId":"org_demo","environmentId":"dev"}},"dependencies":[],"provenance":{{"source":"authoring_sdk"}},"payload":{payload}}}"#)).expect("fixture envelope") }
    fn obj(decl: &str) -> ArtifactEnvelope {
        let mut words = decl.split_whitespace(); let name = words.next().expect("object name"); let (mut anchors, mut body) = (Vec::new(), Vec::new());
        for word in words { match (word, word.strip_prefix('^')) { (_, Some(parent)) => body.push(format!(r#","extends":"{parent}""#)), ("+series", None) => body.push(SERIES.to_owned()), ("+key", None) => body.push(KEY.to_owned()), ("+leg", None) => body.push(LEG.to_owned()), (anchor, None) => anchors.push(format!("\"{anchor}\"")) } }
        env(&format!("acme.{name}.entity"), "entity", &format!(r#"{{"entityVersion":"2.0","objectType":{{"name":"acme.{name}","implements":[{}],"properties":[{{"id":"id","type":{{"kind":"text"}}}}]{}}}}}"#, anchors.join(","), body.concat()))
    }
    fn act(id: &str, target: &str, ledgered: bool, body: &str) -> ArtifactEnvelope { env(&format!("acme.{id}"), "action", &format!(r#"{{"actionId":"acme.{id}","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":{ledgered},"inputSchema":{{"type":"object"}},"outputSchema":{{"type":"object"}},"writes":[{{"entityKind":"acme.{target}","change":"created"}}]{body}}}"#)) }
    #[test] fn tiers_follow_anchors_writes_and_precedence() {
        let rows = ["Store location.Site => config anchor location.Site", "TaxSchedule core.Schedule => config anchor core.Schedule", "LegalStatute gov.Norm => config anchor gov.Norm", "BrandKit ui.BrandKit => config anchor ui.BrandKit", "ScreenSpec ui.ScreenSpec => config anchor ui.ScreenSpec", "Employee party.Person => master anchor party.Person", "Customer party.Customer +series => master anchor party.Customer", "SKU core.Item location.Site => master anchor core.Item", "Clerk ^acme.Employee => master anchor party.Person", "Invoice +series => transactional naming_series number", "LedgerEntry core.Item +leg => transactional ledger_posting acme.LedgerEntry", "Order => transactional quantity_effect acme.reserve", "RushOrder ^acme.Order => transactional quantity_effect acme.reserve", "Branch ^org.OrgUnit => config anchor org.OrgUnit", "Observation core.Observation core.Item => transactional anchor core.Observation", "Note => config unanchored -"];
        let split = |row: &'static str| row.split_once(" => ").expect(row);
        let mut set: Vec<_> = rows.into_iter().map(|row| obj(split(row).0)).collect();
        set.push(env("org.OrgUnit.entity", "entity", r#"{"entityVersion":"2.0","objectType":{"name":"org.OrgUnit","implements":["core.Agent"],"properties":[{"id":"id","type":{"kind":"text"}}]}}"#));
        set.push(act("reserve", "Order", true, QTY));
        let report = infer_cardinality(&set);
        assert_eq!(report.inferences.len(), rows.len().saturating_add(1)); assert_eq!(report.get("org.OrgUnit").expect("org").class, CardinalityClass::Config); assert_eq!(report.to_json_value()["format"], CARDINALITY_FORMAT);
        for row in rows { let (decl, want) = split(row); let got = report.get(&format!("acme.{}", decl.split_whitespace().next().unwrap_or_default())).expect(row); let (c, k, s) = (got.class.as_str(), got.reason.kind(), got.reason.subject().unwrap_or("-")); assert_eq!(format!("{c} {k} {s}"), want); assert_eq!(CardinalityClass::parse(c), Some(got.class)); }
    }
    #[test] fn seed_and_config_write_diagnostics() {
        let set = [obj("Invoice +series"), obj("Employee party.Person"), obj("Customer party.Customer +key"), obj("Note"), obj("Store location.Site"), act("create_invoice", "Invoice", true, ""), act("edit_note", "Note", true, ""), act("edit_store", "Store", false, "")];
        for (ot, code) in [("acme.Invoice", Some(codes::SEED_TRANSACTIONAL_FORBIDDEN)), ("acme.Invoice.entity", Some(codes::SEED_TRANSACTIONAL_FORBIDDEN)), ("acme.Employee", Some(codes::MASTER_MISSING_IDENTITY_KEY)), ("party.Customer", None), ("acme.Customer", None), ("acme.Note", Some(codes::CONFIG_UNANCHORED_SPEC)), ("acme.Ghost", Some(codes::CONFIG_UNANCHORED_SPEC)), ("acme.Store", None)] {
            let found = check_seed_cardinality(&set, &[SeedDeclaration { source: "seed.json".to_owned(), pointer: "/0".to_owned(), object_type: ot.to_owned() }]);
            assert_eq!(found.iter().map(|d| d.code.as_str()).collect::<Vec<_>>(), [Some(codes::CONFIG_UNTRACKED_WRITE), code].into_iter().flatten().collect::<Vec<_>>());
            for d in &found { assert_eq!(d.severity, crate::codes::lookup(d.code.as_str()).expect("registered").severity); assert_eq!(d.message.contains("Invoice"), d.message.contains("create_invoice")); }
        }
        assert_eq!(analyze_cardinality_with_base(&[act("edit_store", "Store", true, "")], &set, &[]).1, Vec::new());
    }
    #[test] fn v2_extensions_infer_ledgers_quantity_effects_and_extends() -> Result<(), Box<dyn std::error::Error>> {
        let mk = |n: &str, i: &str, v2: &str| env(&format!("acme.{n}.entity"), "entity", &format!(r#"{{"entityVersion":"2.0","objectType":{{"name":"acme.{n}","implements":[{i}],"properties":[{{"id":"id","type":{{"kind":"text"}}}}]}},"extensions":{{"norn.v2/1.0.0":{v2}}}}}"#));
        let set = [mk("Employee", r#""party.Person""#, r#"{"object":{"name":"acme.Employee"}}"#), mk("Clerk", "", r#"{"object":{"name":"acme.Clerk","extends":"acme.Employee"}}"#), mk("LedgerBin", "", r#"{"object":{"name":"acme.LedgerBin"},"ledgers":[{"id":"acme.on_hand","objectType":"acme.LedgerBin","property":"on_hand"}]}"#), mk("Wallet", "", r#"{"object":{"name":"acme.Wallet"}}"#), act("move", "Wallet", true, r#","extensions":{"norn.v2/1.0.0":{"quantityEffects":[{"ledger":"acme.bal","binding":"a","property":"bal"}]}}"#)];
        let owner = env("acme.Root.entity","entity", r#"{"entityVersion":"2.0","objectType":{"name":"acme.Root","properties":[{"id":"code","type":{"kind":"text"}},{"id":"site","type":{"kind":"integer"}}],"identity":[{"name":"natural","properties":["code","site"],"rule":{"normalize":[{"property":"code","steps":["trim","lowercase"]}]}}]}}"#);
        let schema=[owner,obj("Leaf ^acme.Root")]; let row=|ty:&str,key:&str,v:Value|SeedValues{object_type:ty.to_owned(),key:key.to_owned(),fields:v.as_object().cloned().unwrap_or_default()}; let desired=[row("acme.Leaf","a",json!({"code":" QA ","site":1}))];
        assert!(check_seed_values(&schema,&desired,&[]).is_ok()); assert!(check_seed_values(&schema,&desired,&[row("acme.Root","b",json!({"code":"qa","site":1}))]).is_err()); assert!(check_seed_values(&schema,&[row("acme.Leaf","a",json!({"code":"qa"}))],&[]).is_err());
        let report = infer_cardinality(&set);
        for (ty, want) in [("acme.Clerk", "master anchor party.Person"), ("acme.LedgerBin", "transactional ledger_posting acme.LedgerBin"), ("acme.Wallet", "transactional quantity_effect acme.move")] {
            let got = report.get(ty).ok_or(ty)?;
            assert_eq!(format!("{} {} {}", got.class.as_str(), got.reason.kind(), got.reason.subject().unwrap_or("-")), want);
        }
        Ok(())
    }
}
