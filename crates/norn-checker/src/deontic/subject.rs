use norn_ir::deontic::DeonticRule;
use norn_ir::{LawResponse, LawRoot};

pub(super) fn normative_schema(
    object: &norn_ir::ObjectTypeDef,
    rules: &[DeonticRule],
) -> Result<norn_expr::schema::Schema, String> {
    use norn_expr::schema::Schema;
    use std::collections::{BTreeMap, BTreeSet};
    if object.extends.is_some() {
        return Err(
            "normative subject with a supertype requires unsupported inherited-norm grounding"
                .into(),
        );
    }
    let mut predicates: Vec<&norn_ir::v2::core::CoreProgram> = Vec::new();
    for rule in rules {
        let law = &rule.law;
        predicates.extend(law.condition.iter());
        if let LawResponse::Predicate { expression } = &law.response {
            predicates.push(expression);
        }
        predicates.extend(
            rule.exceptions
                .iter()
                .chain(&law.exceptions)
                .map(|exception| &exception.condition),
        );
    }
    let mut read = BTreeSet::new();
    for program in &predicates {
        let admitted = crate::lifecycle_guard::admit(program).map_err(|error| {
            format!("normative predicate is outside the closed subject domain: {error}")
        })?;
        for path in admitted.read_types().keys() {
            if path.alias != "self" || !path.hops.is_empty() {
                return Err("normative predicate reads linked, nested or dynamic subject state outside the closed domain".into());
            }
            read.insert(path.property.0.clone());
        }
    }
    let mut properties = BTreeMap::new();
    let mut projected = Vec::new();
    for id in &read {
        let property = object
            .properties
            .iter()
            .find(|p| &p.id.0 == id)
            .ok_or_else(|| format!("normative predicate reads `{id}`, which is not a stored property of the subject"))?;
        let nullable = property.constraints.nullable;
        let plain = norn_ir::PropertyConstraints {
            nullable,
            ..norn_ir::PropertyConstraints::default()
        };
        if property.computed.is_some() || property.constraints != plain {
            return Err(format!(
                "normative predicate reads `{id}`, whose computed value or constraints are unsupported"
            ));
        }
        let field = closed_field(&property.property_type).ok_or_else(|| {
            format!(
                "normative predicate reads `{id}`, which is not a closed Boolean or enum domain"
            )
        })?;
        properties.insert(
            id.clone(),
            if nullable {
                Schema::Nullable(Box::new(field))
            } else {
                field
            },
        );
        projected.push(property.clone());
    }
    check_projection(object, projected, &predicates)?;
    let required = properties.keys().cloned().collect();
    let subject = Schema::Object {
        properties,
        required,
    };
    Ok(Schema::Object {
        properties: BTreeMap::from([("self".into(), subject)]),
        required: BTreeSet::from(["self".into()]),
    })
}

fn closed_field(property_type: &norn_ir::PropertyType) -> Option<norn_expr::schema::Schema> {
    use norn_expr::schema::Schema;
    use norn_ir::PropertyType as P;
    match property_type {
        P::Boolean {} => Some(Schema::Boolean),
        P::Enum { values } => Some(Schema::String(Some(
            values.iter().map(|v| v.value.clone()).collect(),
        ))),
        P::Text { .. }
        | P::Integer { .. }
        | P::Decimal { .. }
        | P::DecimalBinding { .. }
        | P::Timestamp { .. }
        | P::Date {}
        | P::Duration {}
        | P::Record { .. }
        | P::JsonExt { .. }
        | P::Ref { .. } => None,
    }
}

fn check_projection(
    object: &norn_ir::ObjectTypeDef,
    projected: Vec<norn_ir::Property>,
    predicates: &[&norn_ir::v2::core::CoreProgram],
) -> Result<(), String> {
    use std::collections::BTreeSet;
    let mut closed = object.clone();
    closed.properties = projected;
    closed.implements.clear();
    closed.links.clear();
    closed.owned_collections.clear();
    closed.identity.clear();
    closed.invariants.clear();
    closed.lifecycles.clear();
    closed.accounting_leg = None;
    let objects = [closed];
    let env = norn_expr::ZenTypeEnv::from_artifact_set_for_checking(
        &norn_expr::EntityDefinitions {
            property_types: &[],
            interfaces: &[],
            object_types: &objects,
            extensions: &[],
        },
        &BTreeSet::new(),
        norn_expr::EnvOptions::default(),
    )
    .and_then(|env| env.bind_self(&object.name).map_err(|e| vec![e]))
    .map_err(|_errors| "normative subject projection has no type environment".to_owned())?;
    for program in predicates {
        crate::law_core::admit_law_program(program, &env, object.name.as_str(), &[], false)
            .map_err(|_error| {
                "normative predicate is not Boolean over the closed subject domain".to_owned()
            })?;
    }
    Ok(())
}

