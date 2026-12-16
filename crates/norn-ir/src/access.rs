#![doc = " Typed Access root: the payload of a `policy` artifact."]
#![doc = ""]
#![doc = " The rulings' \"Access\" primitive (2026-08-27 §2/§7, 2026-09-25 §2) is carried"]
#![doc = " on the wire by the existing `policy` kind; the kind string is unchanged. An"]
#![doc = " action's [`crate::AccessRef`] names a policy artifact."]
#![doc = ""]
#![doc = " Three forms, selected by their members:"]
#![doc = ""]
#![doc = " - [`AccessIr`] (`accessVersion` present): the restricted access"]
#![doc = "   predicate (`allOf`, mandatory structural `scope` conjunct, directional"]
#![doc = "   `rel`, roles), compiled to Cedar by `norn-authz` at admission, never from"]
#![doc = "   arbitrary expressions."]
#![doc = " - [`ObligationPolicyRoot`] (`policyVersion`, `obligations`, or"]
#![doc = "   `scopeRequired` present): versioned, scope-bearing obligations."]
#![doc = " - [`ApprovalPolicyRoot`]: the pre-versioned approval policy."]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::members::{IrVersion01, one_of_forms};
use crate::rule::JsonObject;

#[doc = " Explicit read authority for direct object/collection reads (`GET /v1/objects`)."]
pub const READ_ACTION: &str = "norn.read";
#[doc = " Explicit purpose-scoped authority for action slice/aggregate reads without"]
#[doc = " granting direct object/collection reads (`GET /v1/objects`)."]
pub const SLICE_READ_ACTION: &str = "norn.read.slice";
#[doc = " Explicit authority to disclose one complete action-refusal diagnostic."]
pub const DISCLOSE_REFUSAL_DETAIL_ACTION: &str = "norn.disclose_refusal_detail";
#[doc = " Host resource whose identity is the admitted action id."]
pub const REFUSAL_DETAIL_RESOURCE: &str = "norn.RefusalDetail";
#[doc = " The `AccessIR` action and capability of a marking reveal."]
pub const REVEAL_ACTION: &str = "norn.reveal";
#[doc = " The `AccessIR` action and capability of a marking declassification."]
pub const DECLASSIFY_ACTION: &str = "norn.declassify";
#[doc = " The synthetic resource type a reveal or declassify rule governs."]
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

#[doc = " Decode the `norn.reveal` rules on `norn.Marking` from a single `Policy`"]
#[doc = " artifact, narrowing each rule's `actions` to `[REVEAL_ACTION]`."]
#[doc = ""]
#[doc = " Non-`Policy` artifacts and non-`AccessIR` policy forms yield an empty list."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns the decode error message when a `Policy` artifact payload fails to"]
#[doc = " decode into [`PolicyRoot`]."]
pub fn decode_policy_reveal_rules(
    artifact: &crate::ArtifactEnvelope,
) -> Result<Vec<AccessRule>, String> {
    decode_policy_marking_rules(artifact, REVEAL_ACTION)
}

#[doc = " Decode the `norn.declassify` rules on `norn.Marking` from a single `Policy`"]
#[doc = " artifact, narrowing each rule's `actions` to `[DECLASSIFY_ACTION]`."]
#[doc = ""]
#[doc = " Non-`Policy` artifacts and non-`AccessIR` policy forms yield an empty list."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns the decode error message when a `Policy` artifact payload fails to"]
#[doc = " decode into [`PolicyRoot`]."]
pub fn decode_policy_declassify_rules(
    artifact: &crate::ArtifactEnvelope,
) -> Result<Vec<AccessRule>, String> {
    decode_policy_marking_rules(artifact, DECLASSIFY_ACTION)
}

