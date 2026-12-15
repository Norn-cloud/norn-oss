//! Domain Model Coverage Observer (expected-vs-hit coverage tracking for packs).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex};

use norn_kernel::authz::{AccessRequest, DenyReason, Pdp, PdpDecision};
use norn_kernel::pack_mbt_support::{LawResponse, Lifecycle, ObjectTypeDef, PdpExplanation};
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest,
    ActionReadTypeAuthzRequest, TypeCatalog,
};

use super::{AdmittedPack, action_call_object_type, lock, object_type_ancestors};

macro_rules! cov_api {
    (hits $($f:ident($($a:ident: $t:ty),*) => |$s:ident| $e:expr;)*) => {
        $(pub fn $f(&mut $s $(, $a: $t)*) { $e })*
    };
    (checks $($f:ident => $msg:literal, |$s:ident| $e:expr;)*) => {
        $(
            /// # Errors
            #[doc = $msg]
            pub fn $f(&$s) -> Result<(), String> { $e }
        )*
    };
}

/// Key for one expected or observed lifecycle transition.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DomainTransition {
    pub object_type: String,
    pub lifecycle: String,
    pub transition: String,
    pub from: String,
    pub to: String,
}

impl DomainTransition {
    pub(crate) fn new(ty: &str, lc: &str, tr: &str, from: &str, to: &str) -> Self {
        Self {
            object_type: ty.into(),
            lifecycle: lc.into(),
            transition: tr.into(),
            from: from.into(),
            to: to.into(),
        }
    }
}

/// Key for one immutable target `(object_type, lifecycle, state)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ImmutableTarget {
    pub object_type: String,
    pub lifecycle: String,
    pub state: String,
}

/// Key for one `AccessIR` rule `(policy_id, rule_id)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PolicyRuleTarget {
    pub policy_id: String,
    pub rule_id: String,
}

/// Expected coverage targets derived mechanically from an [`AdmittedPack`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DomainCoveragePlan {
    pub transitions: BTreeSet<DomainTransition>,
    pub immutable_targets: BTreeSet<ImmutableTarget>,
    pub laws: BTreeSet<String>,
    pub cedar_rules: BTreeSet<PolicyRuleTarget>,
}

impl DomainCoveragePlan {
    /// Builds the expected coverage plan from `pack`'s resolved effective catalog.
    #[must_use]
    pub fn from_pack(pack: &AdmittedPack) -> Self {
        let mut plan = Self::default();
        let extra = [action_call_object_type()];
        let cat = pack.type_catalog(&extra);
        let mk_imm = |ty: &str, lc: &str, st: &str| ImmutableTarget {
            object_type: ty.into(),
            lifecycle: lc.into(),
            state: st.into(),
        };
        for ty in &pack.object_types {
            let name = ty.name.as_str();
            if is_effectively_immutable_with_catalog(pack, &cat, ty) {
                plan.immutable_targets
                    .insert(mk_imm(name, "<object>", "<immutable_object>"));
                continue;
            }
            for lc in cat.lifecycles(&ty.name).into_values() {
                let prop = lc.property.as_str();
                for st in &lc.immutable {
                    plan.immutable_targets.insert(mk_imm(name, prop, st));
                }
                for tr in &lc.transitions {
                    for from in &tr.from {
                        plan.transitions.insert(DomainTransition::new(
                            name,
                            prop,
                            tr.id.as_str(),
                            from,
                            &tr.to,
                        ));
                    }
                }
            }
        }
        let laws = pack
            .laws
            .iter()
            .filter(|l| {
                matches!(
                    l.response,
                    LawResponse::Predicate { .. } | LawResponse::Invariant { .. }
                )
            })
            .map(|l| l.id.clone());
        plan.laws.extend(laws);
        for p in &pack.access_policies {
            for r in &p.rules {
                plan.cedar_rules.insert(PolicyRuleTarget {
                    policy_id: p.policy_id.clone(),
                    rule_id: r.rule_id.clone(),
                });
            }
        }
        plan
    }
}

/// Live domain-model coverage tally collected across an MBT/DST run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DomainCoverage {
    pub transitions: BTreeMap<DomainTransition, u64>,
    pub disallowed_transitions: BTreeMap<DomainTransition, u64>,
    pub immutable_refusals: BTreeMap<ImmutableTarget, u64>,
    pub law_holds: BTreeMap<String, u64>,
    pub law_violations: BTreeMap<String, u64>,
    pub cedar_allows: BTreeMap<PolicyRuleTarget, u64>,
    pub cedar_denies: BTreeMap<PolicyRuleTarget, u64>,
}

