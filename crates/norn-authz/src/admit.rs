#![doc = " T2 policy admission: parse and strictly validate compiled policies against"]
#![doc = " the composed schema."]
#![doc = ""]
#![doc = " Only policies compiled from `AccessIR` are admitted: admission is"]
#![doc = " crate-private, so hand-written Cedar cannot bypass the mandatory scope"]
#![doc = " conjunct."]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use cedar_policy::{Policy, PolicyId, PolicySet, ValidationMode, Validator};

use crate::base::AuthzSchema;
use crate::diag::{AuthzCode, AuthzDiagnostic, AuthzError};
use crate::narrow::SchemaNarrower;

const NARROW_VALIDATION_THRESHOLD: usize = 4;

#[doc = " One compiled Cedar policy: its id and source text."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledPolicy {
    pub(crate) id: String,
    #[doc = " Source `AccessIR` policy identity. Kept separately because Cedar ids"]
    #[doc = " combine this with the rule id and the source ids need not be splittable."]
    pub(crate) source_policy_id: String,
    #[doc = " Source `AccessIR` rule identity."]
    pub(crate) source_rule_id: String,
    #[doc = " Cedar resource entity type pinned in the policy head."]
    pub(crate) resource_type: String,
    #[doc = " `AccessIR` action ids pinned in the policy head."]
    pub(crate) actions: Vec<String>,
    pub(crate) text: String,
    #[doc = " Validation-only policy pinning the three `scope` types to"]
    #[doc = " `Norn::Scope`; never admitted."]
    pub(crate) scope_probe: String,
    #[doc = " Whether this generated policy reads the PDP-owned relationship signal."]
    pub(crate) uses_entitlements: bool,
}

impl CompiledPolicy {
    #[allow(clippy::too_many_arguments, reason = "compiled policy sink")]
    pub(crate) fn record(
        id: String,
        source_policy_id: &str,
        source_rule_id: &str,
        actions: &[String],
        lowered: (String, String, String),
        uses_entitlements: bool,
        rule_diagnostics: Vec<AuthzDiagnostic>,
        compiled: &mut Vec<Self>,
        diagnostics: &mut Vec<AuthzDiagnostic>,
    ) {
        if rule_diagnostics.is_empty() {
            let (text, scope_probe, resource_type) = lowered;
            compiled.push(Self {
                id,
                source_policy_id: source_policy_id.to_owned(),
                source_rule_id: source_rule_id.to_owned(),
                resource_type,
                actions: actions.to_vec(),
                text,
                scope_probe,
                uses_entitlements,
            });
        } else {
            diagnostics.extend(
                rule_diagnostics
                    .into_iter()
                    .map(|diagnostic| diagnostic.for_policy(id.as_str())),
            );
        }
    }
}

#[doc = " Compact metadata retained per admitted policy after validation completes."]
#[doc = " Drops `text`, `scope_probe`, `resource_type`, and `actions`."]
#[derive(Debug)]
struct AdmittedPolicyMeta {
    id: Arc<str>,
    source_policy_id: Arc<str>,
    source_rule_id: Arc<str>,
}

#[derive(Debug)]
struct ValidatedPolicySetInner {
    policies: Vec<AdmittedPolicyMeta>,
    policy_positions: HashMap<Arc<str>, usize>,
    set: PolicySet,
    schema: Arc<crate::base::RuntimeAuthzSchema>,
    uses_entitlements: bool,
}

#[doc = " A policy set that parsed and passed strict Cedar validation against an"]
#[doc = " [`AuthzSchema`] with no errors and no warnings."]
#[doc = ""]
#[doc = " This is the input the kernel PDP evaluates; the runtime schema it"]
#[doc = " was validated against travels with it so request validation uses the same"]
#[doc = " schema while dropping admission-only validator and narrower state."]
#[doc = " Policies keep compile order. Cloning is O(1) via shared ownership."]
#[derive(Debug, Clone)]
pub struct ValidatedPolicySet {
    inner: Arc<ValidatedPolicySetInner>,
}

