use super::{body, fail, parse, same_body};
use crate::Violation;
use std::path::Path;

mod catalog;

fn label_flow(file: &syn::File) -> bool {
    same_body(
        file,
        "flows_to",
        "{
            flow_core::flows(
                self.level.rank(),
                self.local_only,
                &self.compartments,
                destination.level.rank(),
                destination.local_only,
                &destination.compartments,
            )
        }",
    )
}

fn clearance(file: &syn::File) -> bool {
    same_body(
        file,
        "actor_clearance",
        "{
    let mut clearance = ClassificationLabel::default();
    let mut reveals = Vec::new();
    for (id, marking) in catalog.iter() {
        if id == marking.id.as_str() && ceiling.is_none_or(|allowed| allowed.contains(id)) && host.reveals(actor, id) {
            clearance = clearance.join(&ClassificationLabel::from_marking(marking));
            reveals.push(id.clone());
        }
    }
    (clearance, reveals)
}",
    ) && super::disclosure::keyed_occurrences(file)
        && same_body(
            file,
            "kept_total",
            "{
    let scope_key = host.scope().key();
    if actor.trim().is_empty() || scope_key.trim().is_empty() {
        return Err(crate::authz::read_denied());
    }
    let (clearance, reveals) = actor_clearance(host, actor, catalog, None);
    let authority = issue_authority(
        store,
        &scope_key,
        actor,
        DisclosureRole::Read,
        clearance,
        reveals,
    );
    store
        .kept_total(&authority, authority.reveals(), object_type, reads)
        .map_err(disclosure_refusal)
}",
        )
        && same_body(
            file,
            "permitted_tally",
            "{
    let scope_key = host.scope().key();
    if actor.trim().is_empty() || scope_key.trim().is_empty() {
        return Err(crate::authz::read_denied());
    }
    let (clearance, reveals) = actor_clearance(host, actor, catalog, granted);
    let authority = issue_authority(
        store,
        &scope_key,
        actor,
        DisclosureRole::Read,
        clearance,
        reveals,
    );
    store
        .permitted_tally(&authority, authority.reveals(), plan, reads)
        .map_err(disclosure_refusal)
}",
        )
        && same_body(
            file,
            "issue_authority",
            "{
            store.issue_caller_authority(AuthorityGrants {
                principal: principal.to_owned(),
                clearance,
                reveals,
                roles: BTreeMap::from([(role, BTreeSet::from([scope_key.to_owned()]))]),
                declassifications: BTreeSet::new(),
            })
        }",
        )
}

fn cell_permission(file: &syn::File) -> bool {
    same_body(
        file,
        "permits_label",
        "{
            (!label.local_only() || role == DisclosureRole::Read)
                && label.flows_to(&self.grants.clearance)
        }",
    ) && same_body(
        file,
        "permits",
        r#"{
        ids.into_iter().all(|id| {
            id != "norn.unknown-lineage"
                && crate::review_subjects::contains_exact(&self.authority.grants.reveals, id)
                && crate::review_subjects::contains_exact(self.reveals, id)
                && self.catalog.get(&MarkingId(id.to_owned())).is_some_and(|marking| {
                    marking.id.as_str() == id
                        && self.authority.permits_label(self.role, &ClassificationLabel::from_marking(marking),)
                })
        })
    }"#,
    )
}

fn marking_mapping(file: &syn::File) -> bool {
    same_body(
        file,
        "from_marking",
        "{
            let level = match marking.severity {
                MarkingSeverity::Low => ClassificationLevel::Low,
                MarkingSeverity::Moderate => ClassificationLevel::Moderate,
                MarkingSeverity::High => ClassificationLevel::High,
                MarkingSeverity::Critical => ClassificationLevel::Critical,
            };
            Self::new(
                level,
                [marking.id.0.clone()],
                flow_core::covers(\"local_only\", marking.id.as_str())
                    || flow_core::covers(\"local_only\", &marking.category),
            )
        }",
    ) && same_body(
        file,
        "rank",
        "{
            match self {
                Self::Public => 0,
                Self::Low => 1,
                Self::Moderate => 2,
                Self::High => 3,
                Self::Critical => 4,
            }
        }",
    )
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let flow = parse(root, "crates/norn-checker/src/ifc/mod.rs")?;
    let labels = parse(root, "crates/norn-checker/src/ifc/flow_core.rs")?;
    if !label_flow(&flow)
        || !marking_mapping(&flow)
        || body(&labels, "flows").is_none()
        || body(&labels, "paths_flow").is_none()
        || body(&labels, "has_grant").is_none()
        || body(&labels, "covers").is_none()
    {
        fail(
            findings,
            "classification flow",
            "each required compartment must have a boundary-matched grant and obey level and local-only ordering",
        );
    }
    let authority = parse(root, "crates/norn-api/src/privacy/cell_disclosure.rs")?;
    if !clearance(&authority) {
        fail(
            findings,
            "actor classification clearance",
            "caller clearance must join only markings the actor is allowed to reveal and retain the requested role and scope",
        );
    }
    let projection = parse(root, "crates/norn-cell/src/disclosure/mod.rs")?;
    if !cell_permission(&projection) {
        fail(
            findings,
            "classification release",
            "release must deny unknown markings and check every record marking against the caller clearance",
        );
    }
    catalog::check(root, findings)
}

