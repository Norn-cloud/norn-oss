//! Reconcile reviewed import aliases against exact, same-scope provider instances.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::business_pack::{
    BindingObligation, BindingProposal, BindingReason, BindingSource, EffectContract, PackBindings,
};
use norn_ir::{ArtifactEnvelope, ArtifactKind, ArtifactPayload, JsonValue, PackInstance};

use super::{finding, references, scope_conflict};
use crate::Diagnostic;
use crate::entity_scopes::scope_key;

/// Admission metadata only. The checker reads the declaration from a pinned
/// composition envelope. No runtime operation or permission is produced.
const BINDINGS_SLOT: &str = "norn.bindings/1.0.0";
const MAX_PROPOSALS: usize = 8;

fn proposal(item: &BindingProposal) -> String {
    let instance = &item.provider;
    let id = &instance.instance_id;
    format!(
        "{id:?}={:?}@{}#{}",
        instance.pack.artifact_id, instance.pack.version, instance.pack.sha256
    )
}

fn fields(effect: &EffectContract) -> [(&'static str, &str); 7] {
    let EffectContract {
        capability,
        subject_type,
        unit,
        effective_date,
        authority,
        retry_key,
        compensation,
    } = effect;
    [
        ("capability", capability),
        ("subjectType", subject_type),
        ("unit", unit),
        ("effectiveDate", effective_date),
        ("authority", authority),
        ("retryKey", retry_key),
        ("compensation", compensation),
    ]
}

fn complete(effect: &EffectContract) -> bool {
    fields(effect)
        .into_iter()
        .all(|(_, field)| !field.is_empty() && field.trim() == field)
}

fn conflicts(expected: &EffectContract, offered: Option<&EffectContract>) -> Vec<String> {
    let Some(actual) = offered else {
        return vec!["capability".to_owned()];
    };
    fields(expected)
        .into_iter()
        .zip(fields(actual))
        .filter(|((_, wanted), (_, found))| wanted != found)
        .map(|((name, _), _)| name.to_owned())
        .collect()
}

fn decode(payload: &norn_ir::BusinessPackPayload, raw: &JsonValue) -> Option<PackBindings> {
    let bytes = norn_canonical::canonical_json_of(raw).ok()?;
    let contract: PackBindings = serde_json::from_slice(&bytes).ok()?;
    let provided: BTreeSet<String> = payload
        .provides
        .as_value()
        .and_then(JsonValue::as_array)
        .into_iter()
        .flatten()
        .filter_map(JsonValue::as_string)
        .map(norn_canonical::nfc)
        .collect();
    if payload
        .pack_kind
        .as_value()
        .is_some_and(|kind| kind.as_string() != Some("composition"))
        || contract.requires.iter().any(|(alias, effect)| {
            alias.trim().is_empty() || alias.trim() != alias || !complete(effect)
        })
        || contract.offers.iter().any(|(name, effect)| {
            name != &effect.capability || !complete(effect) || !provided.contains(name)
        })
    {
        return None;
    }
    Some(contract)
}

/// Shared by graph admission and proposals. Duplicate release identities
/// remain unresolved regardless of input order.
#[derive(Default)]
pub(super) struct Releases<'a> {
    pub(super) by_digest: BTreeMap<String, Option<&'a ArtifactEnvelope>>,
    by_version: BTreeMap<(String, String), Option<String>>,
    contracts: BTreeMap<String, PackBindings>,
}

