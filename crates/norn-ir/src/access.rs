//! Typed Access root: the payload of a `policy` artifact.
//!
//! The rulings' "Access" primitive (2026-08-27 §2/§7, 2026-09-25 §2) is carried
//! on the wire by the existing `policy` kind; the kind string is unchanged. An
//! action's [`crate::AccessRef`] names a policy artifact.
//!
//! Three forms, selected by their members:
//!
//! - [`AccessIr`] (`accessVersion` present): the restricted access
//!   predicate (`allOf`, mandatory structural `scope` conjunct, directional
//!   `rel`, roles), compiled to Cedar by `norn-authz` at admission, never from
//!   arbitrary expressions.
//! - [`ObligationPolicyRoot`] (`policyVersion`, `obligations`, or
//!   `scopeRequired` present): versioned, scope-bearing obligations.
//! - [`ApprovalPolicyRoot`]: the pre-versioned approval policy.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::members::{IrVersion01, one_of_forms};
use crate::rule::JsonObject;

/// Explicit read authority for direct object/collection reads (`GET /v1/objects`).
pub const READ_ACTION: &str = "norn.read";
/// Explicit purpose-scoped authority for action slice/aggregate reads without
/// granting direct object/collection reads (`GET /v1/objects`).
pub const SLICE_READ_ACTION: &str = "norn.read.slice";
/// Explicit authority to disclose one complete action-refusal diagnostic.
pub const DISCLOSE_REFUSAL_DETAIL_ACTION: &str = "norn.disclose_refusal_detail";
/// Host resource whose identity is the admitted action id.
pub const REFUSAL_DETAIL_RESOURCE: &str = "norn.RefusalDetail";
/// The `AccessIR` action and capability of a marking reveal.
pub const REVEAL_ACTION: &str = "norn.reveal";
/// The `AccessIR` action and capability of a marking declassification.
pub const DECLASSIFY_ACTION: &str = "norn.declassify";
/// The synthetic resource type a reveal or declassify rule governs.
pub const MARKING_RESOURCE_TYPE: &str = "norn.Marking";

fn decode_policy_marking_rules(
    artifact: &crate::ArtifactEnvelope,
    action_id: &str,
) -> Result<Vec<AccessRule>, String> {
    let crate::ArtifactPayload::Policy(policy) = &artifact.payload else {
        return Ok(Vec::new());
    };
    if policy.access_version.is_absent() {
        return Ok(Vec::new());
    }
    let access: AccessIr = policy.to_json_value().decode()?;
    Ok(access
        .rules
        .into_iter()
        .filter(|rule| {
            rule.resource_type.as_str() == MARKING_RESOURCE_TYPE
                && rule.actions.iter().any(|action| action == action_id)
        })
        .map(|mut rule| {
            rule.actions = vec![action_id.to_owned()];
            rule
        })
        .collect())
}

/// Decode the `norn.reveal` rules on `norn.Marking` from a single `Policy`
/// artifact, narrowing each rule's `actions` to `[REVEAL_ACTION]`.
///
/// Non-`Policy` artifacts and non-`AccessIR` policy forms yield an empty list.
///
/// # Errors
/// Returns the decode error message when a `Policy` artifact payload fails to
/// decode into [`PolicyRoot`].
pub fn decode_policy_reveal_rules(
    artifact: &crate::ArtifactEnvelope,
) -> Result<Vec<AccessRule>, String> {
    decode_policy_marking_rules(artifact, REVEAL_ACTION)
}

/// Decode the `norn.declassify` rules on `norn.Marking` from a single `Policy`
/// artifact, narrowing each rule's `actions` to `[DECLASSIFY_ACTION]`.
///
/// Non-`Policy` artifacts and non-`AccessIR` policy forms yield an empty list.
///
/// # Errors
/// Returns the decode error message when a `Policy` artifact payload fails to
/// decode into [`PolicyRoot`].
pub fn decode_policy_declassify_rules(
    artifact: &crate::ArtifactEnvelope,
) -> Result<Vec<AccessRule>, String> {
    decode_policy_marking_rules(artifact, DECLASSIFY_ACTION)
}

