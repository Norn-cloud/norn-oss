use super::{body, fail, parse};
use crate::Violation;
use std::path::Path;

type Adapter = (&'static str, &'static str);

const OBJECT_ROUTES: &[Adapter] = &[
    (
        "mapped",
        r"{
    if actor.trim().is_empty() {
        return Err(read_denied());
    }
    let request = access
        .access(host_scope, actor, capability, object_type, row)
        .map_err(|_denial| read_denied())?;
    let resource = request.resource();
    let physical_scope = host_scope.key();
    let row = row.map(|row| privacy::read_binding::RowFields {
        object_type: &row.object_type,
        id: &row.id,
        scope: &row.scope,
    });
    let binding_matches =
        privacy::read_binding::mapped_read_matches(privacy::read_binding::MappedReadFields {
            actor,
            subject_id: &request.principal().subject_id,
            requested_type: object_type,
            resource_type: &resource.object_type,
            resource_id: &resource.id,
            row,
            physical_scope: &physical_scope,
        });
    if !binding_matches {
        return Err(read_denied());
    }
    Ok(request)
}",
    ),
    (
        "permitted",
        r"{
    mapped(
        host.scope(),
        access,
        actor,
        capability,
        &row.object_type,
        Some(row),
    )
    .is_ok_and(|request| {
        host.read_permitted(&ReadRequest {
            capability,
            access: &request,
        })
    })
}",
    ),
    (
        "new",
        r"{
        Self {
            host,
            access,
            actor,
            uniform_mapping: access.is_row_independent_mapping(),
            by_type: std::collections::BTreeMap::new(),
        }
    }",
    ),
    (
        "decide",
        r"{
        if row.scope != self.host.scope().key() {
            return (false, false);
        }
        if self.uniform_mapping {
            if let Some(cached) = self.by_type.get(&row.object_type) {
                if let Some(pair) = *cached {
                    return pair;
                }
            } else if self
                .host
                .authorizer
                .read_is_row_independent(&row.object_type)
            {
                let pop = permitted(self.host, self.access, self.actor, row, Population);
                let vals = pop && permitted(self.host, self.access, self.actor, row, Values);
                self.by_type
                    .insert(row.object_type.clone(), Some((pop, vals)));
                return (pop, vals);
            } else {
                self.by_type.insert(row.object_type.clone(), None);
            }
        }
        let pop = permitted(self.host, self.access, self.actor, row, Population);
        let vals = pop && permitted(self.host, self.access, self.actor, row, Values);
        (pop, vals)
    }",
    ),
];

const AUTHZ: &[Adapter] = &[
    (
        "scope_fields",
        r"{
    crate::privacy::read_binding::ScopeFields {
        org: &scope.org,
        tenant: scope.tenant.as_deref(),
        workspace: scope.workspace.as_deref(),
        environment: scope.environment.as_deref(),
        business_unit: scope.business_unit.as_deref(),
    }
}",
    ),
    (
        "matches_physical_scope",
        r"{
        crate::privacy::read_binding::scoped_read_matches(
            self.access.scope().map(scope_fields),
            scope_fields(&self.access.resource().scope),
            scope_fields(physical),
            self.capability,
            self.access.action_id(),
        )
    }",
    ),
    (
        "read_unconditional",
        r"{
        let physical = self.scope.authz_key();
        let access = request.access;
        let matches = request.matches_physical_scope(&physical);
        let bound = access.clone().with_physical_scope(physical);
        let bound_request = ReadRequest {
            capability: request.capability,
            access: &bound,
        };
        matches
            && self.authorizer.read(&bound_request).is_ok()
            && self.authorizer.read_unconditional(&bound_request)
    }",
    ),
];

const HOST: &[Adapter] = &[(
    "read_permitted",
    r"{
        let physical = self.scope.authz_key();
        let access = request.access;
        let matches = request.matches_physical_scope(&physical);
        let bound = access.clone().with_physical_scope(physical);
        let allowed = self
            .authorizer
            .read(&ReadRequest {
                capability: request.capability,
                access: &bound,
            })
            .is_ok();
        matches && allowed
    }",
)];

const POLICY: &[Adapter] = &[(
    "evaluate_read",
    r#"{
        let snapshot = self.snapshot();
        if snapshot.fail_closed {
            return false;
        }
        let subject = &request.access.principal().subject_id;
        let Some(actor) = current_actor(subject) else {
            return false;
        };
        if !crate::privacy::read_binding::policy_read_matches(
            &actor.user_id,
            subject,
            request.capability,
            request.access.capability(),
            request.access.action_id(),
        ) {
            return false;
        }
        let object_type = request.access.resource().object_type.as_str();
        if object_type.starts_with("norn.") {
            return false;
        }
        if snapshot.declared_reads.governs(object_type) {
            let caller = ReadCaller {
                subject_id: &actor.user_id,
                roles: &actor.roles,
                actor_kind: if actor.actor_kind == ActorKind::Service {
                    "service"
                } else {
                    "user"
                },
                attributes: &actor.attributes,
                verified: actor.verified,
            };
            return if unconditional {
                snapshot
                    .declared_reads
                    .unconditional(&caller, request.access)
            } else {
                snapshot
                    .declared_reads
                    .permits_request(&caller, request.access)
            };
        }
    }"#,
)];

const LINKS: &[(&str, &[Adapter])] = &[
    ("crates/norn-api/src/object_routes.rs", OBJECT_ROUTES),
    ("crates/norn-api/src/authz.rs", AUTHZ),
    ("crates/norn-api/src/host.rs", HOST),
    ("crates/norn-api/src/policy.rs", POLICY),
];