#[doc = " Extract every `norn.reveal` rule on `norn.Marking` from all `AccessIR`"]
#[doc = " policy artifacts in `artifacts`, paired with each owning policy's"]
#[doc = " `artifact_id`. Each returned rule has `actions` narrowed to"]
#[doc = " `[REVEAL_ACTION]`."]
#[doc = ""]
#[doc = " Non-`AccessIR` policy forms are skipped cleanly so they never abort"]
#[doc = " extraction of `norn.reveal` rules from other policies."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns `(artifact_id, error)` for the first `AccessIR` `Policy` artifact"]
#[doc = " whose payload fails to decode into [`AccessIr`]."]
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

#[doc = " Extract every `norn.reveal` and `norn.declassify` rule on `norn.Marking`"]
#[doc = " from all `AccessIR` policy artifacts in `artifacts`, paired with each"]
#[doc = " owning policy's `artifact_id`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns `(artifact_id, error)` for the first `AccessIR` `Policy` artifact"]
#[doc = " whose payload fails to decode into [`AccessIr`]."]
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

#[doc = " Typed payload of a `policy` (Access) artifact."]
#[doc = ""]
#[doc = " The variants are distinguished by their members, not by a tag: the checker"]
#[doc = " selects the form exactly as the validator does (`accessVersion` present →"]
#[doc = " access form; else any of `policyVersion`, `obligations`, `scopeRequired`"]
#[doc = " present → obligations form)."]
#[doc = ""]
#[doc = " The published schema is a `oneOf`: the forms are disjoint because each of"]
#[doc = " the access and obligations forms requires a version member"]
#[doc = " (`accessVersion`, `policyVersion`) that no other closed form admits."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(transform = one_of_forms)]
pub enum PolicyRoot {
    Obligations(ObligationPolicyRoot),
    Approval(ApprovalPolicyRoot),
    #[doc = " Restricted `AccessIR`, selected by `accessVersion`; compiled to"]
    #[doc = " Cedar by `norn-authz` at admission."]
    Access(AccessIr),
}

crate::members::ir_types! {
    #[doc = " Versioned policy: scope-bearing obligations with evidence and review roles."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ObligationPolicyRoot {
        pub policy_version: IrVersion01,
        pub policy_id: String,
        #[doc = " Scope dimensions the caller must supply (fail closed)."]
        pub scope_required: Vec<String>,
        pub obligations: Vec<PolicyObligation>,
        #[doc = " What review covers, when it applies, and who may approve."]
        #[serde(flatten)]
        pub approval: PolicyApproval,
        #[doc = " Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected."]
        opt pub extensions: JsonObject,
    }

    #[doc = " What review covers, when it applies, and who may approve."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct PolicyApproval {
        #[doc = " What the policy applies to. An approval-form member; in the obligations"]
        #[doc = " form it is optional and, when present, a non-empty string (checker rule)."]
        opt pub applies_to: String,
        #[doc = " When review is required. An approval-form member; in the obligations"]
        #[doc = " form it is optional and, when present, a non-empty string (checker rule)."]
        opt pub review_required_when: String,
        #[doc = " Roles that may approve. An approval-form member; in the obligations form"]
        #[doc = " it is optional and, when present, a non-empty list of non-empty strings"]
        #[doc = " (checker rule)."]
        #[schemars(with = "Vec<String>")]
        opt pub approval_roles: Vec<String>,
    }
}

#[doc = " One obligation of an [`ObligationPolicyRoot`]."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolicyObligation {
    pub obligation_id: String,
    pub applies_to: String,
    pub evidence_required: Vec<String>,
    pub review_roles: Vec<String>,
    #[doc = " Members the validator does not check, kept verbatim."]
    #[serde(flatten)]
    pub additional: JsonObject,
}

