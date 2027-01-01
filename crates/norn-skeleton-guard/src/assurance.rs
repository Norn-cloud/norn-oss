use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::Path;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::baseline_shrink::git;
use crate::ci::cache::scan_summaries;
use crate::production_ast::ModuleGraph;
use crate::retirements::Retirements;
use crate::workspace_policy::read;
use crate::{Violation, proofs, route_authz, workspace};

mod callers;
mod contracts;
mod domains;
mod effects;
mod explain;
mod mediation;
mod policy;
mod production;
mod surfaces;

#[cfg(test)]
mod base_tests;
#[cfg(test)]
mod retirement_tests;
#[cfg(test)]
mod tests;

use contracts::Contracts;
pub(crate) use effects::{Effect, effects};
use surfaces::Inventory;

pub(crate) const GUARD: &str = "engine-assurance";
pub(crate) const CONTRACTS: &str = "verification/engine/contracts.toml";
const CORE_LAWS: &[&str] = &[
    "admitted-initial-state",
    "positive-witness",
    "forbidden-journey",
    "eligible-completeness",
    "fair-progress",
    "refinement",
    "observation-equivalence",
    "cross-feature-composition",
];

pub struct JourneySelection<'a> {
    pub entry: &'a str,
    pub profile: &'a str,
    pub observer: &'a str,
}

#[derive(Serialize)]
struct Review {
    policy: policy::Policy,
    requirements_sha256: BTreeMap<&'static str, String>,
    contracts: Contracts,
    production_calls: callers::Index,
    network: domains::Network,
    surfaces: Inventory,
    units: BTreeMap<String, proofs::Scope>,
    findings: Vec<Violation>,
}

pub(crate) fn retirements(root: &Path) -> Result<Retirements, String> {
    if !crate::retirements::present(root, CONTRACTS)? {
        return Ok(Retirements::default());
    }
    Ok(Contracts::parse(&read(&root.join(CONTRACTS))?)?.retired)
}

fn review(root: &Path, graph: &ModuleGraph<'_>, base: Option<&str>) -> Result<Review, String> {
    let policy = policy::Policy::load(root)?;
    let text = read(&root.join(CONTRACTS))?;
    let contracts = Contracts::parse(&text)?;
    let units = proofs::scopes(root)?;
    contracts.validate(root, &units)?;
    let mut findings = Vec::new();
    contracts.layout(&text, &mut findings);
    mediation::check(root, graph, &contracts, &mut findings)?;
    let surfaces = Inventory::scan(root, graph, &mut findings)?;
    surfaces.reconcile(&contracts, &mut findings);
    contracts.remaining(root, &surfaces, &mut findings)?;
    let commit = base
        .map(|name| contracts.compare(root, name, graph, &surfaces, &mut findings))
        .transpose()?;
    if let Some(ref commit) = commit {
        policy.compare(root, commit, &mut findings)?;
    }
    let production_calls = callers::check(root, graph, &contracts, &units, commit.as_deref())?;
    let network =
        domains::Network::load(root, &contracts, &units, commit.as_deref(), &mut findings)?;
    Ok(Review {
        policy,
        requirements_sha256: policy::inputs(root)?,
        production_calls,
        contracts,
        network,
        surfaces,
        units,
        findings,
    })
}

pub(crate) fn check(
    root: &Path,
    graph: &ModuleGraph<'_>,
    base: Option<&str>,
) -> Result<Vec<Violation>, String> {
    Ok(review(root, graph, base)?.findings)
}