impl ValidatedPolicySet {
    #[doc = " Number of policies."]
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.policies.len()
    }

    #[doc = " Whether the set is empty. An empty set denies every request."]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.policies.is_empty()
    }

    #[doc = " Policy ids in compile order."]
    pub fn policy_ids(&self) -> impl Iterator<Item = &str> {
        self.inner.policies.iter().map(|policy| policy.id.as_ref())
    }

    #[doc = " Source `AccessIR` identities for one exact Cedar policy id."]
    pub(crate) fn source_ids(&self, cedar_policy_id: &str) -> Option<(&str, &str)> {
        let policy = self
            .inner
            .policies
            .get(*self.inner.policy_positions.get(cedar_policy_id)?)?;
        Some((
            policy.source_policy_id.as_ref(),
            policy.source_rule_id.as_ref(),
        ))
    }

    #[doc = " The whole set as Cedar source text, in compile order, one blank line"]
    #[doc = " between policies. Deterministic; used for goldens and receipts."]
    #[must_use]
    pub fn to_cedar(&self) -> String {
        let texts: Vec<String> = self
            .inner
            .policies
            .iter()
            .filter_map(|policy| {
                self.inner
                    .set
                    .policy(&PolicyId::new(policy.id.as_ref()))
                    .map(ToString::to_string)
            })
            .collect();
        texts.join("\n")
    }

    pub(crate) fn cedar_policies(&self) -> &PolicySet {
        &self.inner.set
    }

    pub(crate) fn schema(&self) -> &crate::base::RuntimeAuthzSchema {
        &self.inner.schema
    }

    pub(crate) fn uses_entitlements(&self) -> bool {
        self.inner.uses_entitlements
    }
}

fn parse_policy_into(
    set: &mut PolicySet,
    id: &str,
    text: &str,
    parsed_out: Option<&mut Vec<Policy>>,
    diagnostics: &mut Vec<AuthzDiagnostic>,
) {
    match Policy::parse(Some(PolicyId::new(id)), text) {
        Ok(parsed) => {
            let added = if let Some(out) = parsed_out {
                let res = set.add(parsed.clone());
                if res.is_ok() {
                    out.push(parsed);
                }
                res
            } else {
                set.add(parsed)
            };
            if let Err(error) = added {
                diagnostics.push(
                    AuthzDiagnostic::new(AuthzCode::AccessRuleDuplicate, error.to_string())
                        .for_policy(id),
                );
            }
        }
        Err(error) => diagnostics
            .push(AuthzDiagnostic::new(AuthzCode::PolicyParse, error.to_string()).for_policy(id)),
    }
}

#[doc = " Parse every compiled policy, then validate the set in strict mode. Every"]
#[doc = " finding is collected; any finding rejects the whole set."]
pub(crate) fn admit(
    schema: &AuthzSchema,
    policies: Vec<CompiledPolicy>,
) -> Result<ValidatedPolicySet, AuthzError> {
    let mut diagnostics = Vec::new();
    let mut set = PolicySet::new();
    let narrower = (policies.len() > NARROW_VALIDATION_THRESHOLD)
        .then(|| schema.narrower())
        .flatten();
    let mut parsed_policies = Vec::with_capacity(if narrower.is_some() {
        policies.len()
    } else {
        0
    });
    for policy in &policies {
        parse_policy_into(
            &mut set,
            &policy.id,
            &policy.text,
            narrower.is_some().then_some(&mut parsed_policies),
            &mut diagnostics,
        );
    }
    if !diagnostics.is_empty() {
        return Err(AuthzError::new(diagnostics));
    }

    if let Some(narrower) = narrower {
        validate_narrowed(
            schema,
            narrower,
            &policies,
            &parsed_policies,
            &mut diagnostics,
        )?;
    } else {
        validate_full(schema, &policies, &set, &mut diagnostics)?;
    }

    let uses_entitlements = policies.iter().any(|policy| policy.uses_entitlements);
    let mut compact_policies = Vec::with_capacity(policies.len());
    let mut policy_positions = HashMap::with_capacity(policies.len());
    for (position, policy) in policies.into_iter().enumerate() {
        let id: Arc<str> = Arc::from(policy.id);
        policy_positions.insert(Arc::clone(&id), position);
        compact_policies.push(AdmittedPolicyMeta {
            id,
            source_policy_id: Arc::from(policy.source_policy_id),
            source_rule_id: Arc::from(policy.source_rule_id),
        });
    }
    Ok(ValidatedPolicySet {
        inner: Arc::new(ValidatedPolicySetInner {
            policies: compact_policies,
            policy_positions,
            set,
            schema: schema.runtime(),
            uses_entitlements,
        }),
    })
}