fn missing<K: Ord + Clone>(expected: &BTreeSet<K>, seen: &BTreeMap<K, u64>) -> Vec<K> {
    expected
        .iter()
        .filter(|k| !seen.contains_key(*k))
        .cloned()
        .collect()
}

impl DomainCoverage {
    cov_api!(hits
        hit_transition(key: DomainTransition) => |self| bump(&mut self.transitions, key);
        hit_disallowed_transition(key: DomainTransition) => |self| bump(&mut self.disallowed_transitions, key);
        hit_immutable_refusal(ty: impl Into<String>, lc: impl Into<String>, st: impl Into<String>) => |self| bump(&mut self.immutable_refusals, ImmutableTarget { object_type: ty.into(), lifecycle: lc.into(), state: st.into() });
        hit_law_hold(law_id: impl Into<String>) => |self| bump(&mut self.law_holds, law_id.into());
        hit_law_violation(law_id: impl Into<String>) => |self| bump(&mut self.law_violations, law_id.into());
        hit_cedar_allow(pid: impl Into<String>, rid: impl Into<String>) => |self| bump(&mut self.cedar_allows, PolicyRuleTarget { policy_id: pid.into(), rule_id: rid.into() });
        hit_cedar_deny(pid: impl Into<String>, rid: impl Into<String>) => |self| bump(&mut self.cedar_denies, PolicyRuleTarget { policy_id: pid.into(), rule_id: rid.into() });
    );
    pub fn merge(&mut self, other: &Self) {
        merge_counts(&mut self.transitions, &other.transitions);
        merge_counts(
            &mut self.disallowed_transitions,
            &other.disallowed_transitions,
        );
        merge_counts(&mut self.immutable_refusals, &other.immutable_refusals);
        merge_counts(&mut self.law_holds, &other.law_holds);
        merge_counts(&mut self.law_violations, &other.law_violations);
        merge_counts(&mut self.cedar_allows, &other.cedar_allows);
        merge_counts(&mut self.cedar_denies, &other.cedar_denies);
    }
    #[must_use]
    pub fn report(
        &self,
        pack_name: impl Into<String>,
        plan: &DomainCoveragePlan,
    ) -> DomainCoverageReport {
        DomainCoverageReport {
            pack_name: pack_name.into(),
            plan: plan.clone(),
            observed: self.clone(),
            uncovered_transitions: missing(&plan.transitions, &self.transitions),
            uncovered_immutable_refusals: missing(
                &plan.immutable_targets,
                &self.immutable_refusals,
            ),
            uncovered_law_holds: missing(&plan.laws, &self.law_holds),
            uncovered_law_violations: missing(&plan.laws, &self.law_violations),
            uncovered_cedar_allows: missing(&plan.cedar_rules, &self.cedar_allows),
            uncovered_cedar_denies: missing(&plan.cedar_rules, &self.cedar_denies),
        }
    }
}

/// Structured coverage report highlighting hit vs uncovered domain elements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainCoverageReport {
    pub pack_name: String,
    pub plan: DomainCoveragePlan,
    pub observed: DomainCoverage,
    pub uncovered_transitions: Vec<DomainTransition>,
    pub uncovered_immutable_refusals: Vec<ImmutableTarget>,
    pub uncovered_law_holds: Vec<String>,
    pub uncovered_law_violations: Vec<String>,
    pub uncovered_cedar_allows: Vec<PolicyRuleTarget>,
    pub uncovered_cedar_denies: Vec<PolicyRuleTarget>,
}

fn check_single<T: fmt::Debug>(pack: &str, what: &str, miss: &[T]) -> Result<(), String> {
    if miss.is_empty() {
        Ok(())
    } else {
        Err(format!("uncovered {what} in {pack}: {miss:?}"))
    }
}

fn check_pair<T: fmt::Debug>(
    pack: &str,
    what: &str,
    (k1, m1): (&str, &[T]),
    (k2, m2): (&str, &[T]),
) -> Result<(), String> {
    if m1.is_empty() && m2.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "uncovered {what} in {pack}: {k1}={m1:?}, {k2}={m2:?}"
        ))
    }
}

