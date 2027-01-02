use norn_ir::ObjectTypeName;
use serde_json::Value;

use super::made_links::made_links;
use super::{SLOT, Site, World, array, at, codes};

pub(super) fn check(world: &World, site: &mut Site<'_>, action_id: &str, action: &Value) {
    let bindings = array(at(action, "/contract/bindings"));
    let of_type = |binding: &Value| at(binding, "/objectType").as_str().map(str::to_owned);
    let created = |binding: &Value| at(binding, "/mode").as_str() == Some("produce");
    let made = made_links(
        bindings,
        |binding| {
            let object_type = at(binding, "/objectType").as_str().unwrap_or_default();
            (created(binding), object_type)
        },
        |owner| {
            let name = ObjectTypeName(owner.to_owned());
            world.rules.links_in_lineage(&name).unwrap_or_default()
        },
    );
    let stated = array(at(action, "/linkWrites"));
    for (index, binding) in bindings.iter().enumerate() {
        let (true, Some(object_type), Some(name)) = (
            created(binding),
            of_type(binding),
            at(binding, "/name").as_str(),
        ) else {
            continue;
        };
        for link in world.rules.required_links(&ObjectTypeName(object_type)) {
            let set = stated.iter().any(|write| {
                at(write, "/alias").as_str() == Some(name)
                    && at(write, "/link").as_str() == Some(link.as_str())
            });
            let implied = made
                .iter()
                .any(|made| made.link == link && at(made.source, "/name").as_str() == Some(name));
            if !set && !implied {
                site.push(
                    codes::LINK_NOT_SET,
                    &format!("{SLOT}/action/contract/bindings/{index}"),
                    format!(
                        "{action_id}: creates {name} without its required link {link}, so every save is refused; set the link, or make it optional"
                    ),
                );
            }
        }
    }
}
