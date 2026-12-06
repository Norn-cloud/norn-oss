//! Merge declarations into an effective member namespace and check shared
//! inverse conformance across every contributor.
use super::{
    Checker, InterfaceLink, InterfaceName, LinkCardinality, LinkDecl, LinkTable, Member,
    MemberKind, Multiplicity, ObjectTypeName, Origin, Span, cardinality_narrows, link_witness,
};

impl<'a> Checker<'a, '_> {
    /// Add one member to a table: an override replaces what it narrows, shared
    /// inverse contributors are all retained for downstream interface checks,
    /// and a collision is reported.
    pub(super) fn arrive(
        &mut self,
        table: &mut LinkTable<'a>,
        member: Member<'a>,
        name: &'a ObjectTypeName,
    ) {
        let id = member.id();
        let Some(existing) = table.get(id).cloned() else {
            table.insert(id, member);
            return;
        };
        let own = Origin::Type(name);
        match (&existing.kind, &member.kind) {
            (MemberKind::Inverse(first_decls), MemberKind::Inverse(second_decls)) => {
                let Some(&decl) = second_decls.first() else {
                    return;
                };
                if first_decls
                    .iter()
                    .any(|first| std::ptr::eq(first.link, decl.link))
                {
                    return;
                }
                let env = self.expression_env.get_or_insert_with(|| {
                    super::super::expression_env(&self.model, &self.context)
                });
                let shared = env.as_ref().is_ok_and(|env| {
                    env.record(name.as_str())
                        .and_then(|record| record.fields.get(id))
                        .is_some_and(|field| {
                            matches!(field.source, norn_expr::env::FieldSource::Inverse { .. })
                        })
                });
                if shared {
                    if let Some(entry) = table.get_mut(id)
                        && let MemberKind::Inverse(decls) = &mut entry.kind
                    {
                        decls.push(decl);
                    }
                    let combined = match table.get(id).map(|entry| &entry.kind) {
                        Some(MemberKind::Inverse(decls)) => decls.clone(),
                        Some(MemberKind::Property(_) | MemberKind::Link(_)) | None => {
                            return;
                        }
                    };
                    let sources_overlap = self.inverse_sources_overlap(&combined);
                    for interface in self.held_interfaces(name) {
                        if let Some(def) = self
                            .interfaces
                            .get(&InterfaceName(interface.to_owned()))
                            .map(|i| i.def)
                        {
                            for required in def.links.iter().filter(|r| r.id.as_str() == id) {
                                let mut violates = false;
                                for &contributor in &combined {
                                    if self.target_narrows(contributor.source, &required.target)
                                        != Some(true)
                                        || !cardinality_narrows(
                                            inverse_view(contributor, sources_overlap),
                                            required.cardinality,
                                        )
                                    {
                                        violates = true;
                                        break;
                                    }
                                }
                                if violates {
                                    self.report_conflict(&existing, &member, name);
                                }
                            }
                        }
                    }
                } else {
                    self.report_conflict(&existing, &member, name);
                }
            }
            (
                MemberKind::Property(_) | MemberKind::Link(_),
                MemberKind::Property(_) | MemberKind::Link(_),
            ) if existing.origin == member.origin => {}
            (MemberKind::Property(_), MemberKind::Property(_)) => {
                if member.origin == own {
                    table.insert(id, member);
                }
            }
            (MemberKind::Link(_), MemberKind::Link(_)) if member.origin == own => {
                table.insert(id, member);
            }
            _ => self.report_conflict(&existing, &member, name),
        }
    }

    pub(super) fn check_inverse_link_conformance(
        &mut self,
        child_name: &str,
        name: &str,
        requirement: &InterfaceLink,
        decls: &[LinkDecl<'a>],
        at: Span,
    ) {
        let Some(&first) = decls.first() else {
            return;
        };
        let id = requirement.id.as_str();
        let expected =
            link_witness::format_link_contract(&requirement.target, requirement.cardinality);
        let sources_overlap = self.inverse_sources_overlap(decls);
        let first_view = inverse_view(first, sources_overlap);
        let first_actual = format!(
            "inverse({})",
            link_witness::format_link_contract(first.source, first_view)
        );
        if requirement.cardinality.to != Multiplicity::Many {
            self.out.push(link_witness::inverse_requires_forward_link(
                child_name,
                name,
                id,
                expected,
                first_actual,
                at,
            ));
            return;
        }
        let mut reported_widened = false;
        for &decl in decls {
            let view = inverse_view(decl, sources_overlap);
            let actual = format!(
                "inverse({})",
                link_witness::format_link_contract(decl.source, view)
            );
            if self.target_narrows(decl.source, &requirement.target) == Some(false) {
                self.out.push(link_witness::inverse_target_mismatch(
                    child_name,
                    name,
                    id,
                    decl.source,
                    &requirement.target,
                    expected.clone(),
                    actual.clone(),
                    at.clone(),
                ));
            }
            if !reported_widened && !cardinality_narrows(view, requirement.cardinality) {
                reported_widened = true;
                self.out.push(link_witness::inverse_widens_cardinality(
                    child_name,
                    name,
                    id,
                    expected.clone(),
                    actual,
                    at.clone(),
                ));
            }
        }
    }

    /// True when two distinct links contributing to the same inverse role have
    /// overlapping source types (for example, a subtype inherits one link and
    /// declares another), allowing one source instance to target multiple
    /// objects and widening the combined inverse role's `from` to `many`.
    fn inverse_sources_overlap(&self, decls: &[LinkDecl<'a>]) -> bool {
        for (idx, left) in decls.iter().enumerate() {
            for right in decls.iter().skip(idx.saturating_add(1)) {
                if left.source == right.source
                    || self.target_narrows(left.source, right.source) == Some(true)
                    || self.target_narrows(right.source, left.source) == Some(true)
                {
                    return true;
                }
            }
        }
        false
    }
}

const fn inverse_view(decl: LinkDecl<'_>, sources_overlap: bool) -> LinkCardinality {
    LinkCardinality {
        to: decl.link.cardinality.from,
        from: if sources_overlap {
            Multiplicity::Many
        } else {
            decl.link.cardinality.to
        },
        required: false,
    }
}