impl DomainCoverageReport {
    cov_api!(checks
        check_transitions_covered => "Returns a diagnostic listing uncovered transitions.", |self| check_single(&self.pack_name, "lifecycle transitions", &self.uncovered_transitions);
        check_immutable_refusals_covered => "Returns a diagnostic listing uncovered immutable targets.", |self| check_single(&self.pack_name, "immutable refusals", &self.uncovered_immutable_refusals);
        check_cedar_covered => "Returns a diagnostic listing uncovered Cedar rules.", |self| check_pair(&self.pack_name, "Cedar rules", ("allow", &self.uncovered_cedar_allows), ("deny", &self.uncovered_cedar_denies));
        check_laws_covered => "Returns a diagnostic listing uncovered laws.", |self| check_pair(&self.pack_name, "laws", ("holds", &self.uncovered_law_holds), ("violated", &self.uncovered_law_violations));
    );
}

impl fmt::Display for DomainCoverageReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (tr, imm) = (
            self.plan.transitions.len(),
            self.plan.immutable_targets.len(),
        );
        let (laws, cedar) = (self.plan.laws.len(), self.plan.cedar_rules.len());
        let hit = |n: usize, u: usize| n.saturating_sub(u);
        writeln!(f, "DomainCoverageReport({})", self.pack_name)?;
        writeln!(
            f,
            "  transitions: {}/{tr} (disallowed refused: {})",
            hit(tr, self.uncovered_transitions.len()),
            self.observed.disallowed_transitions.len()
        )?;
        writeln!(
            f,
            "  immutable refusals: {}/{imm}",
            hit(imm, self.uncovered_immutable_refusals.len())
        )?;
        writeln!(
            f,
            "  laws: holds={}/{laws}, violated={}/{laws}",
            hit(laws, self.uncovered_law_holds.len()),
            hit(laws, self.uncovered_law_violations.len())
        )?;
        writeln!(
            f,
            "  cedar rules: allow={}/{cedar}, deny={}/{cedar}",
            hit(cedar, self.uncovered_cedar_allows.len()),
            hit(cedar, self.uncovered_cedar_denies.len())
        )
    }
}

pub(crate) fn is_effectively_immutable_with_catalog(
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    ty: &ObjectTypeDef,
) -> bool {
    let by_def = object_type_ancestors(pack, ty)
        .into_iter()
        .any(|d| d.immutable);
    by_def
        || catalog.lifecycles(&ty.name).values().any(|lc| {
            lc.transitions.is_empty()
                && !lc.initial.is_empty()
                && lc.initial.iter().all(|s| {
                    lc.immutable.iter().any(|i| i == s) && lc.terminal.iter().any(|t| t == s)
                })
        })
}

type ReadBuilder = Box<
    dyn for<'a> Fn(&ActionReadAuthzRequest<'a>) -> Result<AccessRequest, ActionDenial>
        + Send
        + Sync,
>;
type ReadTypeBuilder = Box<
    dyn for<'a> Fn(&ActionReadTypeAuthzRequest<'a>) -> Result<AccessRequest, ActionDenial>
        + Send
        + Sync,
>;

enum ReadAuthzMode {
    DenyByDefault,
    AllowActionOnlySliceReads,
    Pdp {
        build_read: ReadBuilder,
        build_read_type: ReadTypeBuilder,
    },
}

/// [`ActionAuthorizer`] backed by a real Cedar [`Pdp`] that records allow/deny hits.
pub struct ObservedPdpAuthorizer<F> {
    pdp: Arc<Pdp>,
    build_request: F,
    coverage: Arc<Mutex<DomainCoverage>>,
    deny_rule_hint: Option<PolicyRuleTarget>,
    last_explanation: Mutex<Option<PdpExplanation>>,
    last_read_explanation: Mutex<Option<PdpExplanation>>,
    read_mode: ReadAuthzMode,
}

