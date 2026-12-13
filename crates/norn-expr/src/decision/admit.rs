//! Loading an admitted `RuleIR` v2 decision and its sub-decision closure into
//! the typed Core decision graph engine.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use norn_ir::jdm::JdmNode;
use norn_ir::{RuleContractV2, RuleRoot, RuntimeObject};

use crate::Value;

use super::compile::{decision_graph, fold_policies, graph_content, refuse_nested_folds};
use super::contract::{decide_input, decide_output, defaults};
use super::engine::{Decision, Loader};
use super::schema::Schema;
use super::{AdmissionError, DecisionError, TypedEvent, ValidatedSlice};

/// Engine identity for the typed `norn-core` decision graph evaluator.
pub const ENGINE_TAG: &str = "norn-core-decision/1";

/// The deepest sub-decision nesting the Norn profile admits (a graph that
/// calls a sub-decision that calls another is depth 2). Mirrors
/// `norn_checker::jdm_profile::MAX_SUB_DECISION_DEPTH`, which owns the bound.
pub const MAX_SUB_DECISION_DEPTH: usize = 3;

/// The most distinct sub-decision graphs a closure may hold (the root
/// excluded). Mirrors `norn_checker::jdm_profile::MAX_SUB_DECISION_CLOSURE`.
pub const MAX_SUB_DECISION_CLOSURE: usize = 16;

/// The engine's sub-decision depth limit: the root runs at iteration 0, so
/// the deepest admitted sub-decision runs at [`MAX_SUB_DECISION_DEPTH`].
pub(crate) const ENGINE_MAX_DEPTH: u8 = 4;

/// The admission context a decision is bound to. Both are opaque identities
/// computed by admission (`norn-checker`), carried so a decision result can
/// be attributed to exactly the profile and environment it ran under.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DecisionBinding {
    /// The expression/JDM profile identity.
    pub profile_id: String,
    /// Content hash of the type environment the decision was admitted in.
    pub environment_hash: String,
}

/// Static worst-case fuel bound and content-addressed semantics digest for one
/// admitted typed Core program in a decision graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuelBound {
    /// Positive static worst-case fuel units derived by `norn_core::admit_core`.
    pub units: u64,
    /// 64-hex Norn1 digest over engine tag, core fuel semantics, canonical Core
    /// program digest, bound tzdb digest, and fuel bound.
    pub semantics: String,
}

/// Fuel evidence for one admitted typed Core program in a decision graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssignmentFuel {
    /// Graph node id owning the program.
    pub node: String,
    /// Assignment key, `row_id:col_id` table coordinate, switch statement id, or
    /// `orderedFold.initial`.
    pub key: String,
    /// 64-hex Norn1 digest of the canonical typed
    /// [`CoreProgram`](norn_ir::v2::core::CoreProgram).
    pub program_digest: String,
    /// Static worst-case fuel bound and semantics identity.
    pub fuel: FuelBound,
}

/// A `RuleIR` v2 `decide` graph with its exact sub-decision closure, loaded
/// into the typed Core graph engine and ready to evaluate.
///
/// Built by [`AdmittedDecision::admit`] from rules `norn-checker` has
/// admitted. The evaluator re-checks what it relies on (fail closed): the
/// graph is `RuleIR` v2 under the Norn profile (no `functionNode` or
/// `customNode`, no imports, no node-level schemas), the root implements the
/// `decide` contract and every other graph `sub_decision`, the closure is
/// exactly the reachable sub-decisions within the profile bounds, every
/// executable slot holds an admitted typed `CoreProgram` within the decide
/// fuel budget and graph read scope, every `inputField` / `inputs[].field` is
/// a strict dotted path, and the schemas are the closed dialect.
#[derive(Clone, Debug)]
pub struct AdmittedDecision {
    assignment_fuel: Vec<AssignmentFuel>,
    rule_id: String,
    binding: DecisionBinding,
    pub(crate) tzdb_sha256: String,
    decision: Decision,
    pub(crate) slice_schema: Arc<Schema>,
    event_schema: Arc<Schema>,
    principal: Option<super::principal::PrincipalContract>,
    output_schema: Schema,
    defaults: BTreeMap<String, Value>,
}

/// Maximum compiled decisions retained in the process cache before eviction.
const DECISION_CACHE_CAP: usize = 256;

static COMPILED_DECISIONS: AtomicU64 = AtomicU64::new(0);

fn decision_cache() -> &'static Mutex<BTreeMap<String, AdmittedDecision>> {
    static CACHE: OnceLock<Mutex<BTreeMap<String, AdmittedDecision>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn cache_key(
    root: &RuleRoot,
    sub_decisions: &BTreeMap<String, RuleRoot>,
    binding: &DecisionBinding,
    exact_defaults: Option<&RuntimeObject>,
    tzdb_sha256: &str,
) -> Option<String> {
    norn_ir::canonical::domain_hash_hex(
        b"norn.decisions.admit.cache/2\0",
        &(
            ENGINE_TAG,
            &binding.profile_id,
            &binding.environment_hash,
            tzdb_sha256,
            root,
            sub_decisions,
            exact_defaults,
        ),
    )
    .ok()
}