fn validate_full(
    schema: &AuthzSchema,
    policies: &[CompiledPolicy],
    set: &PolicySet,
    diagnostics: &mut Vec<AuthzDiagnostic>,
) -> Result<(), AuthzError> {
    let validator = schema.validator();
    collect_policy_findings(
        &validator.validate(set, ValidationMode::Strict),
        diagnostics,
    );
    if !diagnostics.is_empty() {
        sort_diagnostics(diagnostics);
        return Err(AuthzError::new(std::mem::take(diagnostics)));
    }
    validate_probes_against(validator, policies.iter(), diagnostics)?;
    Ok(())
}

fn validate_narrowed(
    schema: &AuthzSchema,
    narrower: &SchemaNarrower,
    policies: &[CompiledPolicy],
    parsed_policies: &[Policy],
    diagnostics: &mut Vec<AuthzDiagnostic>,
) -> Result<(), AuthzError> {
    let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut id_to_index: HashMap<&str, usize> = HashMap::with_capacity(policies.len());
    for (index, policy) in policies.iter().enumerate() {
        groups
            .entry(policy.resource_type.as_str())
            .or_default()
            .push(index);
        id_to_index.insert(policy.id.as_str(), index);
    }

    let mut full_policy_indices: BTreeSet<usize> = BTreeSet::new();
    let mut full_probe_indices: BTreeSet<usize> = BTreeSet::new();

    for (resource_type, indices) in groups {
        validate_narrowed_group(
            narrower,
            resource_type,
            &indices,
            policies,
            parsed_policies,
            &id_to_index,
            &mut full_policy_indices,
            &mut full_probe_indices,
        );
    }

    if !full_policy_indices.is_empty() {
        let mut subset = PolicySet::new();
        for index in full_policy_indices {
            if let Some(parsed) = parsed_policies.get(index)
                && let Err(error) = subset.add(parsed.clone())
                && let Some(policy) = policies.get(index)
            {
                diagnostics.push(
                    AuthzDiagnostic::new(AuthzCode::AccessRuleDuplicate, error.to_string())
                        .for_policy(&policy.id),
                );
            }
        }
        collect_policy_findings(
            &schema.validator().validate(&subset, ValidationMode::Strict),
            diagnostics,
        );
    }
    if !diagnostics.is_empty() {
        sort_diagnostics(diagnostics);
        return Err(AuthzError::new(std::mem::take(diagnostics)));
    }

    if !full_probe_indices.is_empty() {
        validate_probes_against(
            schema.validator(),
            full_probe_indices
                .iter()
                .filter_map(|&index| policies.get(index)),
            diagnostics,
        )?;
    }
    Ok(())
}

#[allow(
    clippy::too_many_arguments,
    reason = "internal per-resource-type validation helper"
)]
fn validate_narrowed_group(
    narrower: &SchemaNarrower,
    resource_type: &str,
    indices: &[usize],
    policies: &[CompiledPolicy],
    parsed_policies: &[Policy],
    id_to_index: &HashMap<&str, usize>,
    full_policy_indices: &mut BTreeSet<usize>,
    full_probe_indices: &mut BTreeSet<usize>,
) {
    let actions: BTreeSet<&str> = indices
        .iter()
        .filter_map(|&index| policies.get(index))
        .flat_map(|policy| policy.actions.iter().map(String::as_str))
        .collect();
    let Some(narrow_schema) = narrower.narrow_schema(resource_type, &actions) else {
        full_policy_indices.extend(indices.iter().copied());
        full_probe_indices.extend(indices.iter().copied());
        return;
    };

    let mut group_set = PolicySet::new();
    for &index in indices {
        if let Some(parsed) = parsed_policies.get(index)
            && group_set.add(parsed.clone()).is_err()
        {
            full_policy_indices.insert(index);
        }
    }
    let validator = Validator::new(narrow_schema);
    let result = validator.validate(&group_set, ValidationMode::Strict);
    for pid in result
        .validation_errors()
        .map(|error| AsRef::<str>::as_ref(error.policy_id()))
        .chain(
            result
                .validation_warnings()
                .map(|warning| AsRef::<str>::as_ref(warning.policy_id())),
        )
    {
        if let Some(&index) = id_to_index.get(pid) {
            full_policy_indices.insert(index);
        }
    }

    let mut unique_probes: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for &index in indices {
        if let Some(policy) = policies.get(index) {
            unique_probes
                .entry(policy.scope_probe.as_str())
                .or_default()
                .push(index);
        }
    }
    let mut group_probes = PolicySet::new();
    let mut probe_id_to_indices: HashMap<&str, Vec<usize>> =
        HashMap::with_capacity(unique_probes.len());
    for (probe_text, group_indices) in unique_probes {
        let Some(&first) = group_indices.first() else {
            continue;
        };
        let Some(policy) = policies.get(first) else {
            continue;
        };
        if let Ok(parsed) = Policy::parse(Some(PolicyId::new(&policy.id)), probe_text)
            && group_probes.add(parsed).is_ok()
        {
            probe_id_to_indices.insert(policy.id.as_str(), group_indices);
        } else {
            full_probe_indices.extend(group_indices);
        }
    }
    let probe_result = validator.validate(&group_probes, ValidationMode::Strict);
    for error in probe_result.validation_errors() {
        let pid: &str = error.policy_id().as_ref();
        if let Some(group_indices) = probe_id_to_indices.get(pid) {
            full_probe_indices.extend(group_indices.iter().copied());
        }
    }
}