#[derive(Default)]
struct Definitions {
    objects: Vec<norn_ir::ObjectTypeDef>,
    interfaces: Vec<norn_ir::InterfaceDef>,
    property_types: Vec<norn_ir::PropertyTypeDef>,
    extensions: Vec<norn_ir::ObjectTypeExtension>,
}

fn definitions(
    artifacts: &[norn_ir::ArtifactEnvelope],
    base: &[norn_ir::ArtifactEnvelope],
) -> Definitions {
    let mut out = Definitions::default();
    for artifact in artifacts.iter().chain(base) {
        if let crate::entity_artifacts::Decoded::Root(root) =
            crate::entity_artifacts::decode_v2(artifact)
        {
            match *root {
                norn_ir::EntityRoot::V2(root) => out.objects.push(root.object_type),
                norn_ir::EntityRoot::V2Interface(root) => out.interfaces.push(root.interface),
                norn_ir::EntityRoot::V2Extension(root) => {
                    out.extensions.push(root.object_type_extension);
                }
                norn_ir::EntityRoot::V2PropertyTypes(root) => {
                    out.property_types.extend(root.property_types);
                }
                norn_ir::EntityRoot::V2Markings(_) | norn_ir::EntityRoot::V1(_) => {}
            }
        }
    }
    out
}

pub(super) fn separate_laws(
    subject: &norn_ir::ObjectTypeDef,
    artifacts: &[norn_ir::ArtifactEnvelope],
    base: &[norn_ir::ArtifactEnvelope],
) -> Result<(), String> {
    use std::collections::BTreeSet;
    let laws: Vec<_> = artifacts
        .iter()
        .chain(base)
        .filter(|a| a.kind() == norn_ir::ArtifactKind::Law)
        .collect();
    if laws.is_empty() {
        return Ok(());
    }
    let mixed = || {
        "mixed ordinary LawIR and normative declarations on one subject require unsupported joint grounding; no inherited law is ignored".to_owned()
    };
    let Definitions {
        objects,
        interfaces,
        property_types,
        extensions,
    } = definitions(artifacts, base);
    if objects
        .iter()
        .any(|o| o.extends.as_ref() == Some(&subject.name))
    {
        return Err(mixed());
    }
    let mut related = BTreeSet::from([subject.name.0.clone()]);
    let mut pending: Vec<String> = subject.implements.iter().map(|i| i.0.clone()).collect();
    while let Some(name) = pending.pop() {
        if !related.insert(name.clone()) {
            continue;
        }
        let interface = interfaces
            .iter()
            .find(|i| i.name.0 == name)
            .ok_or_else(mixed)?;
        pending.extend(interface.extends.iter().map(|i| i.0.clone()));
    }
    let env = norn_expr::ZenTypeEnv::from_artifact_set_for_checking(
        &norn_expr::EntityDefinitions {
            property_types: &property_types,
            interfaces: &interfaces,
            object_types: &objects,
            extensions: &extensions,
        },
        &BTreeSet::new(),
        norn_expr::EnvOptions::default(),
    )
    .map_err(|_errors| mixed())?;
    for artifact in laws {
        let law: norn_ir::LawIR = serde_json::to_value(artifact.payload.to_json_value())
            .and_then(serde_json::from_value)
            .map_err(|_error| mixed())?;
        let root = match &law.scope.root {
            LawRoot::Company(id)
            | LawRoot::App(id)
            | LawRoot::Pack(id)
            | LawRoot::Cell(id)
            | LawRoot::Entity(id) => id,
        };
        let (core_reads, until_reads, owner) =
            law_reads(&law, &objects, &interfaces).ok_or_else(mixed)?;
        if [&law.subject, root]
            .into_iter()
            .chain(&law.scope.object_types)
            .chain(&law.scope.commitments)
            .chain(law.scope.lifecycle_states.iter().map(|s| &s.object_type))
            .chain(owner)
            .any(|name| related.contains(name))
            || core_reads
                .into_iter()
                .any(|(start, program)| core_reaches(&env, start, program, &related))
            || until_reads
                .into_iter()
                .any(|(start, source)| reaches(&env, start, source, &related))
        {
            return Err(mixed());
        }
    }
    Ok(())
}

type LawReads<'l> = (
    Vec<(&'l str, &'l norn_ir::v2::core::CoreProgram)>,
    Vec<(&'l str, &'l str)>,
    Option<&'l String>,
);

