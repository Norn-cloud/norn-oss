//! Pure, pinned synchronous writers for the governed action transaction.

use crate::{ActionCall, ActionRefusal, FactKey, TypeCatalog, cell_host::JsonObject};
use norn_expr::decision::{AdmittedDecision, DecisionBinding};
use norn_ir::{
    ActionRuleRef, ArtifactEnvelope, ArtifactPayload, DecisionOutput, ObjectTypeExtension,
    ObjectTypeName, RuleRoot, RuntimeValue,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Property origins from the admitted set, before cell projection flattens
/// extensions into the object type definitions.
#[derive(Clone, Debug, Default)]
pub struct ActionSliceExtensions(Arc<BTreeMap<ObjectTypeName, BTreeSet<String>>>);

impl ActionSliceExtensions {
    /// Collect declared extension properties once for the set's writers.
    ///
    /// # Errors
    /// An extension payload could not be decoded.
    pub fn from_artifacts(artifacts: &[ArtifactEnvelope]) -> Result<Self, String> {
        let mut properties = BTreeMap::<_, BTreeSet<_>>::new();
        for artifact in artifacts {
            if let ArtifactPayload::Entity(entity) = &artifact.payload
                && let Some(value) = entity.object_type_extension.as_value()
            {
                let extension: ObjectTypeExtension = value.decode()?;
                properties.entry(extension.target).or_default().extend(
                    extension
                        .properties
                        .into_iter()
                        .map(|property| property.id.0),
                );
            }
        }
        Ok(Self(Arc::new(properties)))
    }

    fn contains(&self, catalog: &TypeCatalog<'_>, object: &FactKey, property: &str) -> bool {
        catalog.ancestry(&object.object_type).iter().any(|owner| {
            self.0
                .get(&owner.name)
                .is_some_and(|properties| properties.contains(property))
        })
    }
}

/// A checked `RuleIR` graph and its exact helper closure, sealed against mutation.
#[derive(Debug)]
pub struct SynchronousRule {
    reference: ActionRuleRef,
    decision: AdmittedDecision,
    digest: String,
    scopes: Vec<String>,
    extensions: ActionSliceExtensions,
}

/// A synchronous writer could not be loaded or fingerprinted.
#[derive(Debug, thiserror::Error)]
pub enum SynchronousRuleError {
    /// The writer reference is empty.
    #[error("the writer requires a nonempty exact artifact id and version")]
    InvalidReference,
    /// The pure graph/profile refused admission.
    #[error(transparent)]
    Admission(#[from] norn_expr::decision::AdmissionError),
    /// The exact closure could not be canonically identified.
    #[error(transparent)]
    Canonical(#[from] norn_ir::canonical::CanonicalJsonError),
}

/// How a captured action slice is projected before validating against a
/// synchronous writer's closed `slice` input schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SliceProjection {
    /// Strip only undeclared object-type extension properties.
    ExtensionsOnly,
    /// Project each binding down to the closed property set declared in the
    /// writer's `slice` schema (sound when the action runs under proved
    /// reference-lineage projection).
    DeclaredSchema,
}

impl SynchronousRule {
    /// Load a writer from an admitted artifact set; no callbacks or IO survive.
    ///
    /// # Errors
    /// The same pure evaluator admission or canonical-identity refusal.
    pub fn admit(
        reference: ActionRuleRef,
        root: &RuleRoot,
        helpers: &BTreeMap<String, RuleRoot>,
        binding: DecisionBinding,
    ) -> Result<Self, SynchronousRuleError> {
        if reference.artifact_id.trim().is_empty() || reference.version.trim().is_empty() {
            return Err(SynchronousRuleError::InvalidReference);
        }
        let digest = norn_ir::canonical::domain_hash_hex(
            b"norn.synchronous-rule.v1\0",
            &(
                &reference,
                root,
                helpers,
                &binding.profile_id,
                &binding.environment_hash,
            ),
        )?;
        Ok(Self {
            reference,
            decision: AdmittedDecision::admit(root, helpers, binding)?,
            digest,
            scopes: root.scope_required.clone(),
            extensions: ActionSliceExtensions::default(),
        })
    }

    /// Bind extension origins from the same admitted environment as the rule.
    #[must_use]
    pub fn with_slice_extensions(mut self, extensions: ActionSliceExtensions) -> Self {
        self.extensions = extensions;
        self
    }

    pub(crate) fn binding<X>(&self, call: &ActionCall<'_>) -> Result<String, ActionRefusal<X>> {
        norn_ir::canonical::domain_hash_hex(
            b"norn.action-rule-call.v1\0",
            &(
                call.action,
                call.action_artifact_id,
                call.action_version,
                &call.scope,
                &call.turn.world,
                &self.digest,
            ),
        )
        .map_err(|error| refused(error.to_string()))
    }

    /// PRINCIPAL-INPUT-1: the principal inputs the pinned decision declares.
    pub(crate) fn principal_inputs(&self) -> &[norn_ir::rule::PrincipalInputDeclaration] {
        self.decision.principal_inputs()
    }

    /// Exact closed property sets declared for each slice binding in this
    /// writer's `slice` schema (`None` for non-object / opaque bindings).
    pub(crate) fn declared_slice_properties(
        &self,
    ) -> Option<BTreeMap<String, Option<BTreeSet<String>>>> {
        self.decision.declared_slice_properties()
    }

    pub(crate) fn reference(&self) -> &ActionRuleRef {
        &self.reference
    }

    /// TXN-RULE-1: evaluate only the captured action slice, the trusted actor
    /// and the host-resolved principal inputs (PRINCIPAL-INPUT-1).
    #[allow(
        clippy::too_many_arguments,
        reason = "the writer also binds captured slice identities to admitted property origins"
    )]
    pub(crate) fn evaluate<X>(
        &self,
        catalog: &TypeCatalog<'_>,
        call: &ActionCall<'_>,
        input: &JsonObject,
        slice: &JsonObject,
        slice_keys: &BTreeMap<String, Option<FactKey>>,
        projection: SliceProjection,
        principal: Option<&crate::principal_inputs::ActionPrincipalInputs>,
        fuel: &mut norn_expr::TurnFuel,
    ) -> Result<DecisionOutput, ActionRefusal<X>> {
        if self.scopes.iter().any(|scope| {
            call.scope
                .get(scope)
                .is_none_or(|value| value.trim().is_empty())
        }) {
            return Err(refused("the rule requires uncovered scope"));
        }
        let event = RuntimeValue::Object(JsonObject::from([
            ("input".to_owned(), RuntimeValue::Object(input.clone())),
            ("actor".to_owned(), RuntimeValue::String(call.actor.clone())),
            (
                "operationId".to_owned(),
                RuntimeValue::String(call.idempotency_key.clone()),
            ),
        ]));
        let mut slice = slice.clone();
        match projection {
            SliceProjection::DeclaredSchema => {
                self.decision.project_slice_to_schema(&mut slice);
            }
            SliceProjection::ExtensionsOnly => {
                if !self.extensions.0.is_empty() {
                    self.decision
                        .project_slice_extensions(&mut slice, |binding, property| {
                            slice_keys
                                .get(binding)
                                .and_then(Option::as_ref)
                                .is_some_and(|object| {
                                    self.extensions.contains(catalog, object, property)
                                })
                        });
                }
            }
        }
        let values = norn_expr::decision::value_from_runtime(&RuntimeValue::Object(slice))
            .map_err(ActionRefusal::from)?;
        let event = norn_expr::decision::value_from_runtime(&event).map_err(ActionRefusal::from)?;
        let slice = self
            .decision
            .validate_slice(values)
            .map_err(ActionRefusal::from)?;
        let mut event = self
            .decision
            .type_event(event)
            .map_err(ActionRefusal::from)?;
        if let Some(principal) = principal {
            let values = RuntimeValue::Object(principal.values.clone());
            let values =
                norn_expr::decision::value_from_runtime(&values).map_err(ActionRefusal::from)?;
            event = self
                .decision
                .bind_principal(event, values)
                .map_err(ActionRefusal::from)?;
        }
        let evaluated = norn_expr::decision::evaluate(&self.decision, &slice, &event, fuel.lend())
            .map_err(ActionRefusal::from)?;
        fuel.charge(evaluated.units_used)
            .map_err(|_exhausted| refused("the rule exceeded the action fuel"))?;
        if !evaluated.output.commands.is_empty() || !evaluated.output.timers.is_empty() {
            return Err(refused(
                "synchronous rules may emit only facts and links; use declared action commands",
            ));
        }
        Ok(evaluated.output)
    }
}

