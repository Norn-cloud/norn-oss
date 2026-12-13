use std::collections::{BTreeMap, BTreeSet};

use norn_ir::verification::{LawIR, LawModality, LawResponse};
use norn_ir::{ObjectTypeDef, ObjectTypeName, ZenExpression};

type Links = BTreeMap<ObjectTypeName, BTreeMap<String, BTreeSet<ObjectTypeName>>>;

pub(super) struct PathCatalog<'a> {
    objects: &'a BTreeMap<ObjectTypeName, ObjectTypeDef>,
    targets: BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>>,
    links: Links,
}

impl<'a> PathCatalog<'a> {
    pub(super) fn new(objects: &'a BTreeMap<ObjectTypeName, ObjectTypeDef>) -> Self {
        let mut targets = BTreeMap::<_, BTreeSet<_>>::new();
        for object in objects.values() {
            let mut current = Some(object);
            for _ in 0..objects.len() {
                let Some(definition) = current else { break };
                let aliases = definition
                    .implements
                    .iter()
                    .map(|interface| ObjectTypeName(interface.as_str().to_owned()));
                for name in std::iter::once(definition.name.clone()).chain(aliases) {
                    targets.entry(name).or_default().insert(object.name.clone());
                }
                current = definition
                    .extends
                    .as_ref()
                    .and_then(|parent| objects.get(parent));
            }
        }
        let mut links = Links::new();
        for definition in objects.values() {
            for link in &definition.links {
                let Some(destinations) = targets.get(&link.target) else {
                    continue;
                };
                links
                    .entry(definition.name.clone())
                    .or_default()
                    .entry(link.id.as_str().to_owned())
                    .or_default()
                    .extend(destinations.iter().cloned());
                if let Some(inverse) = &link.inverse {
                    for destination in destinations {
                        links
                            .entry(destination.clone())
                            .or_default()
                            .entry(inverse.as_str().to_owned())
                            .or_default()
                            .insert(definition.name.clone());
                    }
                }
            }
        }
        Self {
            objects,
            targets,
            links,
        }
    }

    pub(super) fn implementations(
        &self,
        name: &ObjectTypeName,
    ) -> impl Iterator<Item = &ObjectTypeName> {
        self.targets.get(name).into_iter().flatten()
    }

    pub(super) fn add_law_reads(
        &self,
        law: &LawIR,
        subjects: &mut BTreeSet<ObjectTypeName>,
    ) -> bool {
        let source = ObjectTypeName(law.subject.clone());
        let until_ok = match &law.modality {
            LawModality::Until { predicate } => self.expression_reads(&source, predicate, subjects),
            LawModality::Always {} | LawModality::Never {} | LawModality::Eventually {} => true,
        };
        if !until_ok {
            return false;
        }
        let mut predicates = law
            .condition
            .iter()
            .chain(law.exceptions.iter().map(|exception| &exception.condition));
        if !predicates.all(|program| self.law_program_reads(&source, program, subjects)) {
            return false;
        }
        match &law.response {
            LawResponse::Predicate { expression } => {
                self.law_program_reads(&source, expression, subjects)
            }
            LawResponse::TranslationPreserves {
                target_type,
                assignments,
                observation,
            } => {
                assignments
                    .values()
                    .chain([&observation.source])
                    .all(|program| self.snapshot_reads(&source, program, subjects))
                    && self.snapshot_reads(
                        &ObjectTypeName(target_type.clone()),
                        &observation.target,
                        subjects,
                    )
            }
            LawResponse::Invariant {
                object_type,
                invariant_id,
            } => {
                let owner = ObjectTypeName(object_type.clone());
                self.objects
                    .get(&owner)
                    .and_then(|object| {
                        object
                            .invariants
                            .iter()
                            .find(|invariant| invariant.id.as_str() == invariant_id)
                    })
                    .is_some_and(|invariant| {
                        self.core_reads(&owner, &invariant.rule.program, subjects)
                    })
            }
            LawResponse::Transition {
                object_type,
                property,
                transition_id,
            } => {
                let owner = ObjectTypeName(object_type.clone());
                self.objects
                    .get(&owner)
                    .and_then(|object| {
                        object
                            .lifecycles
                            .iter()
                            .find(|lifecycle| lifecycle.property.as_str() == property)
                    })
                    .and_then(|lifecycle| {
                        lifecycle
                            .transitions
                            .iter()
                            .find(|transition| transition.id.as_str() == transition_id)
                    })
                    .is_some_and(|transition| {
                        transition
                            .guards
                            .iter()
                            .all(|guard| self.core_reads(&owner, guard, subjects))
                    })
            }
            LawResponse::Action { .. } => true,
        }
    }

    fn core_reads(
        &self,
        source: &ObjectTypeName,
        program: &norn_ir::v2::core::CoreProgram,
        subjects: &mut BTreeSet<ObjectTypeName>,
    ) -> bool {
        crate::lifecycle_guard::admit(program)
            .is_ok_and(|core| self.follow_reads(source, &core, subjects))
    }

    fn snapshot_reads(
        &self,
        source: &ObjectTypeName,
        program: &norn_ir::v2::core::CoreProgram,
        subjects: &mut BTreeSet<ObjectTypeName>,
    ) -> bool {
        crate::lifecycle_guard::admit_snapshot(program)
            .is_ok_and(|core| self.follow_reads(source, &core, subjects))
    }

    fn follow_reads(
        &self,
        source: &ObjectTypeName,
        core: &norn_core::AdmittedCore,
        subjects: &mut BTreeSet<ObjectTypeName>,
    ) -> bool {
        core.read_types()
            .keys()
            .all(|path| self.follow(source, std::slice::from_ref(&path.property.0), subjects))
    }

    fn law_program_reads(
        &self,
        source: &ObjectTypeName,
        program: &norn_ir::v2::core::CoreProgram,
        subjects: &mut BTreeSet<ObjectTypeName>,
    ) -> bool {
        let (mut paths, elements) = crate::law_core::program_self_paths(program);
        for (collection, member) in elements {
            paths.push(vec![collection, member]);
        }
        paths
            .into_iter()
            .all(|path| !path.is_empty() && self.follow(source, &path, subjects))
    }

    fn expression_reads(
        &self,
        source: &ObjectTypeName,
        expression: &ZenExpression,
        subjects: &mut BTreeSet<ObjectTypeName>,
    ) -> bool {
        let paths = norn_expr::expression_read_paths_with_closures(expression.as_str(), "self");
        let elements = norn_expr::expression_element_paths(expression.as_str(), "self");
        let (Ok(mut paths), Ok(elements)) = (paths, elements) else {
            return false;
        };
        for (collection, members) in elements {
            paths.extend(
                members
                    .into_iter()
                    .map(|member| collection.iter().cloned().chain(member).collect()),
            );
        }
        paths
            .into_iter()
            .all(|path| !path.is_empty() && self.follow(source, &path, subjects))
    }

    fn follow(
        &self,
        source: &ObjectTypeName,
        path: &[String],
        subjects: &mut BTreeSet<ObjectTypeName>,
    ) -> bool {
        let Some((member, rest)) = path.split_first() else {
            return true;
        };
        if let Some(targets) = self.links.get(source).and_then(|links| links.get(member)) {
            subjects.extend(targets.iter().cloned());
            return targets
                .iter()
                .all(|target| self.follow(target, rest, subjects));
        }
        self.objects.get(source).is_some_and(|object| {
            object
                .properties
                .iter()
                .any(|property| property.id.as_str() == member)
        })
    }
}