crate::members::ir_types! {
    #[doc = " Pre-versioned approval policy: who must approve what, and when."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ApprovalPolicyRoot {
        pub policy_id: String,
        pub applies_to: String,
        pub review_required_when: String,
        pub approval_roles: Vec<String>,
        #[doc = " Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected."]
        opt pub extensions: JsonObject,
    }

    #[doc = " Restricted `AccessIR` v1 is the typed access predicate that"]
    #[doc = " `norn-authz` compiles to Cedar."]
    #[doc = ""]
    #[doc = " The grammar is closed. A rule is a conjunction (`allOf`) of typed"]
    #[doc = " conditions under a **mandatory structural `scope` conjunct**; there is no"]
    #[doc = " expression node, so an arbitrary ZEN Expression (or Cedar text) cannot be"]
    #[doc = " carried here. Expressions may only compute typed context values outside"]
    #[doc = " Cedar; a rule compares such a value through [`AccessCondition::Context`]."]
    #[doc = ""]
    #[doc = " The [`PolicyRoot::Access`] form of a `policy` artifact."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct AccessIr {
        pub access_version: IrVersion01,
        #[doc = " Identity of the policy artifact; prefixes every compiled Cedar policy id."]
        pub policy_id: String,
        #[doc = " Permit rules. Authorization is default-deny: no rule, no permit."]
        pub rules: Vec<AccessRule>,
        #[doc = " Closed rules expanded over the admitted entitlement target/action"]
        #[doc = " catalog. These are templates, never one rule per entitlement row."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub generic_rules: Vec<GenericAccessRule>,
        #[doc = " Declared entries of the principal attribute catalog: the"]
        #[doc = " roles, role profiles and scoped attributes a decision may read as"]
        #[doc = " typed principal inputs. A scoped attribute's type must agree with"]
        #[doc = " every `principalAttribute` use `norn-authz` infers for it."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub principal_catalog: Vec<PrincipalCatalogEntry>,
        #[doc = " Typed separation-of-duties declarations: direct actor independence,"]
        #[doc = " all-path prior-approval continuations, and restrictive emergency stops."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub separation_of_duties: Vec<SeparationOfDutiesDecl>,
        #[doc = " Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected."]
        opt pub extensions: JsonObject,
    }
}

impl AccessIr {
    #[doc = " A policy of `rules` alone: no generic rules, catalog entries,"]
    #[doc = " separation-of-duties declarations, or extensions."]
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

#[doc = " Typed separation-of-duties policy declarations carried by [`AccessIr`]."]
#[doc = ""]
#[doc = " Each entry specifies the exact actor independence, all-path prior-approval"]
#[doc = " continuation, or restrictive emergency-stop policy for a specific action"]
#[doc = " and resource type."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum SeparationOfDutiesDecl {
    #[doc = " The caller executing `action` must be independent of every named"]
    #[doc = " immutable actor property on `resource_type`, optionally scoped to a"]
    #[doc = " binding name and decision-cycle property."]
    IndependentActor {
        #[doc = " `ActionIR` id governed by this independence requirement."]
        action: String,
        #[doc = " Target object type carrying the actor stamp(s)."]
        resource_type: crate::entity_v2::object::ObjectTypeName,
        #[doc = " Optional v2 binding name when the action binds multiple objects or"]
        #[doc = " a non-primary object of `resource_type`."]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<String>,
        #[doc = " Immutable host-stamped actor properties on `resource_type` that"]
        #[doc = " must differ from the executing principal."]
        actor_fields: Vec<crate::PropertyId>,
        #[doc = " Optional decision-cycle or version property scoping this check."]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cycle_field: Option<crate::PropertyId>,
    },
    #[doc = " Continuation `action` on `resource_type` relies on an earlier"]
    #[doc = " independent approval (`approval_actions`), credited only when every"]
    #[doc = " reachable path binds that approval to the exact subject, version/cycle,"]
    #[doc = " and immutable business terms with no bypass or reopened cycle."]
    #[doc = " Execution itself still requires explicit [`AccessRule`] authorization."]
    PriorApproval {
        #[doc = " Continuation `ActionIR` id (for example execute, disburse, archive)."]
        action: String,
        #[doc = " Target object type transitioned by `action`."]
        resource_type: crate::entity_v2::object::ObjectTypeName,
        #[doc = " Optional binding name of `resource_type` on `action`."]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<String>,
        #[doc = " Lifecycle property on `resource_type` (defaults to `\"status\"`)."]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lifecycle: Option<crate::PropertyId>,
        #[doc = " Earlier action ids whose independent approval must dominate every"]
        #[doc = " reachable path to `action`."]
        approval_actions: Vec<String>,
        #[doc = " Object type carrying the approval lifecycle when separate from"]
        #[doc = " `resource_type` (for example an `ApprovalRequest` linked to a"]
        #[doc = " `Document`). Defaults to `resource_type`."]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval_resource_type: Option<crate::entity_v2::object::ObjectTypeName>,
        #[doc = " Binding name of the approval object on `action` (two-object flows)."]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval_binding: Option<String>,
        #[doc = " Immutable property or link on the approval object binding it to the"]
        #[doc = " exact subject object (required for two-object flows)."]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject_binding_field: Option<crate::PropertyId>,
        #[doc = " Immutable identity property on `resource_type` matched against"]
        #[doc = " `subject_binding_field` (for property-based two-object binding)."]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject_id_field: Option<crate::PropertyId>,
        #[doc = " Decision-cycle or version property on `resource_type` that must not"]
        #[doc = " be reopened or mismatched across approval and continuation."]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cycle_field: Option<crate::PropertyId>,
        #[doc = " Decision-cycle or version property on the approval object when"]
        #[doc = " different from `cycle_field` (two-object flows)."]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval_cycle_field: Option<crate::PropertyId>,
        #[doc = " Business-term properties on `resource_type` proven immutable from"]
        #[doc = " approval through continuation."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        immutable_terms: Vec<crate::PropertyId>,
    },
    #[doc = " Restrictive emergency stop (for example revoking or pausing access)."]
    #[doc = " Credited only when positive structural evidence proves the action is"]
    #[doc = " strictly authority-reducing with zero external commands, timers,"]
    #[doc = " value transfers, object creations, or privilege restoration."]
    EmergencyStop {
        #[doc = " Emergency-stop `ActionIR` id."]
        action: String,
        #[doc = " Target object type whose access/authority is restricted."]
        resource_type: crate::entity_v2::object::ObjectTypeName,
        #[doc = " Optional binding name of `resource_type` on `action`."]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<String>,
        #[doc = " Lifecycle property on `resource_type` (defaults to `\"status\"`)."]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lifecycle: Option<crate::PropertyId>,
    },
}