impl AdmittedDecision {
    /// Total number of Core decision graphs admitted by this process (cache
    /// hits do not increment this counter).
    #[must_use]
    pub fn compiled_count() -> u64 {
        COMPILED_DECISIONS.load(Ordering::Relaxed)
    }

    /// [`Self::admit_with_defaults`] against an explicit versioned
    /// [`TzdbBundle`](crate::temporal::TzdbBundle).
    ///
    /// Admitted decisions are cached by pinned `(rule, sub_decisions, binding,
    /// defaults, tzdb_digest)` so steady-state evaluations avoid redundant
    /// Core program admission.
    ///
    /// # Errors
    ///
    /// As [`Self::admit_with_defaults`].
    pub fn admit_with_defaults_in(
        root: &RuleRoot,
        sub_decisions: &BTreeMap<String, RuleRoot>,
        binding: DecisionBinding,
        exact_defaults: Option<&RuntimeObject>,
        tzdb: &crate::temporal::TzdbBundle,
    ) -> Result<Self, AdmissionError> {
        let key = cache_key(root, sub_decisions, &binding, exact_defaults, tzdb.sha256());
        if let Some(ref key) = key
            && let Ok(cache) = decision_cache().lock()
            && let Some(admitted) = cache.get(key)
        {
            return Ok(admitted.clone());
        }
        let admitted = Self::admit_with_defaults_in_uncached(
            root,
            sub_decisions,
            binding,
            exact_defaults,
            tzdb,
        )?;
        COMPILED_DECISIONS.fetch_add(1, Ordering::Relaxed);
        if let Some(key) = key
            && let Ok(mut cache) = decision_cache().lock()
        {
            if cache.len() >= DECISION_CACHE_CAP {
                cache.clear();
            }
            cache.insert(key, admitted.clone());
        }
        Ok(admitted)
    }

    fn admit_with_defaults_in_uncached(
        root: &RuleRoot,
        sub_decisions: &BTreeMap<String, RuleRoot>,
        binding: DecisionBinding,
        exact_defaults: Option<&RuntimeObject>,
        tzdb: &crate::temporal::TzdbBundle,
    ) -> Result<Self, AdmissionError> {
        let tzdb_sha256 = tzdb.sha256();
        let root_graph = decision_graph(root, RuleContractV2::Decide)?;
        let (slice_schema, event_schema, principal_schema) = decide_input(root)?;
        let principal = super::principal::PrincipalContract::admit(root, principal_schema)?;
        let output_schema = decide_output(root)?;
        let defaults = defaults(root, &output_schema, exact_defaults)?;

        let mut loader = Loader::new();
        let mut loaded_keys = BTreeSet::new();
        let mut contracts = super::step::StepContracts::default();
        let mut assignment_fuel = Vec::new();
        let mut expanded: BTreeMap<&str, usize> = BTreeMap::new();
        let mut checked = BTreeMap::new();
        let mut stack = vec![(root.rule_id.as_str(), root_graph, 0_usize)];

        while let Some((rule_id, graph, depth)) = stack.pop() {
            for node in &graph.nodes {
                let JdmNode::DecisionNode { content, .. } = node else {
                    continue;
                };
                let key = content.key.as_str();
                let child_depth = depth.saturating_add(1);
                let sub = sub_decisions.get(key).ok_or_else(|| {
                    AdmissionError::UnresolvedSubDecision {
                        rule_id: rule_id.to_owned(),
                        key: key.to_owned(),
                    }
                })?;
                let sub_graph = decision_graph(sub, RuleContractV2::SubDecision)?;
                if let Some(fold) = &content.ordered_fold {
                    refuse_nested_folds(key, sub, sub_decisions, 0, &mut checked)?;
                    contracts.insert_fold(key, sub, fold)?;
                }
                if expanded.get(key).is_some_and(|seen| *seen >= child_depth) {
                    continue;
                }
                expanded.insert(key, child_depth);
                if child_depth > MAX_SUB_DECISION_DEPTH {
                    return Err(AdmissionError::SubDecisionBound {
                        depth: child_depth,
                        size: loaded_keys.len(),
                    });
                }
                if loaded_keys.insert(key) {
                    contracts.insert_helper(key, sub)?;
                    if loaded_keys.len() > MAX_SUB_DECISION_CLOSURE {
                        return Err(AdmissionError::SubDecisionBound {
                            depth: child_depth,
                            size: loaded_keys.len(),
                        });
                    }
                    let sub_compiled = graph_content(
                        sub,
                        sub_graph,
                        sub_decisions,
                        false,
                        tzdb_sha256,
                        &mut assignment_fuel,
                    )?;
                    loader.insert(key.to_owned(), Arc::new(sub_compiled));
                }
                stack.push((sub.rule_id.as_str(), sub_graph, child_depth));
            }
        }

        if let Some(unused) = sub_decisions
            .keys()
            .find(|key| !loaded_keys.contains(key.as_str()))
        {
            return Err(AdmissionError::UnusedSubDecision {
                key: unused.clone(),
            });
        }

        let content = graph_content(
            root,
            root_graph,
            sub_decisions,
            true,
            tzdb_sha256,
            &mut assignment_fuel,
        )?;
        let loader = Arc::new(loader);
        let policies = fold_policies(root, sub_decisions, &loader, contracts, tzdb_sha256)?;
        Ok(Self {
            assignment_fuel,
            rule_id: root.rule_id.clone(),
            binding,
            tzdb_sha256: tzdb_sha256.to_owned(),
            decision: Decision::new(Arc::new(content), loader, policies),
            slice_schema: Arc::new(slice_schema),
            event_schema: Arc::new(event_schema),
            principal,
            output_schema,
            defaults,
        })
    }