/// Extract every `norn.reveal` rule on `norn.Marking` from all `AccessIR`
/// policy artifacts in `artifacts`, paired with each owning policy's
/// `artifact_id`. Each returned rule has `actions` narrowed to
/// `[REVEAL_ACTION]`.
///
/// Non-`AccessIR` policy forms are skipped cleanly so they never abort
/// extraction of `norn.reveal` rules from other policies.
///
/// # Errors
/// Returns `(artifact_id, error)` for the first `AccessIR` `Policy` artifact
/// whose payload fails to decode into [`AccessIr`].
pub fn extract_reveal_rules(
    artifacts: &[crate::ArtifactEnvelope],
) -> Result<Vec<(&str, AccessRule)>, (&str, String)> {
    let mut rules = Vec::new();
    for artifact in artifacts {
        let crate::ArtifactPayload::Policy(policy) = &artifact.payload else {
            continue;
        };
        if policy.access_version.is_absent() {
            continue;
        }
        let policy_rules = decode_policy_reveal_rules(artifact)
            .map_err(|error| (artifact.artifact_id.as_str(), error))?;
        let policy_id = artifact.artifact_id.as_str();
        rules.extend(policy_rules.into_iter().map(|rule| (policy_id, rule)));
    }
    Ok(rules)
}

/// Extract every `norn.reveal` and `norn.declassify` rule on `norn.Marking`
/// from all `AccessIR` policy artifacts in `artifacts`, paired with each
/// owning policy's `artifact_id`.
///
/// # Errors
/// Returns `(artifact_id, error)` for the first `AccessIR` `Policy` artifact
/// whose payload fails to decode into [`AccessIr`].
pub fn extract_marking_rules(
    artifacts: &[crate::ArtifactEnvelope],
) -> Result<Vec<(&str, AccessRule)>, (&str, String)> {
    let mut rules = Vec::new();
    for artifact in artifacts {
        let crate::ArtifactPayload::Policy(policy) = &artifact.payload else {
            continue;
        };
        if policy.access_version.is_absent() {
            continue;
        }
        let policy_id = artifact.artifact_id.as_str();
        let reveal_rules =
            decode_policy_reveal_rules(artifact).map_err(|error| (policy_id, error))?;
        rules.extend(reveal_rules.into_iter().map(|mut rule| {
            rule.rule_id = format!("reveal.{}", rule.rule_id);
            (policy_id, rule)
        }));
        let declassify_rules =
            decode_policy_declassify_rules(artifact).map_err(|error| (policy_id, error))?;
        rules.extend(declassify_rules.into_iter().map(|mut rule| {
            rule.rule_id = format!("declassify.{}", rule.rule_id);
            (policy_id, rule)
        }));
    }
    Ok(rules)
}

/// Typed payload of a `policy` (Access) artifact.
///
/// The variants are distinguished by their members, not by a tag: the checker
/// selects the form exactly as the validator does (`accessVersion` present →
/// access form; else any of `policyVersion`, `obligations`, `scopeRequired`
/// present → obligations form).
///
/// The published schema is a `oneOf`: the forms are disjoint because each of
/// the access and obligations forms requires a version member
/// (`accessVersion`, `policyVersion`) that no other closed form admits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(transform = one_of_forms)]
pub enum PolicyRoot {
    Obligations(ObligationPolicyRoot),
    Approval(ApprovalPolicyRoot),
    /// Restricted `AccessIR`, selected by `accessVersion`; compiled to
    /// Cedar by `norn-authz` at admission.
    Access(AccessIr),
}

crate::members::ir_types! {
    /// Versioned policy: scope-bearing obligations with evidence and review roles.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ObligationPolicyRoot {
        pub policy_version: IrVersion01,
        pub policy_id: String,
        /// Scope dimensions the caller must supply (fail closed).
        pub scope_required: Vec<String>,
        pub obligations: Vec<PolicyObligation>,
        /// What review covers, when it applies, and who may approve.
        #[serde(flatten)]
        pub approval: PolicyApproval,
        /// Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected.
        opt pub extensions: JsonObject,
    }

    /// What review covers, when it applies, and who may approve.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct PolicyApproval {
        /// What the policy applies to. An approval-form member; in the obligations
        /// form it is optional and, when present, a non-empty string (checker rule).
        opt pub applies_to: String,
        /// When review is required. An approval-form member; in the obligations
        /// form it is optional and, when present, a non-empty string (checker rule).
        opt pub review_required_when: String,
        /// Roles that may approve. An approval-form member; in the obligations form
        /// it is optional and, when present, a non-empty list of non-empty strings
        /// (checker rule).
        #[schemars(with = "Vec<String>")]
        opt pub approval_roles: Vec<String>,
    }
}