#[doc = " One declared entry of the principal attribute catalog: a name, a"]
#[doc = " type and a source."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrincipalCatalogEntry {
    #[doc = " The role id, role profile name or scoped attribute name."]
    pub name: String,
    #[doc = " The type a decision reads the entry at."]
    #[serde(rename = "type")]
    pub value_type: PrincipalAttributeType,
    #[doc = " Where the trusted resolver takes the value from."]
    pub source: PrincipalAttributeSource,
}

#[doc = " The closed set of principal attribute types."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum PrincipalAttributeType {
    Bool,
    Long,
    String,
    #[doc = " `set<string>`."]
    StringSet,
}

#[doc = " Where a catalog entry's value comes from."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PrincipalAttributeSource {
    #[doc = " A role, named by the entry: a boolean the PDP evaluates."]
    Role,
    #[doc = " A named role bundle: the set of its roles the principal holds."]
    RoleProfile {
        #[doc = " The bundled role ids; at least one."]
        roles: Vec<String>,
    },
    #[doc = " A scoped attribute supplied by the trusted resolver."]
    Attribute,
}

#[doc = " Why a catalog entry or a principal input does not resolve."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrincipalCatalogError {
    #[doc = " The entry's name is not well formed (a scoped attribute is an"]
    #[doc = " identifier, `[A-Za-z_][A-Za-z0-9_]*`), or its type contradicts its"]
    #[doc = " source (a role is `bool`, a role profile `stringSet`)."]
    InvalidEntry {
        #[doc = " The entry."]
        name: String,
    },
    #[doc = " Two declarations of one name differ."]
    Conflict {
        #[doc = " The entry."]
        name: String,
    },
    #[doc = " No entry of the source the input reads has this name."]
    Unknown {
        #[doc = " The name the input reads."]
        name: String,
    },
}