pub(super) fn index_releases<'a>(
    pool: &[&'a ArtifactEnvelope],
    has_instances: bool,
    findings: &mut Vec<Diagnostic>,
) -> Releases<'a> {
    let mut releases = Releases::default();
    for &artifact in pool {
        let ArtifactPayload::BusinessPack(payload) = &artifact.payload else {
            continue;
        };
        let hash = if has_instances
            || payload
                .extensions
                .as_ref()
                .is_some_and(|slots| slots.contains_key(BINDINGS_SLOT))
        {
            crate::receipt::ArtifactRef::of(artifact)
                .ok()
                .map(|pin| pin.sha256)
        } else {
            None
        };
        if let Some(digest) = &hash {
            releases
                .by_digest
                .entry(digest.clone())
                .and_modify(|entry| *entry = None)
                .or_insert(Some(artifact));
            releases
                .by_version
                .entry((artifact.artifact_id.clone(), artifact.version.clone()))
                .and_modify(|entry| *entry = None)
                .or_insert_with(|| Some(digest.clone()));
        }
        let Some(slots) = &payload.extensions else {
            continue;
        };
        if slots
            .keys()
            .any(|key| key.starts_with("norn.bindings/") && key != BINDINGS_SLOT)
        {
            findings.push(finding(
                "core.composition.invalid_contract",
                "unsupported binding contract version".into(),
                artifact,
                "/payload/extensions",
            ));
            continue;
        }
        let Some(raw) = slots.get(BINDINGS_SLOT) else {
            continue;
        };
        if let Some(contract) = decode(payload, raw) {
            if let Some(hash) = hash {
                releases.contracts.insert(hash, contract);
            } else {
                findings.push(finding(
                    "core.composition.invalid_contract",
                    "effect contract cannot be pinned".into(),
                    artifact,
                    "/payload/extensions/norn.bindings~11.0.0",
                ));
            }
        } else {
            findings.push(finding(
                "core.composition.invalid_contract",
                "expected complete effect identities and offers declared in provides".into(),
                artifact,
                "/payload/extensions/norn.bindings~11.0.0",
            ));
        }
    }
    releases
}

type ImportIndex<'a> = BTreeMap<String, Option<&'a norn_ir::PackInstanceRef>>;

fn import_index(consumer: &PackInstance) -> ImportIndex<'_> {
    let mut imports = BTreeMap::new();
    for (alias, target) in &consumer.imports {
        imports
            .entry(norn_canonical::nfc(alias))
            .and_modify(|entry| *entry = None)
            .or_insert(Some(target));
    }
    imports
}

fn obligation<'a>(
    consumer: &PackInstance,
    imports: &ImportIndex<'_>,
    source: BindingSource,
    required: Option<&EffectContract>,
    offers: impl Iterator<Item = (&'a PackInstance, &'a EffectContract)>,
) -> BindingObligation {
    let selected = match &source {
        BindingSource::Import(key) => imports.get(key).copied().flatten().cloned(),
        BindingSource::Instance
        | BindingSource::UnresolvedDependency { .. }
        | BindingSource::Dependency { .. } => None,
    };
    let mut offers = offers.filter(|(instance, effect)| {
        instance.instance_id != consumer.instance_id
            && required.is_none_or(|expected| expected == *effect)
    });
    let proposals: Vec<_> = offers
        .by_ref()
        .take(MAX_PROPOSALS)
        .map(|(instance, effect)| BindingProposal {
            provider: instance.reference(),
            effect: effect.clone(),
        })
        .collect();
    let proposal_count = proposals.len().saturating_add(offers.count());
    let reason = match proposal_count {
        0 => BindingReason::MissingProvider,
        1 if required.is_none() => BindingReason::MissingRequirement,
        1 => BindingReason::ReviewRequired,
        _ => BindingReason::AmbiguousProvider,
    };
    BindingObligation {
        scope: consumer.scope.clone(),
        consumer: consumer.reference(),
        source,
        required: required.cloned(),
        selected,
        reason,
        conflicting_fields: Vec::new(),
        proposals,
        proposal_count: u64::try_from(proposal_count).unwrap_or(u64::MAX),
    }
}