fn hash(bytes: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[derive(PartialEq, Eq, Serialize)]
pub struct Binding {
    revision: String,
    tree: String,
    dirty_paths: usize,
    inputs_sha256: String,
    rust: &'static str,
}

pub fn binding(root: &Path) -> Result<Binding, String> {
    let revision = git(root, &["rev-parse", "--verify", "HEAD"])?
        .trim()
        .to_owned();
    let tree = git(root, &["rev-parse", "--verify", "HEAD^{tree}"])?
        .trim()
        .to_owned();
    let mut changed = BTreeMap::new();
    for args in [
        &["diff", "--no-renames", "--name-only", "-z", "HEAD", "--"][..],
        &["ls-files", "-z", "--others", "--exclude-standard"],
    ] {
        for name in git(root, args)?.split_terminator('\0') {
            let path = root.join(name);
            let digest = if path.is_symlink() {
                let target = std::fs::read_link(path).map_err(|e| format!("{name}: {e}"))?;
                Some(format!(
                    "link:{}",
                    hash(target.as_os_str().as_encoded_bytes())
                ))
            } else if path.exists() {
                Some(hash(
                    std::fs::read(path).map_err(|e| format!("{name}: {e}"))?,
                ))
            } else {
                None
            };
            changed.insert(name.to_owned(), digest);
        }
    }
    let inputs_sha256 = hash(proofs::canonical_json(&(&tree, &changed, CORE_LAWS))?);
    Ok(Binding {
        revision,
        tree,
        dirty_paths: changed.len(),
        inputs_sha256,
        rust: crate::TOOLCHAIN,
    })
}

#[derive(Serialize)]
struct Journey<'a> {
    feature: &'a str,
    entry: &'a str,
    profile: &'a str,
    observer: &'a str,
    layers: &'a BTreeSet<String>,
    open_layers: BTreeSet<&'a str>,
    open_links: &'a BTreeSet<String>,
    status: &'static str,
}

#[derive(Serialize)]
struct Evidence<'a> {
    kind: &'static str,
    replay: &'static str,
    result: Option<&'a proofs::UnitReport>,
}

fn evidence<'a>(id: &str, scope: &proofs::Scope, run: Option<&'a proofs::Report>) -> Evidence<'a> {
    let result = run.and_then(|r| r.units.iter().find(|u| u.id == id));
    let kind = match result.map(|r| r.outcome) {
        Some(proofs::Outcome::Proved) if scope.kind == "trace-or-script" => "sampled",
        Some(proofs::Outcome::Proved) => "checked-proof",
        Some(proofs::Outcome::Cached) => "cached-verdict",
        Some(proofs::Outcome::Failed) => "replay-failed",
        Some(proofs::Outcome::Missing) | None => "unknown",
    };
    let replay = if scope.kind == "implementation-contract" {
        "norn-gate assurance --verus --cold --json"
    } else {
        "norn-gate assurance --spock --cold --json"
    };
    Evidence {
        kind,
        replay,
        result,
    }
}

const RELEASE_COMPOSITION: &str = "not-implemented";
const COMPOSITION_LIMIT: &str =
    "Whole-journey proof composition is not implemented. Counts track open requirements.";

#[derive(Serialize)]
struct Report<'a> {
    format: &'static str,
    binding: Binding,
    structural_ok: bool,
    release_composition: &'static str,
    release_ready: bool,
    review: &'a Review,
    required_for_each_journey: &'static [&'static str],
    journeys: Vec<Journey<'a>>,
    proof_units: BTreeMap<&'a str, Evidence<'a>>,
    effects: BTreeMap<&'a Path, &'a [Effect]>,
    unresolved: Vec<String>,
}

fn open_edges(review: &Review) -> Vec<String> {
    let mut open: Vec<_> = review
        .contracts
        .layers
        .iter()
        .map(|(id, l)| format!("{id}: {}", l.gap))
        .collect();
    open.extend(
        review
            .network
            .links
            .keys()
            .map(|id| format!("unproved handoff {id}")),
    );
    for key in &review.surfaces.client_only {
        open.push(format!(
            "client operation without matching route metadata: {key}"
        ));
    }
    for key in &review.surfaces.server_only {
        open.push(format!("route without matching generated operation: {key}"));
    }
    for (entry, path) in &review.surfaces.entries {
        if path == route_authz::TABLE
            && let Some((route, _)) = entry
                .rsplit_once(' ')
                .and_then(|(prefix, _)| prefix.rsplit_once(' '))
            && !review.surfaces.dispatch_sites.contains_key(route)
        {
            open.push(format!("no direct syntactic dispatch witness: {route}"));
        }
    }
    open.extend([
        "Rust syntax inventory excludes opaque macro expansions, indirect dispatch and foreign code",
        "Source profiles need correspondence to the linked binaries, build flags and deployed configuration",
        "Archived SDK operations and legacy transports require separate behavioral and release evidence",
        "Base coverage for existing effect sites is unknown until checked mediation",
        "Conditional Lean theorems require executable correspondence for each journey",
    ].map(str::to_owned));
    open
}