#[doc = " The principal attribute catalog shared by `AccessIR` and decisions"]
#[doc = " every declared entry, by name. One implementation resolves a"]
#[doc = " decision's [`crate::rule::PrincipalInputKind`] to its type for the"]
#[doc = " checker, `norn-authz` and the host resolver."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrincipalAttributeCatalog {
    entries: std::collections::BTreeMap<String, PrincipalCatalogEntry>,
}

impl PrincipalAttributeCatalog {
    #[doc = " Add one declaration. Declaring an identical entry twice is accepted."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " An invalid entry, or one that differs from an earlier declaration."]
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

    #[doc = " The declared entry named `name`."]
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&PrincipalCatalogEntry> {
        self.entries.get(name)
    }

    #[doc = " Every declared entry, ordered by name."]
    pub fn entries(&self) -> impl Iterator<Item = &PrincipalCatalogEntry> {
        self.entries.values()
    }

    #[doc = " The entry a decision input reads: a `holdsRole` reads a role, a"]
    #[doc = " `roleProfile` a role profile and an `attribute` a scoped attribute."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " [`PrincipalCatalogError::Unknown`] when no entry of that source has"]
    #[doc = " the name."]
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

#[doc = " A fixed, typed rule template compiled once for each admitted target type and"]
#[doc = " eligible action. It cannot name arbitrary Cedar source or imported rows."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GenericAccessRule {
    #[doc = " Unique within the policy."]
    pub rule_id: String,
    #[doc = " The closed target catalog selector."]
    pub target: GenericTargetSelector,
    #[doc = " The closed action catalog selector."]
    pub actions: GenericActionSelector,
    #[doc = " The mandatory structural scope conjunct."]
    pub scope: AccessScope,
    #[doc = " Further typed conjuncts; entitlement templates require at least one."]
    pub all_of: Vec<AccessCondition>,
}

#[doc = " Closed catalog selectors for generic AccessIR templates."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum GenericTargetSelector {
    #[doc = " Every object type in the explicit admitted business catalog."]
    AllAdmittedObjectTypes,
}

#[doc = " Closed catalog selectors for generic AccessIR templates."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum GenericActionSelector {
    #[doc = " Every action in the explicit entitlement-eligible action catalog."]
    AllAdmittedActions,
}

#[doc = " One permit rule: `principal` may perform any of `actions` on a `resource`"]
#[doc = " of `resourceType` when the scope conjunct and every `allOf` condition hold."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccessRule {
    #[doc = " Unique within the policy."]
    pub rule_id: String,
    #[doc = " `ActionIR` ids this rule permits; at least one."]
    pub actions: Vec<String>,
    #[doc = " The `EntityIR` v2 object type of the resource."]
    pub resource_type: crate::entity_v2::object::ObjectTypeName,
    #[doc = " The mandatory structural scope conjunct. Required on the wire: a rule"]
    #[doc = " without it fails to decode."]
    pub scope: AccessScope,
    #[doc = " Further conjuncts; empty means the scope conjunct alone."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub all_of: Vec<AccessCondition>,
}

#[doc = " The structural scope conjunct. The principal's scope, the resource's scope,"]
#[doc = " and the request scope must be exactly equal (an absent dimension matches"]
#[doc = " only an absent dimension, never as a wildcard), and every listed dimension"]
#[doc = " must be present in the request scope. `org` must be listed."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccessScope {
    pub dimensions: Vec<ScopeDimension>,
}

#[doc = " A structural scope dimension (the kernel's five-dimension scope key)."]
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