fn law_reads<'l>(
    law: &'l norn_ir::LawIR,
    objects: &'l [norn_ir::ObjectTypeDef],
    interfaces: &'l [norn_ir::InterfaceDef],
) -> Option<LawReads<'l>> {
    let mut core_reads: Vec<(&str, &norn_ir::v2::core::CoreProgram)> = law
        .condition
        .iter()
        .chain(law.exceptions.iter().map(|e| &e.condition))
        .map(|p| (law.subject.as_str(), p))
        .collect();
    let until_reads: Vec<(&str, &str)> = match &law.modality {
        norn_ir::LawModality::Until { predicate } => {
            vec![(law.subject.as_str(), predicate.0.as_str())]
        }
        norn_ir::LawModality::Always {}
        | norn_ir::LawModality::Never {}
        | norn_ir::LawModality::Eventually {} => Vec::new(),
    };
    let owner = match &law.response {
        LawResponse::Predicate { expression } => {
            core_reads.push((law.subject.as_str(), expression));
            None
        }
        LawResponse::Invariant {
            object_type,
            invariant_id,
        } => {
            let invariant = objects
                .iter()
                .filter(|o| &o.name.0 == object_type)
                .flat_map(|o| &o.invariants)
                .chain(
                    interfaces
                        .iter()
                        .filter(|i| &i.name.0 == object_type)
                        .flat_map(|i| &i.invariants),
                )
                .find(|i| &i.id.0 == invariant_id)?;
            crate::lifecycle_guard::admit(&invariant.rule.program).ok()?;
            Some(object_type)
        }
        LawResponse::Action { .. }
        | LawResponse::Transition { .. }
        | LawResponse::TranslationPreserves { .. } => return None,
    };
    Some((core_reads, until_reads, owner))
}

fn core_reaches(
    env: &norn_expr::ZenTypeEnv,
    start: &str,
    program: &norn_ir::v2::core::CoreProgram,
    related: &std::collections::BTreeSet<String>,
) -> bool {
    let (mut paths, elements) = crate::law_core::program_self_paths(program);
    for (collection, member) in elements {
        paths.push(vec![collection, member]);
    }
    paths
        .into_iter()
        .any(|path| path_reaches(env, start, &path, related))
}

fn path_reaches(
    env: &norn_expr::ZenTypeEnv,
    start: &str,
    path: &[String],
    related: &std::collections::BTreeSet<String>,
) -> bool {
    if path.is_empty() {
        return true;
    }
    let mut current = vec![start.to_owned()];
    for segment in path {
        let mut next = Vec::new();
        for record in &current {
            let Some(field) = env.record(record).and_then(|r| r.fields.get(segment)) else {
                return true;
            };
            field.ty.records(&mut next);
        }
        if next.iter().any(|name| {
            name.strip_prefix("$intersection:").map_or_else(
                || related.contains(name),
                |members| members.split('&').all(|member| related.contains(member)),
            )
        }) {
            return true;
        }
        current = next;
    }
    false
}

fn reaches(
    env: &norn_expr::ZenTypeEnv,
    start: &str,
    source: &str,
    related: &std::collections::BTreeSet<String>,
) -> bool {
    use norn_expr::SELF_VARIABLE;
    let (Ok(paths), Ok(elements)) = (
        norn_expr::expression_read_paths_with_closures(source, SELF_VARIABLE),
        norn_expr::expression_element_paths(source, SELF_VARIABLE),
    ) else {
        return true;
    };
    let element_walks = elements.into_iter().flat_map(|(collection, reads)| {
        reads.into_iter().map(move |read| {
            if read.is_empty() {
                Vec::new()
            } else {
                collection.iter().chain(&read).cloned().collect()
            }
        })
    });
    paths
        .into_iter()
        .chain(element_walks)
        .any(|path| path_reaches(env, start, &path, related))
}

pub(super) fn admission_subject(
    subject: &str,
    artifacts: &[norn_ir::ArtifactEnvelope],
    base: &[norn_ir::ArtifactEnvelope],
    owner: &norn_ir::ArtifactEnvelope,
) -> Result<norn_ir::ObjectTypeDef, String> {
    for artifact in artifacts.iter().chain(base) {
        let crate::entity_artifacts::Decoded::Root(root) =
            crate::entity_artifacts::decode_v2(artifact)
        else {
            continue;
        };
        let norn_ir::EntityRoot::V2(root) = *root else {
            continue;
        };
        if root.object_type.name.0 != subject {
            continue;
        }
        if crate::scope_conflict(&owner.scope, &artifact.scope).is_some()
            || (artifact.artifact_id != owner.artifact_id
                && !owner.dependencies.iter().any(|d| {
                    d.artifact_id == artifact.artifact_id
                        && d.version.as_deref() == Some(artifact.version.as_str())
                        && d.required
                }))
        {
            return Err("normative subject requires a visible, exact pinned dependency".into());
        }
        return Ok(root.object_type);
    }
    Err("normative subject is not installed or admitted".into())
}