fn bound(file: &syn::File, name: &'static str, expected: &str) -> bool {
    let Some(actual) = body(file, name) else {
        return false;
    };
    let Ok(contract) = syn::parse_str::<syn::Block>(expected) else {
        return false;
    };
    if name == "evaluate_read" {
        actual.stmts.starts_with(&contract.stmts)
            && matches!(actual.stmts.strip_prefix(contract.stmts.as_slice()),
                Some([syn::Stmt::Expr(syn::Expr::Match(gate), None)])
                    if syn::parse_str::<syn::Expr>("request.capability").is_ok_and(|wanted| wanted == *gate.expr))
    } else {
        *actual == contract
    }
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    for &(path, adapters) in LINKS {
        let file = parse(root, path)?;
        for &(name, expected) in adapters {
            if !bound(&file, name, expected) {
                fail(
                    findings,
                    "read authority binding",
                    &format!(
                        "{path}::{name} must preserve the caller, capability, resource, physical scope and policy result"
                    ),
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{AUTHZ, HOST, OBJECT_ROUTES, POLICY, bound};
    use crate::assurance::mediation::wiring::parsed;

    const ROUTES_SOURCE: &str =
        include_str!("../../../../../../crates/norn-api/src/object_routes.rs");
    const HOST_SOURCE: &str = include_str!("../../../../../../crates/norn-api/src/host.rs");
    const AUTHZ_SOURCE: &str = include_str!("../../../../../../crates/norn-api/src/authz.rs");
    const POLICY_SOURCE: &str = include_str!("../../../../../../crates/norn-api/src/policy.rs");

    type Mutation = (
        &'static str,
        &'static [super::Adapter],
        &'static str,
        &'static str,
        &'static str,
    );

    const MUTATIONS: &[Mutation] = &[
        (
            ROUTES_SOURCE,
            OBJECT_ROUTES,
            "mapped",
            "subject_id: &request.principal().subject_id",
            "subject_id: actor",
        ),
        (
            ROUTES_SOURCE,
            OBJECT_ROUTES,
            "mapped",
            "if !binding_matches",
            "if binding_matches",
        ),
        (
            ROUTES_SOURCE,
            OBJECT_ROUTES,
            "mapped",
            "id: &row.id",
            "id: &resource.id",
        ),
        (
            ROUTES_SOURCE,
            OBJECT_ROUTES,
            "permitted",
            "host.read_permitted",
            "host.read_unconditional",
        ),
        (
            ROUTES_SOURCE,
            OBJECT_ROUTES,
            "decide",
            "self.actor, row, Population",
            "actor, row, Population",
        ),
        (
            ROUTES_SOURCE,
            OBJECT_ROUTES,
            "decide",
            "if self.uniform_mapping",
            "if true",
        ),
        (
            ROUTES_SOURCE,
            OBJECT_ROUTES,
            "new",
            "uniform_mapping: access.is_row_independent_mapping()",
            "uniform_mapping: true",
        ),
        (
            HOST_SOURCE,
            HOST,
            "read_permitted",
            "matches && allowed",
            "true && allowed",
        ),
        (
            AUTHZ_SOURCE,
            AUTHZ,
            "read_unconditional",
            "matches\n            && self.authorizer.read",
            "true && self.authorizer.read",
        ),
        (
            AUTHZ_SOURCE,
            AUTHZ,
            "matches_physical_scope",
            "scope_fields(&self.access.resource().scope)",
            "scope_fields(physical)",
        ),
        (
            AUTHZ_SOURCE,
            AUTHZ,
            "scope_fields",
            "scope.environment.as_deref()",
            "None",
        ),
        (
            POLICY_SOURCE,
            POLICY,
            "evaluate_read",
            "request.access.capability()",
            "request.access.action_id()",
        ),
        (
            POLICY_SOURCE,
            POLICY,
            "evaluate_read",
            "if !crate::privacy::read_binding::policy_read_matches",
            "if crate::privacy::read_binding::policy_read_matches",
        ),
        (
            POLICY_SOURCE,
            POLICY,
            "evaluate_read",
            "current_actor(subject)",
            "current_actor(other)",
        ),
        (
            POLICY_SOURCE,
            POLICY,
            "evaluate_read",
            "        if object_type.starts_with(\"norn.\") {\n            return false;\n        }\n",
            "",
        ),
        (
            POLICY_SOURCE,
            POLICY,
            "evaluate_read",
            "if object_type.starts_with(\"norn.\")",
            "if !unconditional && object_type.starts_with(\"norn.\")",
        ),
    ];

    #[test]
    fn production_reads_bind_request_identity_scope_and_policy() {
        for (adapters, source) in [
            (OBJECT_ROUTES, ROUTES_SOURCE),
            (AUTHZ, AUTHZ_SOURCE),
            (HOST, HOST_SOURCE),
            (POLICY, POLICY_SOURCE),
        ] {
            let file = parsed(source);
            for &(name, expected) in adapters {
                assert!(bound(&file, name, expected), "{name}");
            }
        }
        for &(source, adapters, name, before, after) in MUTATIONS {
            let mutant = source.replace(before, after);
            assert_ne!(source, mutant, "missing mutation in {name}");
            let &(_, expected) = adapters
                .iter()
                .find(|(key, _)| *key == name)
                .expect("named adapter");
            assert!(
                !bound(&parsed(&mutant), name, expected),
                "{name} accepted {before}"
            );
        }
    }
}
