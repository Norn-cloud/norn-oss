use std::collections::BTreeMap;

use super::{Checker, EffectiveObjects, error, pointer, span_at};

impl Checker<'_, '_> {
    pub(super) fn effective_objects(&mut self) -> EffectiveObjects {
        let mut out = BTreeMap::new();
        for (index, def) in self.model.object_types.iter().enumerate() {
            let registered = self
                .types
                .get(&def.name)
                .is_some_and(|entry| entry.local == Some(index));
            if registered {
                let object_type = self.effective(def);
                let links = self.effective_links(&def.name);
                out.insert(index, (object_type, links));
            }
        }
        out
    }

    pub(super) fn check_registered(&mut self) {
        let roles = crate::concept_roles::resolve(self.model, self.context.base);
        let definitions = self
            .model
            .interfaces
            .iter()
            .enumerate()
            .map(|(i, d)| (i, d.name.as_str(), self.roots.interfaces))
            .chain(
                self.model
                    .object_types
                    .iter()
                    .enumerate()
                    .map(|(i, d)| (i, d.name.as_str(), self.roots.object_types)),
            );
        for (index, name, root) in definitions {
            if let Some(Err(conflict)) = roles.get(name) {
                let (code, field): (_, &[&str]) = match conflict {
                    norn_ir::RoleConflict::Inherited => ("core.graph.role_conflict", &[]),
                    norn_ir::RoleConflict::Declared => ("core.graph.role_mismatch", &["role"]),
                };
                let mut diagnostic = error(
                    code,
                    format!("concept {name} has incompatible declared or inherited roles"),
                    span_at(&pointer(root, &index.to_string()), field),
                );
                let (expected_role, actual_role) = match conflict {
                    norn_ir::RoleConflict::Inherited => (
                        "consistent single ontology role across inherited parents/interfaces",
                        "conflicting inherited roles",
                    ),
                    norn_ir::RoleConflict::Declared => (
                        "declared role matching inherited parent/interface role",
                        "declared role contradicts inherited role",
                    ),
                };
                diagnostic.witness = Some(crate::DiagnosticWitness::core_link(
                    name,
                    "inherited_role_contract",
                    "role",
                    expected_role,
                    actual_role,
                ));
                self.out.push(diagnostic);
            }
        }
        for (index, def) in self.model.interfaces.iter().enumerate() {
            self.check_interface(index, def);
        }
        for (index, def) in self.model.object_types.iter().enumerate() {
            self.check_object_type(index, def);
        }
        for (index, extension) in self.model.extensions.iter().enumerate() {
            self.check_extension(index, extension);
        }
        self.check_member_conflicts();
    }
}