#[doc = " One typed conjunct of [`AccessRule::all_of`]. Externally tagged and closed:"]
#[doc = " an unknown node (for example `{\"expression\": \"...\"}`) fails to decode."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AccessCondition {
    #[doc = " The principal holds at least one of the roles."]
    Role(RoleCondition),
    #[doc = " Directional relation: the other endpoint is reached from `from` by the"]
    #[doc = " link role `role` (a link id or inverse role on the starting type)."]
    Rel(RelCondition),
    #[doc = " A typed context value, computed outside Cedar, compared to a literal."]
    Context(ContextCondition),
    #[doc = " A projected scalar property of the resource, compared to a literal or"]
    #[doc = " to a trusted principal attribute. This condition requires schema"]
    #[doc = " projection metadata so admission can reject unsupported property types"]
    #[doc = " (including decimals and links) before lowering."]
    Resource(ResourceCondition),
    #[doc = " The synthetic marking resource is one of the listed markings. This is"]
    #[doc = " reserved for the `norn.reveal` and `norn.declassify` actions on"]
    #[doc = " `norn.Marking`; admission rejects it on every other resource or action."]
    Marking(MarkingCondition),
    #[doc = " Matching trusted entitlement kind."]
    Entitlement(EntitlementMatchKind),
}

impl AccessCondition {
    #[doc = " Whether a read rule needs evidence from an individual row."]
    #[must_use]
    pub const fn reads_row(&self) -> bool {
        match self {
            Self::Resource(_) | Self::Rel(_) => true,
            Self::Role(_) | Self::Context(_) | Self::Marking(_) | Self::Entitlement(_) => false,
        }
    }
}

#[doc = " `resource.id` is a member of at least one of `anyOf` for a synthetic"]
#[doc = " `norn.Marking` resource."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MarkingCondition {
    #[doc = " Marking ids this rule may reveal or declassify."]
    pub any_of: Vec<crate::MarkingId>,
}

#[doc = " The relationship condition selected by a fixed entitlement policy rule."]
#[doc = " Link ids and target references belong to entitlement data, not this rule."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum EntitlementMatchKind {
    #[doc = " No extra resource relationship is required."]
    None,
    #[doc = " The resource's configured owner link must identify the principal."]
    OwnerOnly,
    #[doc = " The resource's configured link must match the exact linked object."]
    LinkedRecord,
}

#[doc = " `principal` is a member of at least one of `anyOf`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoleCondition {
    pub any_of: Vec<String>,
}

#[doc = " Which endpoint a [`RelCondition`] starts from."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RelEndpoint {
    #[doc = " `principal in resource.<role>`."]
    Resource,
    #[doc = " `resource in principal.<role>`."]
    Principal,
}

#[doc = " Directional `rel(from, role)`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RelCondition {
    pub from: RelEndpoint,
    pub role: crate::entity_v2::link::LinkId,
}

#[doc = " Comparison operator of a [`ContextCondition`]."]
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

#[doc = " Comparison operator of a [`ResourceCondition`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ResourceCompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    #[doc = " The resource scalar is a member of the named principal attribute set."]
    In,
}

#[doc = " A typed literal: boolean, 64-bit integer, or string. No expression form."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum AccessLiteral {
    Bool(bool),
    Long(#[serde(deserialize_with = "literal_integer")] i64),
    String(String),
}

#[doc = " `context.<name> <op> <value>` over a typed context value."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextCondition {
    pub name: String,
    pub op: CompareOp,
    pub value: AccessLiteral,
}

#[doc = " `resource.<name> <op> <operand>` over a projected resource scalar."]
#[doc = " Literal operands preserve the existing AccessIR wire form. The closed"]
#[doc = " principal attribute operand is resolved against the Cedar schema inferred"]
#[doc = " from all resource conditions in the policy set."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceCondition {
    pub name: String,
    pub op: ResourceCompareOp,
    pub value: ResourceOperand,
}

#[doc = " A resource comparison's literal or trusted principal attribute reference."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ResourceOperand {
    #[doc = " The existing boolean, exact signed 64-bit integer, or string literal."]
    Literal(AccessLiteral),
    #[doc = " A principal attribute name supplied by the trusted resolver."]
    PrincipalAttribute(PrincipalAttributeOperand),
}

#[doc = " The name of a trusted principal attribute, represented on the wire as"]
#[doc = " `{ \"principalAttribute\": \"...\" }`."]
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