/// One obligation of an [`ObligationPolicyRoot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolicyObligation {
    pub obligation_id: String,
    pub applies_to: String,
    pub evidence_required: Vec<String>,
    pub review_roles: Vec<String>,
    /// Members the validator does not check, kept verbatim.
    #[serde(flatten)]
    pub additional: JsonObject,
}

crate::members::ir_types! {
    /// Pre-versioned approval policy: who must approve what, and when.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ApprovalPolicyRoot {
        pub policy_id: String,
        pub applies_to: String,
        pub review_required_when: String,
        pub approval_roles: Vec<String>,
        /// Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected.
        opt pub extensions: JsonObject,
    }

    /// Restricted `AccessIR` v1 is the typed access predicate that
    /// `norn-authz` compiles to Cedar.
    ///
    /// The grammar is closed. A rule is a conjunction (`allOf`) of typed
    /// conditions under a **mandatory structural `scope` conjunct**; there is no
    /// expression node, so an arbitrary ZEN Expression (or Cedar text) cannot be
    /// carried here. Expressions may only compute typed context values outside
    /// Cedar; a rule compares such a value through [`AccessCondition::Context`].
    ///
    /// The [`PolicyRoot::Access`] form of a `policy` artifact.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct AccessIr {
        pub access_version: IrVersion01,
        /// Identity of the policy artifact; prefixes every compiled Cedar policy id.
        pub policy_id: String,
        /// Permit rules. Authorization is default-deny: no rule, no permit.
        pub rules: Vec<AccessRule>,
        /// Closed rules expanded over the admitted entitlement target/action
        /// catalog. These are templates, never one rule per entitlement row.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub generic_rules: Vec<GenericAccessRule>,
        /// Declared entries of the principal attribute catalog: the
        /// roles, role profiles and scoped attributes a decision may read as
        /// typed principal inputs. A scoped attribute's type must agree with
        /// every `principalAttribute` use `norn-authz` infers for it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub principal_catalog: Vec<PrincipalCatalogEntry>,
        /// Typed separation-of-duties declarations: direct actor independence,
        /// all-path prior-approval continuations, and restrictive emergency stops.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub separation_of_duties: Vec<SeparationOfDutiesDecl>,
        /// Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected.
        opt pub extensions: JsonObject,
    }
}

impl AccessIr {
    /// A policy of `rules` alone: no generic rules, catalog entries,
    /// separation-of-duties declarations, or extensions.
    #[must_use]
    pub fn with_rules(policy_id: impl Into<String>, rules: Vec<AccessRule>) -> Self {
        Self {
            access_version: IrVersion01::V0_1,
            policy_id: policy_id.into(),
            rules,
            generic_rules: Vec::new(),
            principal_catalog: Vec::new(),
            separation_of_duties: Vec::new(),
            extensions: None,
        }
    }
}