impl<F: for<'a> Fn(&ActionAuthzRequest<'a>) -> Result<AccessRequest, ActionDenial>>
    ObservedPdpAuthorizer<F>
{
    #[must_use]
    pub fn new(
        pdp: Arc<Pdp>,
        coverage: Arc<Mutex<DomainCoverage>>,
        deny_rule_hint: Option<PolicyRuleTarget>,
        build_request: F,
    ) -> Self {
        Self {
            pdp,
            build_request,
            coverage,
            deny_rule_hint,
            last_explanation: Mutex::new(None),
            last_read_explanation: Mutex::new(None),
            read_mode: ReadAuthzMode::DenyByDefault,
        }
    }
    #[must_use]
    pub fn with_read_authorizers<R, T>(mut self, build_read: R, build_read_type: T) -> Self
    where
        R: for<'a> Fn(&ActionReadAuthzRequest<'a>) -> Result<AccessRequest, ActionDenial>
            + Send
            + Sync
            + 'static,
        T: for<'a> Fn(&ActionReadTypeAuthzRequest<'a>) -> Result<AccessRequest, ActionDenial>
            + Send
            + Sync
            + 'static,
    {
        self.read_mode = ReadAuthzMode::Pdp {
            build_read: Box::new(build_read),
            build_read_type: Box::new(build_read_type),
        };
        self
    }
    #[must_use]
    pub fn allow_action_only_slice_reads(mut self) -> Self {
        self.read_mode = ReadAuthzMode::AllowActionOnlySliceReads;
        self
    }
    #[must_use]
    pub fn last_explanation(&self) -> Option<PdpExplanation> {
        lock(&self.last_explanation).clone()
    }
    #[must_use]
    pub fn last_read_explanation(&self) -> Option<PdpExplanation> {
        lock(&self.last_read_explanation).clone()
    }

    fn evaluate_pdp(
        &self,
        req: &AccessRequest,
        hint: Option<&PolicyRuleTarget>,
        fallback: &str,
        is_read: bool,
    ) -> PdpDecision {
        let exp = self.pdp.explain(req);
        let slot = if is_read {
            &self.last_read_explanation
        } else {
            &self.last_explanation
        };
        *lock(slot) = Some(exp.clone());
        let mut cov = lock(&self.coverage);
        match exp.decision {
            PdpDecision::Allow => {
                for d in &exp.determining_policies {
                    if let (Some(p), Some(r)) = (&d.policy_id, &d.rule_id) {
                        cov.hit_cedar_allow(p.clone(), r.clone());
                    }
                }
            }
            PdpDecision::Deny(DenyReason::Access) => match hint {
                Some(h) => cov.hit_cedar_deny(h.policy_id.clone(), h.rule_id.clone()),
                None => cov.hit_cedar_deny(fallback.to_owned(), DenyReason::Access.code()),
            },
            PdpDecision::Deny(_) => {}
        }
        exp.decision
    }
    fn eval_read(&self, req: &AccessRequest) -> Result<(), ActionDenial> {
        match self.evaluate_pdp(req, None, req.action_id(), true) {
            PdpDecision::Allow => Ok(()),
            PdpDecision::Deny(_) => Err(ActionDenial::Invisible),
        }
    }
}

impl<F: for<'a> Fn(&ActionAuthzRequest<'a>) -> Result<AccessRequest, ActionDenial>> ActionAuthorizer
    for ObservedPdpAuthorizer<F>
{
    fn authorize(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        let req = (self.build_request)(request)?;
        match self.evaluate_pdp(
            &req,
            self.deny_rule_hint.as_ref(),
            &request.action.action_id,
            false,
        ) {
            PdpDecision::Allow => Ok(()),
            PdpDecision::Deny(r) => Err(ActionDenial::Forbidden {
                reason: r.code().to_owned(),
            }),
        }
    }
    fn authorize_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        match &self.read_mode {
            ReadAuthzMode::DenyByDefault => Err(ActionDenial::Invisible),
            ReadAuthzMode::AllowActionOnlySliceReads => Ok(()),
            ReadAuthzMode::Pdp { build_read, .. } => self.eval_read(&build_read(request)?),
        }
    }
    fn authorize_read_type(
        &self,
        request: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        match &self.read_mode {
            ReadAuthzMode::DenyByDefault => Err(ActionDenial::Invisible),
            ReadAuthzMode::AllowActionOnlySliceReads => Ok(()),
            ReadAuthzMode::Pdp {
                build_read_type, ..
            } => self.eval_read(&build_read_type(request)?),
        }
    }
}

pub(crate) fn distinct_lifecycle_state(lc: &Lifecycle, current: &str) -> String {
    lc.initial
        .iter()
        .chain(&lc.terminal)
        .chain(lc.transitions.iter().map(|t| &t.to))
        .chain(lc.transitions.iter().flat_map(|t| &t.from))
        .find(|s| s.as_str() != current)
        .cloned()
        .unwrap_or_else(|| format!("{current}_illegal"))
}

fn bump<K: Ord>(map: &mut BTreeMap<K, u64>, key: K) {
    let slot = map.entry(key).or_insert(0);
    *slot = slot.saturating_add(1);
}

fn merge_counts<K: Ord + Clone>(dst: &mut BTreeMap<K, u64>, src: &BTreeMap<K, u64>) {
    for (k, v) in src {
        let slot = dst.entry(k.clone()).or_insert(0);
        *slot = slot.saturating_add(*v);
    }
}