fn collect_policy_findings(
    result: &cedar_policy::ValidationResult,
    diagnostics: &mut Vec<AuthzDiagnostic>,
) {
    for error in result.validation_errors() {
        diagnostics.push(
            AuthzDiagnostic::new(AuthzCode::PolicyInvalid, error.to_string())
                .for_policy(error.policy_id().to_string()),
        );
    }
    for warning in result.validation_warnings() {
        diagnostics.push(
            AuthzDiagnostic::new(AuthzCode::PolicyLint, warning.to_string())
                .for_policy(warning.policy_id().to_string()),
        );
    }
}

fn validate_probes_against<'a>(
    validator: &Validator,
    policies: impl Iterator<Item = &'a CompiledPolicy>,
    diagnostics: &mut Vec<AuthzDiagnostic>,
) -> Result<(), AuthzError> {
    let mut unique_probes: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for policy in policies {
        unique_probes
            .entry(policy.scope_probe.as_str())
            .or_default()
            .push(policy.id.as_str());
    }
    let mut probes = PolicySet::new();
    let mut probe_groups: HashMap<&str, Vec<&str>> = HashMap::with_capacity(unique_probes.len());
    for (probe_text, policy_ids) in unique_probes {
        let Some(&first_id) = policy_ids.first() else {
            continue;
        };
        match Policy::parse(Some(PolicyId::new(first_id)), probe_text) {
            Ok(parsed) => {
                if let Err(error) = probes.add(parsed) {
                    let message = error.to_string();
                    for id in policy_ids {
                        diagnostics.push(
                            AuthzDiagnostic::new(AuthzCode::AccessRuleDuplicate, message.clone())
                                .for_policy(id),
                        );
                    }
                } else {
                    probe_groups.insert(first_id, policy_ids);
                }
            }
            Err(error) => {
                let message = error.to_string();
                for id in policy_ids {
                    diagnostics.push(
                        AuthzDiagnostic::new(AuthzCode::PolicyParse, message.clone())
                            .for_policy(id),
                    );
                }
            }
        }
    }
    let probe_result = validator.validate(&probes, ValidationMode::Strict);
    for error in probe_result.validation_errors() {
        let pid: &str = error.policy_id().as_ref();
        let message = error.to_string();
        if let Some(group_ids) = probe_groups.get(pid) {
            for &id in group_ids {
                diagnostics.push(
                    AuthzDiagnostic::new(AuthzCode::SchemaScopeType, message.clone())
                        .for_policy(id),
                );
            }
        } else {
            diagnostics
                .push(AuthzDiagnostic::new(AuthzCode::SchemaScopeType, message).for_policy(pid));
        }
    }
    if !diagnostics.is_empty() {
        sort_diagnostics(diagnostics);
        return Err(AuthzError::new(std::mem::take(diagnostics)));
    }
    Ok(())
}

#[doc = " The validator reports per policy in no promised order; sort so a rejection"]
#[doc = " is deterministic."]
pub(crate) fn sort_diagnostics(diagnostics: &mut [AuthzDiagnostic]) {
    diagnostics.sort_by(|left, right| {
        (left.policy_id.as_deref(), left.code, left.message.as_str()).cmp(&(
            right.policy_id.as_deref(),
            right.code,
            right.message.as_str(),
        ))
    });
}