impl<X> From<norn_expr::decision::DecisionError> for ActionRefusal<X> {
    fn from(error: norn_expr::decision::DecisionError) -> Self {
        use norn_expr::decision::DecisionError;
        if let DecisionError::BudgetExhausted { .. } = error {
            return Self::ExpressionBudgetExceeded {
                limit: crate::limits::ResourceLimitProfile::norn_limits_v1()
                    .turn
                    .fuel_units,
            };
        }
        if let DecisionError::PrincipalInputType { path } = &error {
            return Self::PrincipalInputUnavailable {
                input: path.clone(),
            };
        }
        if let DecisionError::PrincipalInputUnavailable { .. } = error {
            return Self::PrincipalInputUnavailable {
                input: norn_ir::rule::DECIDE_PRINCIPAL_MEMBER.to_owned(),
            };
        }
        refused(error.to_string())
    }
}

pub(crate) fn refused<X>(reason: impl Into<String>) -> ActionRefusal<X> {
    ActionRefusal::UncheckedWriter {
        reason: reason.into(),
    }
}

/// TXN-RULE-1: absence and ambiguity never fall back to a primary-only effect.
pub(crate) fn resolve<'a, X>(
    catalog: &TypeCatalog<'a>,
    call: &ActionCall<'_>,
) -> Result<Option<&'a SynchronousRule>, ActionRefusal<X>> {
    if call.action.create_links.len() > 16 {
        return Err(refused("createLinks exceeds the admitted bound of sixteen"));
    }
    let Some(pin) = &call.action.synchronous_rule else {
        return Ok(None);
    };
    if !matches!(
        call.action.effect_program,
        Some(
            norn_ir::ActionEffectProgram::FireTransition { .. }
                | norn_ir::ActionEffectProgram::UpsertInputObject {
                    write_mode: norn_ir::UpsertWriteMode::CreateOnly,
                    ..
                }
        )
    ) {
        return Err(refused(
            "only transition and create-only actions admit a synchronous writer",
        ));
    }
    let mut matching = catalog
        .action_rules
        .iter()
        .filter(|rule| rule.reference == *pin);
    let result = matching
        .next()
        .ok_or_else(|| ActionRefusal::UnsupportedEffect {
            action_id: call.action.action_id.clone(),
        })?;
    if matching.next().is_some() {
        return Err(refused("the exact writer pin is ambiguous"));
    }
    Ok(Some(result))
}

/// TXN-CLOSED-1: an emitted operation must have an explicit declared writer.
pub(crate) fn writer_target<X>(
    change: &norn_ir::FactChange,
) -> Result<(FactKey, norn_ir::WriteChange), ActionRefusal<X>> {
    use norn_ir::{FactChange, WriteChange};
    let operation = match change {
        FactChange::Create { .. } => WriteChange::Created,
        FactChange::Set { .. } | FactChange::Transition { .. } => WriteChange::Modified,
        FactChange::Delete { .. } => {
            return Err(refused("synchronous action rules cannot delete facts"));
        }
    };
    Ok((crate::decision_commit::fact_key(change), operation))
}
