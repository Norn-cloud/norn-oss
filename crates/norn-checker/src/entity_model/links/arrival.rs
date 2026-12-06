//! Merge declarations into an effective member namespace.
use super::{
    Checker, InterfaceName, LinkCardinality, LinkTable, Member, MemberKind, ObjectTypeName, Origin,
    cardinality_narrows,
};

impl<'a> Checker<'a, '_> {
    /// Add one member to a table: an override replaces what it narrows, and
    /// a collision is reported.
    pub(super) fn arrive(
        &mut self,
        table: &mut LinkTable<'a>,
        member: Member<'a>,
        name: &'a ObjectTypeName,
    ) {
        let id = member.id();
        let Some(existing) = table.get(id).copied() else {
            table.insert(id, member);
            return;
        };
        let own = Origin::Type(name);
        match (existing.kind, member.kind) {
            (MemberKind::Inverse(first), MemberKind::Inverse(second))
                if std::ptr::eq(first.link, second.link) => {}
            (MemberKind::Inverse(_), MemberKind::Inverse(decl)) => {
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
                    for interface in self.held_interfaces(name) {
                        if let Some(def) = self
                            .interfaces
                            .get(&InterfaceName(interface.to_owned()))
                            .map(|i| i.def)
                        {
                            for required in def.links.iter().filter(|r| r.id.as_str() == id) {
                                if self.target_narrows(decl.source, &required.target) != Some(true)
                                    || !cardinality_narrows(
                                        LinkCardinality {
                                            to: decl.link.cardinality.from,
                                            from: decl.link.cardinality.to,
                                            required: false,
                                        },
                                        required.cardinality,
                                    )
                                {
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
}