fn route_identity(entry: &str) -> Option<String> {
    let mut parts = entry.split_whitespace();
    let method = parts.next()?;
    let path = parts.next()?;
    if !method.bytes().all(|byte| byte.is_ascii_uppercase()) || !path.starts_with('/') {
        return None;
    }
    Some(format!("{method} {path}"))
}

fn selected_journey<'a>(
    journeys: &'a [Journey<'a>],
    selection: &JourneySelection<'_>,
) -> Result<&'a Journey<'a>, String> {
    let matches: Vec<_> = journeys
        .iter()
        .filter(|journey| {
            let entry_matches = journey.entry == selection.entry
                || route_identity(journey.entry).as_deref() == Some(selection.entry);
            entry_matches
                && journey.profile == selection.profile
                && journey.observer == selection.observer
        })
        .collect();
    let [journey] = matches.as_slice() else {
        return Err(format!(
            "journey selector matched {} rows. Use an exact entry, profile and observer",
            matches.len()
        ));
    };
    Ok(journey)
}

fn candidate_units(
    review: &Review,
    journey: &Journey<'_>,
    run: Option<&proofs::Report>,
) -> Result<Vec<explain::CandidateUnit>, String> {
    let mut unit_ids = BTreeSet::new();
    for domain in journey.layers {
        if let Some(contract) = review.contracts.layers.get(domain) {
            unit_ids.extend(contract.units.iter().cloned());
        }
    }
    unit_ids
        .into_iter()
        .map(|id| {
            let scope = review
                .units
                .get(&id)
                .ok_or_else(|| format!("selected journey references missing proof unit {id}"))?;
            let result = run.and_then(|report| report.units.iter().find(|unit| unit.id == id));
            let status = match result.map(|unit| unit.outcome) {
                Some(proofs::Outcome::Proved) if scope.kind == "trace-or-script" => "sampled",
                Some(proofs::Outcome::Proved) => "checked-proof",
                Some(proofs::Outcome::Cached) => "cached-verdict",
                Some(proofs::Outcome::Failed) => "replay-failed",
                Some(proofs::Outcome::Missing) | None => "not-run",
            };
            Ok(explain::CandidateUnit {
                id,
                evidence: status,
                executable_contracts: scope.executable_names().map(str::to_owned).collect(),
                theorem_statements: scope.theorem_names().map(str::to_owned).collect(),
                relevance: "candidate-unproven",
            })
        })
        .collect()
}

fn open_domains(review: &Review, journey: &Journey<'_>) -> Vec<explain::OpenDomain> {
    journey
        .open_layers
        .iter()
        .filter_map(|name| {
            review
                .contracts
                .layers
                .get(*name)
                .map(|contract| explain::OpenDomain {
                    name: (*name).to_owned(),
                    gap: contract.gap.clone(),
                })
        })
        .collect()
}