/// Typed separation-of-duties policy declarations carried by [`AccessIr`].
///
/// Each entry specifies the exact actor independence, all-path prior-approval
/// continuation, or restrictive emergency-stop policy for a specific action
/// and resource type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum SeparationOfDutiesDecl {
    /// The caller executing `action` must be independent of every named
    /// immutable actor property on `resource_type`, optionally scoped to a
    /// binding name and decision-cycle property.
    IndependentActor {
        /// `ActionIR` id governed by this independence requirement.
        action: String,
        /// Target object type carrying the actor stamp(s).
        resource_type: crate::entity_v2::object::ObjectTypeName,
        /// Optional v2 binding name when the action binds multiple objects or
        /// a non-primary object of `resource_type`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<String>,
        /// Immutable host-stamped actor properties on `resource_type` that
        /// must differ from the executing principal.
        actor_fields: Vec<crate::PropertyId>,
        /// Optional decision-cycle or version property scoping this check.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cycle_field: Option<crate::PropertyId>,
    },
    /// Continuation `action` on `resource_type` relies on an earlier
    /// independent approval (`approval_actions`), credited only when every
    /// reachable path binds that approval to the exact subject, version/cycle,
    /// and immutable business terms with no bypass or reopened cycle.
    /// Execution itself still requires explicit [`AccessRule`] authorization.
    PriorApproval {
        /// Continuation `ActionIR` id (for example execute, disburse, archive).
        action: String,
        /// Target object type transitioned by `action`.
        resource_type: crate::entity_v2::object::ObjectTypeName,
        /// Optional binding name of `resource_type` on `action`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<String>,
        /// Lifecycle property on `resource_type` (defaults to `"status"`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lifecycle: Option<crate::PropertyId>,
        /// Earlier action ids whose independent approval must dominate every
        /// reachable path to `action`.
        approval_actions: Vec<String>,
        /// Object type carrying the approval lifecycle when separate from
        /// `resource_type` (for example an `ApprovalRequest` linked to a
        /// `Document`). Defaults to `resource_type`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval_resource_type: Option<crate::entity_v2::object::ObjectTypeName>,
        /// Binding name of the approval object on `action` (two-object flows).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval_binding: Option<String>,
        /// Immutable property or link on the approval object binding it to the
        /// exact subject object (required for two-object flows).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject_binding_field: Option<crate::PropertyId>,
        /// Immutable identity property on `resource_type` matched against
        /// `subject_binding_field` (for property-based two-object binding).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject_id_field: Option<crate::PropertyId>,
        /// Decision-cycle or version property on `resource_type` that must not
        /// be reopened or mismatched across approval and continuation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cycle_field: Option<crate::PropertyId>,
        /// Decision-cycle or version property on the approval object when
        /// different from `cycle_field` (two-object flows).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval_cycle_field: Option<crate::PropertyId>,
        /// Business-term properties on `resource_type` proven immutable from
        /// approval through continuation.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        immutable_terms: Vec<crate::PropertyId>,
    },
    /// Restrictive emergency stop (for example revoking or pausing access).
    /// Credited only when positive structural evidence proves the action is
    /// strictly authority-reducing with zero external commands, timers,
    /// value transfers, object creations, or privilege restoration.
    EmergencyStop {
        /// Emergency-stop `ActionIR` id.
        action: String,
        /// Target object type whose access/authority is restricted.
        resource_type: crate::entity_v2::object::ObjectTypeName,
        /// Optional binding name of `resource_type` on `action`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<String>,
        /// Lifecycle property on `resource_type` (defaults to `"status"`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lifecycle: Option<crate::PropertyId>,
    },
}

/// One declared entry of the principal attribute catalog: a name, a
/// type and a source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrincipalCatalogEntry {
    /// The role id, role profile name or scoped attribute name.
    pub name: String,
    /// The type a decision reads the entry at.
    #[serde(rename = "type")]
    pub value_type: PrincipalAttributeType,
    /// Where the trusted resolver takes the value from.
    pub source: PrincipalAttributeSource,
}

/// The closed set of principal attribute types.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum PrincipalAttributeType {
    Bool,
    Long,
    String,
    /// `set<string>`.
    StringSet,
}

/// Where a catalog entry's value comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PrincipalAttributeSource {
    /// A role, named by the entry: a boolean the PDP evaluates.
    Role,
    /// A named role bundle: the set of its roles the principal holds.
    RoleProfile {
        /// The bundled role ids; at least one.
        roles: Vec<String>,
    },
    /// A scoped attribute supplied by the trusted resolver.
    Attribute,
}

/// Why a catalog entry or a principal input does not resolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrincipalCatalogError {
    /// The entry's name is not well formed (a scoped attribute is an
    /// identifier, `[A-Za-z_][A-Za-z0-9_]*`), or its type contradicts its
    /// source (a role is `bool`, a role profile `stringSet`).
    InvalidEntry {
        /// The entry.
        name: String,
    },
    /// Two declarations of one name differ.
    Conflict {
        /// The entry.
        name: String,
    },
    /// No entry of the source the input reads has this name.
    Unknown {
        /// The name the input reads.
        name: String,
    },
}

/// The principal attribute catalog shared by `AccessIR` and decisions
/// every declared entry, by name. One implementation resolves a
/// decision's [`crate::rule::PrincipalInputKind`] to its type for the
/// checker, `norn-authz` and the host resolver.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrincipalAttributeCatalog {
    entries: std::collections::BTreeMap<String, PrincipalCatalogEntry>,
}