/// Pin resolution and graph checks already emit diagnostics for stale and cyclic selections.
fn diagnostic(
    item: &BindingObligation,
    owner: &ArtifactEnvelope,
    pointer: &str,
) -> Option<Diagnostic> {
    let (code, reason) = match item.reason {
        BindingReason::MissingProvider => (
            "core.composition.missing_provider",
            "no compatible provider",
        ),
        BindingReason::ReviewRequired => (
            "core.composition.review_binding",
            "review and pin the proposed instance",
        ),
        BindingReason::MissingRequirement => (
            "core.composition.review_binding",
            "declare the reviewed effect requirement and pin its provider",
        ),
        BindingReason::AmbiguousProvider => (
            "core.composition.ambiguous_provider",
            "multiple compatible proposals require explicit selection",
        ),
        BindingReason::IncompatibleSelection => (
            "core.composition.incompatible_binding",
            "review the import and select a provider matching the declared requirement",
        ),
        BindingReason::CyclicSelection | BindingReason::StalePin => return None,
    };
    let mut candidates = item
        .proposals
        .iter()
        .map(proposal)
        .collect::<Vec<_>>()
        .join(", ");
    if item.proposal_count > u64::try_from(MAX_PROPOSALS).unwrap_or(u64::MAX) {
        candidates = format!(
            "{candidates} (showing first {MAX_PROPOSALS} of {} compatible candidates)",
            item.proposal_count
        );
    }
    let detail = if item.conflicting_fields.is_empty() {
        String::new()
    } else {
        format!(
            " (conflicting fields: {})",
            item.conflicting_fields.join(", ")
        )
    };
    let suffix = if candidates.is_empty() {
        String::new()
    } else {
        format!(": {candidates}")
    };
    let source = match &item.source {
        BindingSource::Import(alias) => format!("import {alias:?}"),
        BindingSource::Dependency {
            artifact_id,
            version,
            sha256,
        } => format!("dependency {artifact_id}@{version}#{sha256}"),
        BindingSource::UnresolvedDependency {
            artifact_id,
            version,
        } => format!("dependency {artifact_id}@{version}"),
        BindingSource::Instance => "release".to_owned(),
    };
    let capability = item.required.as_ref().map_or_else(String::new, |effect| {
        format!(" for {:?}", effect.capability)
    });
    Some(finding(
        code,
        format!(
            "instance {:?} {source}{capability}: {reason}{detail}{suffix}",
            item.consumer.instance_id
        ),
        owner,
        pointer,
    ))
}

type ScopeKey = crate::entity_scopes::ScopeKey;
type Scoped<'a> = (ScopeKey, &'a str);
type Offer<'a> = (&'a PackInstance, &'a EffectContract);

type ReleaseOffers<'a> = BTreeMap<(&'a str, &'a str), Offer<'a>>;

struct DiscoveryIndex<'a> {
    instances: BTreeMap<Scoped<'a>, &'a PackInstance>,
    capabilities: BTreeMap<Scoped<'a>, BTreeMap<&'a str, Offer<'a>>>,
    by_release: BTreeMap<Scoped<'a>, ReleaseOffers<'a>>,
    contracts: &'a BTreeMap<String, PackBindings>,
}

impl<'a> DiscoveryIndex<'a> {
    fn new(
        releases: &'a Releases<'_>,
        declarations: &'a [(&ArtifactEnvelope, String, PackInstance)],
        valid: &BTreeSet<usize>,
    ) -> Self {
        let mut result = Self {
            instances: BTreeMap::new(),
            capabilities: BTreeMap::new(),
            by_release: BTreeMap::new(),
            contracts: &releases.contracts,
        };
        for (index, (_, _, instance)) in declarations.iter().enumerate() {
            if valid.get(&index).is_none() {
                continue;
            }
            let scope = scope_key(&instance.scope);
            result
                .instances
                .insert((scope.clone(), instance.instance_id.as_str()), instance);
            if let Some(contract) = releases.contracts.get(&instance.pack.sha256) {
                for (name, effect) in &contract.offers {
                    result
                        .capabilities
                        .entry((scope.clone(), name.as_str()))
                        .or_default()
                        .insert(instance.instance_id.as_str(), (instance, effect));
                    result
                        .by_release
                        .entry((scope.clone(), instance.pack.sha256.as_str()))
                        .or_default()
                        .insert(
                            (instance.instance_id.as_str(), name.as_str()),
                            (instance, effect),
                        );
                }
            }
        }
        result
    }
}