fn explain_journey(
    review: &Review,
    source: &Binding,
    journeys: &[Journey<'_>],
    selection: &JourneySelection<'_>,
    run: Option<&proofs::Report>,
) -> Result<explain::JourneyView, String> {
    let journey = selected_journey(journeys, selection)?;
    let feature = review
        .contracts
        .features
        .get(journey.feature)
        .ok_or("selected journey has no feature contract")?;
    let profile = review
        .contracts
        .profiles
        .get(journey.profile)
        .ok_or("selected journey has no host profile")?;
    let route = route_identity(journey.entry);
    let locations: Vec<String> = if let Some(route) = &route {
        review
            .surfaces
            .dispatch_sites
            .get(route)
            .map_or_else(Vec::new, |sites| sites.iter().cloned().collect())
    } else if let Some(declaration) = review.surfaces.entries.get(journey.entry) {
        if let Some(operation) = journey.entry.strip_prefix("sdk ") {
            let path = review
                .surfaces
                .client
                .iter()
                .find_map(|(path, id)| (id == operation).then_some(path))
                .ok_or("SDK operation has no OpenAPI route")?;
            vec![
                format!("{} ({path})", surfaces::OPENAPI),
                format!("{declaration} ({path})"),
            ]
        } else {
            vec![declaration.clone()]
        }
    } else {
        Vec::new()
    };
    let evidence = match (route.is_some(), locations.is_empty()) {
        (true, true) => "no-structural-route-dispatch-witness",
        (true, false) => "structural-route-dispatch-witness",
        (false, true) => "no-structural-entry-inventory-witness",
        (false, false) => "structural-entry-inventory-witness",
    };
    Ok(explain::JourneyView {
        revision: source.revision.clone(),
        dirty_paths: source.dirty_paths,
        identity: explain::Identity {
            feature: journey.feature.to_owned(),
            entry: journey.entry.to_owned(),
            profile: journey.profile.to_owned(),
            observer: journey.observer.to_owned(),
            status: journey.status,
        },
        observer_description: review
            .contracts
            .observers
            .get(journey.observer)
            .ok_or("selected journey has no observer definition")?
            .clone(),
        requirement: explain::Requirement {
            role: feature.role.clone(),
            when: feature.when.clone(),
            success: feature.success.clone(),
            forbidden: feature.forbid.clone(),
        },
        host: explain::Host {
            name: profile.host.clone(),
            target: profile.target.clone(),
            assumptions: profile.assumptions.iter().cloned().collect(),
        },
        dispatch: explain::Dispatch {
            route,
            evidence,
            locations,
        },
        candidate_units: candidate_units(review, journey, run)?,
        open_domains: open_domains(review, journey),
        open_handoffs: journey.open_links.iter().cloned().collect(),
        correspondence: COMPOSITION_LIMIT,
    })
}

fn report<'a>(
    review: &'a Review,
    layers: &'a BTreeMap<&str, BTreeSet<String>>,
    graph: &'a ModuleGraph<'_>,
    binding: Binding,
    run: Option<&'a proofs::Report>,
) -> Result<Report<'a>, String> {
    let mut journeys = Vec::new();
    let contracts = &review.contracts;
    for (feature, f) in &contracts.features {
        let closure = layers
            .get(feature.as_str())
            .ok_or("missing feature closure")?;
        let open_links = review
            .network
            .feature_links
            .get(feature)
            .ok_or("missing handoffs")?;
        for entry in &f.entries {
            for profile in &f.profiles {
                for observer in contracts.observers.keys() {
                    let open_layers = closure
                        .iter()
                        .map(String::as_str)
                        .filter(|layer| {
                            contracts
                                .layers
                                .get(*layer)
                                .is_none_or(|l| !l.gap.is_empty())
                        })
                        .collect::<BTreeSet<_>>();
                    journeys.push(Journey {
                        feature,
                        entry,
                        profile,
                        observer,
                        layers: closure,
                        open_links,
                        status: if open_layers.is_empty() && open_links.is_empty() {
                            "awaiting-composition"
                        } else {
                            "unknown"
                        },
                        open_layers,
                    });
                }
            }
        }
    }
    let proof_units = review
        .units
        .iter()
        .map(|(id, scope)| (id.as_str(), evidence(id, scope, run)))
        .collect();
    let effects = graph
        .production_files()
        .keys()
        .copied()
        .filter_map(|path| {
            let effects = graph.file(path)?.facts.effects.as_slice();
            (!effects.is_empty()).then_some((path, effects))
        })
        .collect();
    let unresolved = open_edges(review);
    let structural_ok = review.findings.is_empty();
    let release_ready = structural_ok
        && !journeys.is_empty()
        && binding.dirty_paths == 0
        && unresolved.is_empty()
        && journeys.iter().all(|j| j.status == "checked-proof")
        && run.is_some_and(|r| {
            r.ok && !r.units.is_empty()
                && r.units.iter().all(|u| u.outcome == proofs::Outcome::Proved)
        });
    Ok(Report {
        format: "norn/engine-assurance@1",
        binding,
        structural_ok,
        release_composition: RELEASE_COMPOSITION,
        release_ready,
        review,
        required_for_each_journey: CORE_LAWS,
        journeys,
        proof_units,
        effects,
        unresolved,
    })
}