    /// Fuel evidence for admitted typed Core programs in this decision graph.
    /// Graph traversal, helper boundary, and fold costs are residual and
    /// metered against the same shared evaluation budget.
    #[must_use]
    pub fn assignment_fuel(&self) -> &[AssignmentFuel] {
        &self.assignment_fuel
    }

    /// The root rule's id.
    #[must_use]
    pub fn rule_id(&self) -> &str {
        &self.rule_id
    }

    /// The admission context this decision is bound to.
    #[must_use]
    pub const fn binding(&self) -> &DecisionBinding {
        &self.binding
    }

    /// The engine tag ([`ENGINE_TAG`]).
    #[must_use]
    pub const fn engine_tag(&self) -> &'static str {
        ENGINE_TAG
    }

    /// Validates `slice` against the decide input schema's `slice` record.
    ///
    /// # Errors
    ///
    /// [`DecisionError::InputSchema`] when it does not conform.
    pub fn validate_slice(&self, slice: Value) -> Result<ValidatedSlice, DecisionError> {
        check_input(&self.slice_schema, "slice", &slice)?;
        Ok(ValidatedSlice {
            rule_id: self.rule_id.clone(),
            schema: Arc::clone(&self.slice_schema),
            value: slice,
        })
    }

    /// Validates `event` against the decide input schema's `event` record.
    ///
    /// # Errors
    ///
    /// [`DecisionError::InputSchema`] when it does not conform.
    pub fn type_event(&self, event: Value) -> Result<TypedEvent, DecisionError> {
        check_input(&self.event_schema, "event", &event)?;
        Ok(TypedEvent {
            rule_id: self.rule_id.clone(),
            schema: Arc::clone(&self.event_schema),
            value: event,
            principal: None,
        })
    }

    /// PRINCIPAL-INPUT-1: the declared principal inputs and their record.
    pub(crate) const fn principal_contract(&self) -> Option<&super::principal::PrincipalContract> {
        self.principal.as_ref()
    }

    /// Whether `event` was validated for this decision's event schema.
    pub(crate) fn accepts_event(&self, event: &TypedEvent) -> bool {
        event.rule_id == self.rule_id
            && (Arc::ptr_eq(&event.schema, &self.event_schema) || event.schema == self.event_schema)
    }

    /// Whether `slice` and `event` were validated for this decision: the same
    /// rule and identical input schemas (an input validated under another
    /// version of the rule is not accepted).
    pub(crate) fn accepts(&self, slice: &ValidatedSlice, event: &TypedEvent) -> bool {
        let principal_matches = match (&event.principal, &self.principal) {
            (None, _) => true,
            (Some((bound, _)), Some(contract)) => {
                Arc::ptr_eq(bound, contract.schema()) || bound == contract.schema()
            }
            (Some(_), None) => false,
        };
        slice.rule_id == self.rule_id
            && (Arc::ptr_eq(&slice.schema, &self.slice_schema) || slice.schema == self.slice_schema)
            && self.accepts_event(event)
            && principal_matches
    }

    pub(crate) const fn decision(&self) -> &Decision {
        &self.decision
    }

    pub(crate) const fn output_schema(&self) -> &Schema {
        &self.output_schema
    }

    pub(crate) const fn defaults(&self) -> &BTreeMap<String, Value> {
        &self.defaults
    }
}

fn check_input(schema: &Schema, member: &'static str, value: &Value) -> Result<(), DecisionError> {
    schema
        .check(value, member)
        .map_err(|violation| DecisionError::InputSchema {
            member,
            path: violation.path,
            reason: violation.reason,
        })
}