/// Only propose uniquely pinned, same-scope endpoints that cannot close an
/// import or containment cycle or depend on a cycle or dangling pin. Traverse
/// reverse edges once per consumer before counting or truncating proposals.
/// A declared dependency determines a release, never an alias, effect or
/// authority. Require a reviewed edge to
/// that release, not every effect it happens to offer.
pub(super) fn discover(
    releases: &Releases<'_>,
    declarations: &[(&ArtifactEnvelope, String, PackInstance)],
    valid: &BTreeSet<usize>,
    edges: &BTreeMap<usize, BTreeSet<usize>>,
    blocked: &BTreeSet<usize>,
    findings: &mut Vec<Diagnostic>,
) -> Vec<BindingObligation> {
    let index = DiscoveryIndex::new(releases, declarations, valid);
    let dependents = crate::graph::dependents(edges);
    let all: BTreeSet<usize> = (0..declarations.len()).collect();
    let mut unavailable = BTreeMap::<ScopeKey, BTreeSet<&str>>::new();
    for (_, _, instance) in blocked.iter().filter_map(|&i| declarations.get(i)) {
        unavailable
            .entry(scope_key(&instance.scope))
            .or_default()
            .insert(&instance.instance_id);
    }
    let mut obligations = Vec::new();
    for (n, (owner, pointer, consumer)) in declarations.iter().enumerate() {
        let imports = import_index(consumer);
        if valid.get(&n).is_none() {
            let mut item = obligation(
                consumer,
                &imports,
                BindingSource::Instance,
                None,
                std::iter::empty(),
            );
            item.reason = BindingReason::StalePin;
            obligations.push(item);
            continue;
        }
        let scope = scope_key(&consumer.scope);
        let contract = releases.contracts.get(&consumer.pack.sha256);
        let mut report = |item: BindingObligation| {
            findings.extend(diagnostic(&item, owner, pointer));
            obligations.push(item);
        };
        let upstream = std::cell::LazyCell::new(|| {
            crate::graph::reachable(n, &dependents, &all)
                .into_iter()
                .filter_map(|i| {
                    declarations
                        .get(i)
                        .map(|(_, _, instance)| instance.instance_id.as_str())
                })
                .collect::<BTreeSet<_>>()
        });
        let would_cycle =
            |provider: &PackInstance| BTreeSet::contains(&upstream, provider.instance_id.as_str());
        let excluded = unavailable.get(&scope);
        let eligible = |provider: &PackInstance| {
            !excluded.is_some_and(|ids| BTreeSet::contains(ids, provider.instance_id.as_str()))
                && !would_cycle(provider)
        };
        let imported = check_imports(
            consumer,
            &imports,
            &scope,
            contract,
            &index,
            &eligible,
            &mut report,
        );
        check_requirements(
            (consumer, &imports),
            &scope,
            contract,
            &index,
            &eligible,
            &|provider| BTreeSet::contains(blocked, &n) && would_cycle(provider),
            &mut report,
        );
        for item in dependency_obligations(
            releases, consumer, &imports, &scope, &imported, &index, &eligible,
        ) {
            report(item);
        }
    }
    obligations.sort_by_cached_key(|item| {
        (
            scope_key(&item.scope),
            item.consumer.instance_id.clone(),
            item.source.clone(),
        )
    });
    obligations
}

fn check_imports<'a>(
    consumer: &'a PackInstance,
    imports: &ImportIndex<'a>,
    scope: &ScopeKey,
    contract: Option<&PackBindings>,
    index: &DiscoveryIndex<'_>,
    eligible: &impl Fn(&PackInstance) -> bool,
    report: &mut impl FnMut(BindingObligation),
) -> BTreeSet<&'a str> {
    let mut imported = BTreeSet::new();
    for (alias, target) in imports {
        let Some(target) = target else {
            continue;
        };
        let instance = index
            .instances
            .get(&(scope.clone(), target.instance_id.as_str()))
            .copied();
        let provider = instance.and_then(|instance| index.contracts.get(&instance.pack.sha256));
        if contract.is_none()
            && provider.is_none_or(|c| c.offers.is_empty())
            && instance.is_some_and(|instance| instance.pack == target.pack)
        {
            continue;
        }
        imported.insert(target.pack.sha256.as_str());
        if contract.is_some_and(|c| c.requires.contains_key(alias)) {
            continue;
        }
        let offers = instance
            .filter(|provider| eligible(provider))
            .into_iter()
            .zip(provider)
            .flat_map(|(instance, c)| c.offers.values().map(move |effect| (instance, effect)));
        let mut item = obligation(
            consumer,
            imports,
            BindingSource::Import(alias.clone()),
            None,
            offers,
        );
        item.reason = if instance.is_none_or(|instance| instance.pack != target.pack) {
            BindingReason::StalePin
        } else if contract.is_some() {
            BindingReason::IncompatibleSelection
        } else {
            BindingReason::MissingRequirement
        };
        report(item);
    }
    imported
}