impl Report<'_> {
    fn render(&self, out: &mut impl Write) -> io::Result<()> {
        writeln!(
            out,
            "Engine assurance at {} ({} modified paths)",
            self.binding.revision, self.binding.dirty_paths
        )?;
        writeln!(
            out,
            "Proof minimum {}. Review the five promises in verification/engine/PROMISES.md",
            self.review.policy.minimum
        )?;
        writeln!(
            out,
            "Inventory covers {} entries, {} current client operations, {} feature contracts and {} archived client operations",
            self.review.surfaces.entries.len(),
            self.review.surfaces.client.len(),
            self.review.contracts.features.len(),
            self.review.surfaces.legacy_client.len()
        )?;
        writeln!(out, "{COMPOSITION_LIMIT}")?;
        let calls = &self.review.production_calls;
        let linked = calls
            .values()
            .filter(|bindings| !bindings.is_empty())
            .count();
        writeln!(
            out,
            "Production call sites found for {linked}/{} Verus modules (structural evidence only)",
            calls.len()
        )?;
        for (path, _) in calls.iter().filter(|(_, bindings)| bindings.is_empty()) {
            writeln!(out, "  No recorded production caller for {path}")?;
        }
        writeln!(
            out,
            "Checked end-to-end journeys {}/{}. Unresolved dependencies {}",
            self.journeys
                .iter()
                .filter(|row| row.status == "checked-proof")
                .count(),
            self.journeys.len(),
            self.unresolved.len()
        )?;
        self.review.network.render(out)?;
        for (layer, requirement) in &self.review.contracts.layers {
            writeln!(out, "Open at {layer} — {}", requirement.gap)?;
        }
        for finding in &self.review.findings {
            writeln!(out, "{finding}")?;
        }
        for (id, unit) in &self.proof_units {
            if unit.result.is_some() {
                writeln!(out, "{}: {id}", unit.kind)?;
            }
        }
        writeln!(
            out,
            "End-to-end claim ready: {}. See --json for scope and dependencies.",
            self.release_ready
        )
    }
}

pub fn run(
    root: &Path,
    options: &workspace::Options<'_>,
    proof_options: Option<&proofs::Options<'_>>,
    require_complete: bool,
    json: bool,
    selection: Option<&JourneySelection<'_>>,
) -> Result<bool, String> {
    let initial = binding(root)?;
    let (summaries, _) =
        scan_summaries(root, options.cache, None, options.jobs).map_err(|e| e.to_string())?;
    let graph = ModuleGraph::new(&summaries);
    let mut review = review(root, &graph, options.base)?;
    review.findings.extend(route_authz::check(root, &graph));
    let layers = review
        .contracts
        .features
        .iter()
        .map(|(id, f)| Ok((id.as_str(), review.contracts.closure(f)?)))
        .collect::<Result<_, String>>()?;
    let replay = proof_options.map(|p| proofs::run(root, p)).transpose()?;
    if initial != binding(root)? {
        return Err("engine sources changed during assurance run".to_owned());
    }
    let assessment = report(&review, &layers, &graph, initial, replay.as_ref())?;
    let mut out = io::stdout().lock();
    if let Some(selection) = selection {
        let selected = explain_journey(
            &review,
            &assessment.binding,
            &assessment.journeys,
            selection,
            replay.as_ref(),
        )?;
        let rendered = selected.render(json)?;
        out.write_all(rendered.as_bytes())
            .map_err(|error| error.to_string())?;
        return Ok(assessment.structural_ok
            && replay.as_ref().is_none_or(|r| r.ok)
            && (!require_complete || assessment.release_ready));
    }
    if json {
        let json = serde_json::to_string_pretty(&assessment).map_err(|e| e.to_string())?;
        writeln!(out, "{json}").map_err(|e| e.to_string())?;
    } else {
        assessment.render(&mut out).map_err(|e| e.to_string())?;
    }
    Ok(assessment.structural_ok
        && replay.as_ref().is_none_or(|r| r.ok)
        && (!require_complete || assessment.release_ready))
}
