use std::collections::BTreeMap;

use norn_ir::ObjectTypeName;
use serde_json::Value;

use super::made_links::made_links;
use super::{SLOT, Site, World, array, at, codes};
use crate::inherited_rules::RuleContracts;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsetLink<'a> {
    pub binding: usize,
    pub name: &'a str,
    pub link: String,
}

#[must_use]
pub fn unset_links<'a>(rules: &RuleContracts, action: &'a Value) -> Vec<UnsetLink<'a>> {
    let mut unset = Vec::new();
    let text = |held: &Value, part: &str, asked: &str| at(held, part).as_str() == Some(asked);
    let bindings = array(at(action, "/contract/bindings"));
    let created: Vec<_> = bindings
        .iter()
        .enumerate()
        .filter(|(_, binding)| text(binding, "/mode", "produce"))
        .filter_map(|(index, binding)| {
            let name = at(binding, "/name").as_str()?;
            let object_type = at(binding, "/objectType").as_str()?;
            Some((index, name, object_type))
        })
        .collect();
    let links: BTreeMap<&str, Vec<(String, String)>> = created
        .iter()
        .map(|(_, _, object_type)| {
            let declared = rules.roles_of(&ObjectTypeName((*object_type).to_owned()));
            let links = declared.into_iter().map(|(_, role)| (role.id, role.target));
            (*object_type, links.collect())
        })
        .collect();
    let made = made_links(
        bindings,
        |binding| {
            let object_type = at(binding, "/objectType").as_str().unwrap_or_default();
            (text(binding, "/mode", "produce"), object_type)
        },
        |owner| {
            let held = links.get(owner).into_iter().flatten();
            held.map(|(link, target)| (link.as_str(), target.as_str()))
                .collect()
        },
    );
    let stated = array(at(action, "/linkWrites"));
    let owned = array(at(action, "/ownedRows"));
    for (index, name, object_type) in created {
        let declared = links.get(object_type).into_iter().flatten();
        let declared: Vec<_> = declared.map(|(link, _)| link).collect();
        for link in rules.required_links(&ObjectTypeName(object_type.to_owned())) {
            let mut set = stated
                .iter()
                .map(|write| (write, "/alias", "/link"))
                .chain(owned.iter().map(|rows| (rows, "/binding", "/collection")));
            let set =
                set.any(|(write, from, role)| text(write, from, name) && text(write, role, &link));
            let implied = made
                .iter()
                .any(|made| made.link == link && text(made.source, "/name", name));
            let given = text(action, "/reverses/produced", name)
                && rules.a_reversal_gets(&ObjectTypeName(object_type.to_owned()), &link);
            if !(given || declared.contains(&&link) && (set || implied)) {
                unset.push(UnsetLink {
                    binding: index,
                    name,
                    link,
                });
            }
        }
    }
    unset
}

pub(super) fn check(world: &World, site: &mut Site<'_>, action_id: &str, action: &Value) {
    for UnsetLink {
        binding,
        name,
        link,
    } in unset_links(&world.rules, action)
    {
        site.push(
            codes::LINK_NOT_SET,
            &format!("{SLOT}/action/contract/bindings/{binding}"),
            format!(
                "{action_id}: creates {name} without its required link {link}, so every save is refused; set the link, or make it optional"
            ),
        );
    }
}