impl PrincipalAttributeCatalog {
    /// Add one declaration. Declaring an identical entry twice is accepted.
    ///
    /// # Errors
    /// An invalid entry, or one that differs from an earlier declaration.
    pub fn declare(&mut self, entry: &PrincipalCatalogEntry) -> Result<(), PrincipalCatalogError> {
        let attribute = entry.source == PrincipalAttributeSource::Attribute;
        let named = entry
            .name
            .chars()
            .enumerate()
            .all(|(index, character)| match character {
                'A'..='Z' | 'a'..='z' | '_' => true,
                '0'..='9' => index > 0,
                '.' | '-' => index > 0 && !attribute,
                _ => false,
            });
        let typed = match &entry.source {
            PrincipalAttributeSource::Role => entry.value_type == PrincipalAttributeType::Bool,
            PrincipalAttributeSource::RoleProfile { roles } => {
                entry.value_type == PrincipalAttributeType::StringSet
                    && !roles.is_empty()
                    && roles.iter().all(|role| !role.trim().is_empty())
            }
            PrincipalAttributeSource::Attribute => true,
        };
        if entry.name.is_empty() || !named || !typed {
            return Err(PrincipalCatalogError::InvalidEntry {
                name: entry.name.clone(),
            });
        }
        match self.entries.get(&entry.name) {
            Some(declared) if declared != entry => Err(PrincipalCatalogError::Conflict {
                name: entry.name.clone(),
            }),
            Some(_) => Ok(()),
            None => {
                self.entries.insert(entry.name.clone(), entry.clone());
                Ok(())
            }
        }
    }

    /// The declared entry named `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&PrincipalCatalogEntry> {
        self.entries.get(name)
    }

    /// Every declared entry, ordered by name.
    pub fn entries(&self) -> impl Iterator<Item = &PrincipalCatalogEntry> {
        self.entries.values()
    }

    /// The entry a decision input reads: a `holdsRole` reads a role, a
    /// `roleProfile` a role profile and an `attribute` a scoped attribute.
    ///
    /// # Errors
    /// [`PrincipalCatalogError::Unknown`] when no entry of that source has
    /// the name.
    pub fn resolve(
        &self,
        kind: &crate::rule::PrincipalInputKind,
    ) -> Result<&PrincipalCatalogEntry, PrincipalCatalogError> {
        use crate::rule::PrincipalInputKind;
        let name = kind.catalog_name();
        self.entries
            .get(name)
            .filter(|entry| {
                matches!(
                    (kind, &entry.source),
                    (
                        PrincipalInputKind::HoldsRole(_),
                        PrincipalAttributeSource::Role
                    ) | (
                        PrincipalInputKind::RoleProfile(_),
                        PrincipalAttributeSource::RoleProfile { .. }
                    ) | (
                        PrincipalInputKind::Attribute(_),
                        PrincipalAttributeSource::Attribute
                    )
                )
            })
            .ok_or_else(|| PrincipalCatalogError::Unknown {
                name: name.to_owned(),
            })
    }
}

/// A fixed, typed rule template compiled once for each admitted target type and
/// eligible action. It cannot name arbitrary Cedar source or imported rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GenericAccessRule {
    /// Unique within the policy.
    pub rule_id: String,
    /// The closed target catalog selector.
    pub target: GenericTargetSelector,
    /// The closed action catalog selector.
    pub actions: GenericActionSelector,
    /// The mandatory structural scope conjunct.
    pub scope: AccessScope,
    /// Further typed conjuncts; entitlement templates require at least one.
    pub all_of: Vec<AccessCondition>,
}

/// Closed catalog selectors for generic AccessIR templates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum GenericTargetSelector {
    /// Every object type in the explicit admitted business catalog.
    AllAdmittedObjectTypes,
}

/// Closed catalog selectors for generic AccessIR templates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum GenericActionSelector {
    /// Every action in the explicit entitlement-eligible action catalog.
    AllAdmittedActions,
}

/// One permit rule: `principal` may perform any of `actions` on a `resource`
/// of `resourceType` when the scope conjunct and every `allOf` condition hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccessRule {
    /// Unique within the policy.
    pub rule_id: String,
    /// `ActionIR` ids this rule permits; at least one.
    pub actions: Vec<String>,
    /// The `EntityIR` v2 object type of the resource.
    pub resource_type: crate::entity_v2::object::ObjectTypeName,
    /// The mandatory structural scope conjunct. Required on the wire: a rule
    /// without it fails to decode.
    pub scope: AccessScope,
    /// Further conjuncts; empty means the scope conjunct alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub all_of: Vec<AccessCondition>,
}

/// The structural scope conjunct. The principal's scope, the resource's scope,
/// and the request scope must be exactly equal (an absent dimension matches
/// only an absent dimension, never as a wildcard), and every listed dimension
/// must be present in the request scope. `org` must be listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccessScope {
    pub dimensions: Vec<ScopeDimension>,
}

/// A structural scope dimension (the kernel's five-dimension scope key).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum ScopeDimension {
    Org,
    Tenant,
    Workspace,
    Environment,
    BusinessUnit,
}