fn check_requirements(
    consumer_and_imports: (&PackInstance, &ImportIndex<'_>),
    scope: &ScopeKey,
    contract: Option<&PackBindings>,
    index: &DiscoveryIndex<'_>,
    eligible: &impl Fn(&PackInstance) -> bool,
    cyclic_selection: &impl Fn(&PackInstance) -> bool,
    report: &mut impl FnMut(BindingObligation),
) {
    let (consumer, imports) = consumer_and_imports;
    for (alias, expected) in contract.into_iter().flat_map(|c| &c.requires) {
        let candidates = index
            .capabilities
            .get(&(scope.clone(), expected.capability.as_str()));
        let selected = imports.get(alias).copied().flatten();
        let matched = selected.and_then(|target| {
            candidates?
                .get(target.instance_id.as_str())
                .copied()
                .filter(|(instance, effect)| instance.pack == target.pack && *effect == expected)
        });
        if matched.is_some_and(|(provider, _)| !cyclic_selection(provider)) {
            continue;
        }
        let mut item = obligation(
            consumer,
            imports,
            BindingSource::Import(alias.clone()),
            Some(expected),
            candidates
                .into_iter()
                .flat_map(|map| map.values().copied())
                .filter(|(provider, _)| eligible(provider)),
        );
        if matched.is_some() {
            item.reason = BindingReason::CyclicSelection;
        } else if let Some(target) = selected {
            item.reason = if index
                .instances
                .get(&(scope.clone(), target.instance_id.as_str()))
                .is_none_or(|instance| instance.pack != target.pack)
            {
                BindingReason::StalePin
            } else {
                let offered = candidates.and_then(|map| map.get(target.instance_id.as_str()));
                item.conflicting_fields = conflicts(expected, offered.map(|(_, effect)| *effect));
                BindingReason::IncompatibleSelection
            };
        }
        report(item);
    }
}

fn dependency_obligations(
    releases: &Releases<'_>,
    consumer: &PackInstance,
    imports: &ImportIndex<'_>,
    scope: &ScopeKey,
    imported: &BTreeSet<&str>,
    index: &DiscoveryIndex<'_>,
    eligible: &impl Fn(&PackInstance) -> bool,
) -> Vec<BindingObligation> {
    let Some(Some(release)) = releases.by_digest.get(&consumer.pack.sha256) else {
        return Vec::new();
    };
    let dependencies: BTreeSet<_> = references(release)
        .into_iter()
        .filter(|r| r.kind == ArtifactKind::BusinessPack && r.origin.is_required())
        .map(|r| (r.artifact_id, r.version))
        .collect();
    let mut result = Vec::new();
    for key in dependencies {
        let resolved = releases
            .by_version
            .get(&key)
            .and_then(Option::as_ref)
            .filter(|hash| {
                releases
                    .by_digest
                    .get(*hash)
                    .copied()
                    .flatten()
                    .is_some_and(|pack| scope_conflict(&release.scope, &pack.scope).is_none())
            });
        let Some(hash) = resolved else {
            result.push(obligation(
                consumer,
                imports,
                BindingSource::UnresolvedDependency {
                    artifact_id: key.0,
                    version: key.1,
                },
                None,
                std::iter::empty(),
            ));
            continue;
        };
        if BTreeSet::contains(imported, hash.as_str()) {
            continue;
        }
        let Some(provider) = releases.contracts.get(hash) else {
            continue;
        };
        if provider.offers.is_empty() {
            continue;
        }
        let dependency = BindingSource::Dependency {
            artifact_id: key.0,
            version: key.1,
            sha256: hash.clone(),
        };
        let offers = index
            .by_release
            .get(&(scope.clone(), hash.as_str()))
            .into_iter()
            .flat_map(|map| map.values().copied())
            .filter(|(provider, _)| eligible(provider));
        result.push(obligation(consumer, imports, dependency, None, offers));
    }
    result
}