#[cfg(test)]
mod tests {
    use super::super::parsed;
    use super::{cell_permission, clearance, label_flow, marking_mapping};

    fn rejects(source: &str, name: &str, old: &str, new: &str, check: fn(&syn::File) -> bool) {
        let mutant = source.replacen(old, new, 1);
        assert_ne!(source, mutant, "{name}");
        assert!(!check(&parsed(&mutant)), "{name}");
    }

    #[test]
    fn classification_flow_uses_both_labels_and_ordering() {
        let source = include_str!("../../../../../../crates/norn-checker/src/ifc/mod.rs");
        assert!(label_flow(&parsed(source)));
        rejects(
            source,
            "missing source compartments",
            "&self.compartments",
            "&destination.compartments",
            label_flow,
        );
        rejects(
            source,
            "wrong clearance",
            "&destination.compartments,",
            "&self.compartments,",
            label_flow,
        );
        rejects(
            source,
            "drop source local only",
            "self.local_only,",
            "false,",
            label_flow,
        );
        rejects(
            source,
            "drop destination level",
            "destination.level.rank(),",
            "self.level.rank(),",
            label_flow,
        );
        let rank_source = source.replace("Self::Critical => 4,", "Self::Critical => 3,");
        assert!(
            !marking_mapping(&parsed(&rank_source)),
            "critical level ordering"
        );
    }

    #[test]
    fn marking_severity_and_locality_reach_the_flow_label() {
        let source = include_str!("../../../../../../crates/norn-checker/src/ifc/mod.rs");
        assert!(marking_mapping(&parsed(source)));
        rejects(
            source,
            "drop marking identity",
            "[marking.id.0.clone()]",
            "[]",
            marking_mapping,
        );
        rejects(
            source,
            "drop category locality",
            "|| flow_core::covers(\"local_only\", &marking.category)",
            "|| false",
            marking_mapping,
        );
    }

    #[test]
    fn clearance_requires_actor_grant_and_flow_is_role_limited() {
        let source =
            include_str!("../../../../../../crates/norn-api/src/privacy/cell_disclosure.rs");
        assert!(clearance(&parsed(source)));
        rejects(
            source,
            "grant all actors",
            "host.reveals(actor, id)",
            "true",
            clearance,
        );
        rejects(
            source,
            "ignore the selected policy",
            "allowed.contains(id)",
            "true",
            clearance,
        );
        rejects(
            source,
            "grant wrong actor",
            "host.reveals(actor, id)",
            "host.reveals(\"other\", id)",
            clearance,
        );
        rejects(
            source,
            "drop reveals from issue_authority",
            "        clearance,\n        reveals,\n        roles:",
            "        clearance,\n        reveals: Vec::new(),\n        roles:",
            clearance,
        );
        rejects(
            source,
            "ignore granted ceiling in permitted_tally",
            "actor_clearance(host, actor, catalog, granted)",
            "actor_clearance(host, actor, catalog, None)",
            clearance,
        );
        for name in ["kept_total", "permitted_tally", "disclosed_batch"] {
            let start = source.find(&format!("fn {name}<")).unwrap();
            let (function, _) = source.get(start..).unwrap().split_once("\n}").unwrap();
            for (tag, old, new) in [
                (
                    "role",
                    "DisclosureRole::Read,",
                    "DisclosureRole::Declassify,",
                ),
                (
                    "seal reveals",
                    "        reveals,\n    );",
                    "        Vec::new(),\n    );",
                ),
                ("forward reveals", "authority.reveals(),", "&[],"),
            ] {
                let mutant = function.replacen(old, new, 1);
                rejects(
                    source,
                    &format!("{name}:{tag}"),
                    function,
                    &mutant,
                    clearance,
                );
            }
        }
    }

    #[test]
    fn unknown_and_unmarked_lineage_cannot_authorize_release() {
        let source = include_str!("../../../../../../crates/norn-cell/src/disclosure/mod.rs");
        assert!(cell_permission(&parsed(source)));
        rejects(
            source,
            "permit unknown lineage",
            "id != \"norn.unknown-lineage\"",
            "true",
            cell_permission,
        );
        rejects(
            source,
            "skip marking clearance",
            "ClassificationLabel::from_marking(marking)",
            "ClassificationLabel::default()",
            cell_permission,
        );
        rejects(
            source,
            "drop sealed authority reveals check",
            "crate::review_subjects::contains_exact(&self.authority.grants.reveals, id)",
            "true",
            cell_permission,
        );
        rejects(
            source,
            "drop narrowing reveals check",
            "crate::review_subjects::contains_exact(self.reveals, id)",
            "true",
            cell_permission,
        );
    }
}
