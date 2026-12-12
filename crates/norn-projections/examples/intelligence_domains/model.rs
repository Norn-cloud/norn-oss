//! Typed `EntityIR` v2 declarations. No compiler inputs or expected answers.
use norn_ir::{
    ArtifactDependency, ArtifactEnvelope, ArtifactKind, ArtifactLifecycle, ArtifactPayload,
    ArtifactProvenance, EntityRootV2, EnumValue, Lifecycle, LifecycleEnding, LifecycleOutcome,
    Link, LinkCardinality, LinkId, Multiplicity, ObjectTypeDef, ObjectTypeName, Property,
    PropertyId, PropertyType, ProvenanceSource, SUPPORTED_IR_VERSION, ScopeRef, Transition,
    TransitionId,
};

use super::Result;

pub(super) fn entity(
    kind: &str,
    fields: &[(&str, PropertyType)],
    parent: Option<(&str, &str)>,
    flow: Option<([&str; 3], [&str; 2])>,
) -> Result<ArtifactEnvelope> {
    let (namespace, name) = kind.split_once('.').ok_or("unqualified type")?;
    let mut object = ObjectTypeDef {
        name: ObjectTypeName(kind.into()),
        immutable: false,
        role: None,
        description: None,
        status: norn_ir::ResourceStatus::default(),
        extends: None,
        implements: vec![],
        properties: fields
            .iter()
            .map(|(id, ty)| property(id, ty.clone()))
            .collect(),
        links: vec![],
        owned_collections: vec![],
        identity: vec![],
        invariants: vec![],
        lifecycles: vec![],
        markings: vec![],
        accounting_leg: None,
        distinct_from: vec![],
        consumption: norn_ir::ConsumptionMode::default(),
    };
    let mut dependencies = vec![];
    if let Some((role, target)) = parent {
        dependencies.push(ArtifactDependency {
            artifact_id: format!("{target}.entity"),
            kind: ArtifactKind::Entity,
            version: Some("1.0.0".into()),
            required: true,
        });
        object.links.push(Link {
            id: LinkId(role.into()),
            target: ObjectTypeName(target.into()),
            cardinality: LinkCardinality {
                to: Multiplicity::One,
                from: Multiplicity::Many,
                required: true,
            },
            acyclic: false,
            inverse: None,
            properties: vec![],
            description: None,
        });
    }
    if let Some((states, steps)) = flow {
        add_lifecycle(&mut object, states, steps);
    }
    let root = EntityRootV2 {
        entity_version: norn_ir::EntityIrVersion::default(),
        object_type: object,
        mutation_authority: None,
        extensions: None,
    };
    Ok(ArtifactEnvelope {
        ir_version: SUPPORTED_IR_VERSION.into(),
        artifact_id: format!("{kind}.entity"),
        namespace: namespace.into(),
        name: name.into(),
        version: "1.0.0".into(),
        lifecycle: ArtifactLifecycle::Active,
        scope: ScopeRef {
            tenant_id: Some("sample".into()),
            ..ScopeRef::default()
        },
        dependencies,
        provenance: ArtifactProvenance {
            source: ProvenanceSource::System,
            source_path: None,
            actor_id: None,
            created_at: None,
        },
        payload: ArtifactPayload::Entity(serde_json::from_value(serde_json::to_value(root)?)?),
    })
}

fn add_lifecycle(object: &mut ObjectTypeDef, states: [&str; 3], [start, finish]: [&str; 2]) {
    let [first, middle, last] = states;
    object.properties.push(property(
        "phase",
        PropertyType::Enum {
            values: states
                .into_iter()
                .map(|value| EnumValue {
                    value: value.into(),
                    description: None,
                })
                .collect(),
        },
    ));
    object.lifecycles.push(Lifecycle {
        property: PropertyId("phase".into()),
        description: None,
        initial: vec![first.into()],
        terminal: vec![last.into()],
        immutable: vec![],
        transitions: vec![
            transition(start, first, middle),
            transition(finish, middle, last),
        ],
        path_properties: vec![],
        endings: vec![LifecycleEnding {
            state: last.into(),
            outcome: LifecycleOutcome::Completed,
        }],
        events: vec![],
    });
}

fn property(id: &str, property_type: PropertyType) -> Property {
    Property {
        id: PropertyId(id.into()),
        property_type,
        protected: false,
        origin: None,
        immutable_after_create: norn_ir::PropertyUpdatePolicy::default(),
        description: None,
        constraints: norn_ir::PropertyConstraints::default(),
        default: None,
        markings: vec![],
        computed: None,
        currency_field: None,
        semantic_unit: None,
    }
}

fn transition(id: &str, from: &str, to: &str) -> Transition {
    Transition {
        id: TransitionId(id.into()),
        from: vec![from.into()],
        to: to.into(),
        description: None,
        guards: vec![],
        guard_refusal_code: None,
        trigger: None,
        mode: None,
        compensated_by: None,
    }
}