/// One typed conjunct of [`AccessRule::all_of`]. Externally tagged and closed:
/// an unknown node (for example `{"expression": "..."}`) fails to decode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AccessCondition {
    /// The principal holds at least one of the roles.
    Role(RoleCondition),
    /// Directional relation: the other endpoint is reached from `from` by the
    /// link role `role` (a link id or inverse role on the starting type).
    Rel(RelCondition),
    /// A typed context value, computed outside Cedar, compared to a literal.
    Context(ContextCondition),
    /// A projected scalar property of the resource, compared to a literal or
    /// to a trusted principal attribute. This condition requires schema
    /// projection metadata so admission can reject unsupported property types
    /// (including decimals and links) before lowering.
    Resource(ResourceCondition),
    /// The synthetic marking resource is one of the listed markings. This is
    /// reserved for the `norn.reveal` and `norn.declassify` actions on
    /// `norn.Marking`; admission rejects it on every other resource or action.
    Marking(MarkingCondition),
    /// Matching trusted entitlement kind.
    Entitlement(EntitlementMatchKind),
}

impl AccessCondition {
    /// Whether a read rule needs evidence from an individual row.
    #[must_use]
    pub const fn reads_row(&self) -> bool {
        match self {
            Self::Resource(_) | Self::Rel(_) => true,
            Self::Role(_) | Self::Context(_) | Self::Marking(_) | Self::Entitlement(_) => false,
        }
    }
}

/// `resource.id` is a member of at least one of `anyOf` for a synthetic
/// `norn.Marking` resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MarkingCondition {
    /// Marking ids this rule may reveal or declassify.
    pub any_of: Vec<crate::MarkingId>,
}

/// The relationship condition selected by a fixed entitlement policy rule.
/// Link ids and target references belong to entitlement data, not this rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum EntitlementMatchKind {
    /// No extra resource relationship is required.
    None,
    /// The resource's configured owner link must identify the principal.
    OwnerOnly,
    /// The resource's configured link must match the exact linked object.
    LinkedRecord,
}

/// `principal` is a member of at least one of `anyOf`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoleCondition {
    pub any_of: Vec<String>,
}

/// Which endpoint a [`RelCondition`] starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RelEndpoint {
    /// `principal in resource.<role>`.
    Resource,
    /// `resource in principal.<role>`.
    Principal,
}

/// Directional `rel(from, role)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RelCondition {
    pub from: RelEndpoint,
    pub role: crate::entity_v2::link::LinkId,
}

/// Comparison operator of a [`ContextCondition`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// Comparison operator of a [`ResourceCondition`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ResourceCompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    /// The resource scalar is a member of the named principal attribute set.
    In,
}

/// A typed literal: boolean, 64-bit integer, or string. No expression form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum AccessLiteral {
    Bool(bool),
    Long(#[serde(deserialize_with = "literal_integer")] i64),
    String(String),
}

/// `context.<name> <op> <value>` over a typed context value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextCondition {
    pub name: String,
    pub op: CompareOp,
    pub value: AccessLiteral,
}

/// `resource.<name> <op> <operand>` over a projected resource scalar.
/// Literal operands preserve the existing AccessIR wire form. The closed
/// principal attribute operand is resolved against the Cedar schema inferred
/// from all resource conditions in the policy set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceCondition {
    pub name: String,
    pub op: ResourceCompareOp,
    pub value: ResourceOperand,
}

/// A resource comparison's literal or trusted principal attribute reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ResourceOperand {
    /// The existing boolean, exact signed 64-bit integer, or string literal.
    Literal(AccessLiteral),
    /// A principal attribute name supplied by the trusted resolver.
    PrincipalAttribute(PrincipalAttributeOperand),
}

/// The name of a trusted principal attribute, represented on the wire as
/// `{ "principalAttribute": "..." }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrincipalAttributeOperand {
    pub principal_attribute: String,
}

fn literal_integer<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Number {
        Signed(i64),
        Value(crate::JsonValue),
    }
    match Number::deserialize(deserializer)? {
        Number::Signed(value) => Ok(value),
        Number::Value(crate::JsonValue::Number(value)) => value
            .is_finite()
            .then(|| value.to_string())
            .and_then(|text| text.parse().ok())
            .ok_or_else(|| {
                serde::de::Error::custom(
                    "AccessIR Long literal must be an exact signed 64-bit integer",
                )
            }),
        Number::Value(_) => Err(serde::de::Error::custom(
            "AccessIR Long literal must be a number",
        )),
    }
}
