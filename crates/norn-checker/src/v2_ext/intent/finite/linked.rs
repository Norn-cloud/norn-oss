#[cfg(test)]
mod inherited_tests;
pub(super) mod multiple;

use std::collections::BTreeMap;

use norn_ir::{Link as StoredLink, LinkCardinality, Multiplicity, SliceDeclaration, SliceKey};
use serde_json::{Map, Value};

use super::{BindingMode, EXT, ResourceBinding, Result, Subject, at, limited};

const REQUIRED_TO_ONE: LinkCardinality = LinkCardinality {
    to: Multiplicity::One,
    from: Multiplicity::Many,
    required: true,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Link<'a> {
    pub(super) name: &'a str,
    pub(super) target: &'a str,
}

#[derive(Clone, Copy)]
pub(super) enum Group<'a> {
    Single(Link<'a>),
    Pair([Link<'a>; 2]),
}

impl<'a> Group<'a> {
    pub(super) fn targets(self) -> impl Iterator<Item = &'a str> {
        let (first, other) = match self {
            Self::Single(link) => (link.target, None),
            Self::Pair([a, b]) => (a.target, (b.target != a.target).then_some(b.target)),
        };
        std::iter::once(first).chain(other)
    }

    pub(super) fn links(&self) -> &[Link<'a>] {
        match self {
            Self::Single(link) => std::slice::from_ref(link),
            Self::Pair(links) => links,
        }
    }
}

pub(super) fn group<'a>(subject: &Subject<'a>) -> Result<Option<Group<'a>>> {
    let declared: Vec<_> = declarations(subject)?.into_values().collect();
    match declared.as_slice() {
        [] => Ok(None),
        [only] => Ok(Some(Group::Single(*only))),
        [left, right] => Ok(Some(Group::Pair([*left, *right]))),
        _ => Err("row induction supports at most two mandatory links".into()),
    }
}

pub(super) fn inspect<'a>(subject: &Subject<'a>) -> Result<Option<Link<'a>>> {
    let mut declared = declarations(subject)?;
    if declared.len() > 1 {
        return Err("linked row proofs require exactly one local link".to_owned());
    }
    Ok(declared.pop_first().map(|(_, link)| link))
}

pub(super) fn declarations<'a>(subject: &Subject<'a>) -> Result<BTreeMap<&'a str, Link<'a>>> {
    if subject.name.is_empty() {
        return Err("missing object type name".to_owned());
    }
    let stored_object = subject
        .payload
        .get("objectType")
        .and_then(Value::as_object)
        .ok_or("missing object type")?;
    if stored_object
        .get("name")
        .is_some_and(|name| name.as_str() != Some(subject.name))
    {
        return Err("inconsistent stored object type name".to_owned());
    }
    let Some(raw_links) = stored_object.get("links") else {
        return Ok(BTreeMap::new());
    };
    let stored_links = raw_links.as_array().ok_or("malformed stored links")?;
    if !(1..=16).contains(&stored_links.len()) {
        return Err("expected 1 to 16 local mandatory links".to_owned());
    }
    let typed_object = at(at(subject.payload, EXT), "/object")
        .as_object()
        .ok_or("missing typed object")?;
    if typed_object
        .get("name")
        .is_some_and(|typed_name| typed_name.as_str() != Some(subject.name))
    {
        return Err("inconsistent typed object name".to_owned());
    }
    let typed = typed_object
        .get("links")
        .and_then(Value::as_object)
        .ok_or("missing typed links")?;
    let inherited = super::lineage::inherited_links(subject)?;
    if typed.len().checked_sub(inherited.len()) != Some(stored_links.len()) {
        return Err("link declarations differ in size".into());
    }
    let mut implicit_targets = std::collections::BTreeSet::new();
    for (name, link) in &inherited {
        if typed.get(name) != Some(link) {
            return Err(format!("inconsistent inherited link {name}"));
        }
        check_no_property_collision(stored_object, typed_object, name)?;
        implicit_targets.insert(
            link.get("target")
                .and_then(Value::as_str)
                .ok_or("missing inherited target")?,
        );
    }
    let mut links = BTreeMap::new();
    for stored_raw in stored_links {
        limited(stored_raw, &["id", "target", "cardinality", "acyclic"])?;
        let parsed: StoredLink =
            serde_json::from_value(stored_raw.clone()).map_err(|why| why.to_string())?;
        let name = stored_raw
            .get("id")
            .and_then(Value::as_str)
            .ok_or("missing stored link id")?;
        let target = stored_raw
            .get("target")
            .and_then(Value::as_str)
            .ok_or("missing stored link target")?;
        if name.is_empty()
            || target.is_empty()
            || target == subject.name
            || inherited.contains_key(name)
            || implicit_targets.contains(target)
            || parsed.id.as_str() != name
            || parsed.target.as_str() != target
            || parsed.cardinality != REQUIRED_TO_ONE
            || parsed.acyclic
            || parsed.description.is_some()
            || parsed.inverse.is_some()
            || !parsed.properties.is_empty()
        {
            return Err(
                "linked row proofs require one mandatory non-self many-to-one link".to_owned(),
            );
        }
        check_no_property_collision(stored_object, typed_object, name)?;
        check_typed_link(typed_object, name, target)?;

        if links.insert(name, Link { name, target }).is_some() {
            return Err("duplicate stored link name".into());
        }
    }
    Ok(links)
}

fn check_no_property_collision(
    stored_object: &Map<String, Value>,
    typed_object: &Map<String, Value>,
    link_name: &str,
) -> Result<()> {
    if let Some(raw_props) = typed_object.get("properties") {
        let props = raw_props.as_object().ok_or("malformed typed properties")?;
        if props.contains_key(link_name) {
            return Err(format!("link {link_name} collides with a typed property"));
        }
    }
    if let Some(raw_props) = stored_object.get("properties") {
        let props = raw_props.as_array().ok_or("malformed stored properties")?;
        if props
            .iter()
            .any(|field| field.get("id").and_then(Value::as_str) == Some(link_name))
        {
            return Err(format!("link {link_name} collides with a stored property"));
        }
    }
    Ok(())
}

fn check_typed_link(typed_object: &Map<String, Value>, name: &str, target: &str) -> Result<()> {
    let typed_links = typed_object
        .get("links")
        .and_then(Value::as_object)
        .ok_or("missing typed links")?;
    let typed_raw = typed_links
        .get(name)
        .ok_or("typed link name differs from stored link")?;
    limited(typed_raw, &["target", "cardinality"])?;
    let typed_target = typed_raw
        .get("target")
        .and_then(Value::as_str)
        .ok_or("missing typed link target")?;
    let typed_card: LinkCardinality = serde_json::from_value(
        typed_raw
            .get("cardinality")
            .cloned()
            .ok_or("missing typed link cardinality")?,
    )
    .map_err(|why| why.to_string())?;
    if typed_target != target || typed_card != REQUIRED_TO_ONE {
        return Err("typed link metadata differs from stored link".to_owned());
    }
    Ok(())
}

pub(super) fn bindings<'a>(
    name: &str,
    link: Link<'_>,
    action: &Value,
    bindings: &'a [ResourceBinding],
) -> Result<(
    &'a ResourceBinding,
    &'a ResourceBinding,
    Vec<SliceDeclaration>,
)> {
    let (primary, peer, slice) = pair(name, link, action, bindings)?;
    check_writes_read_only_peer(
        action.as_object().ok_or("missing action definition")?,
        name,
        primary,
    )?;
    Ok((primary, peer, slice))
}

pub(super) fn pair<'a>(
    name: &str,
    link: Link<'_>,
    action: &Value,
    bindings: &'a [ResourceBinding],
) -> Result<(
    &'a ResourceBinding,
    &'a ResourceBinding,
    Vec<SliceDeclaration>,
)> {
    if name.is_empty() || link.name.is_empty() || link.target.is_empty() || link.target == name {
        return Err("invalid linked object metadata".to_owned());
    }
    let action_object = action.as_object().ok_or("missing action definition")?;
    let (primary, peer) = resolve_pair(name, link.target, bindings)?;
    let slice = parse_slice(action_object)?;
    let expected = expected_slice(primary, peer, link.name)?;
    if slice != expected {
        return Err("linked action requires a complete matching slice".to_owned());
    }
    check_link_writes(action_object, name, link, primary, peer)?;
    Ok((primary, peer, slice))
}

fn resolve_pair<'a>(
    name: &str,
    target: &str,
    bindings: &'a [ResourceBinding],
) -> Result<(&'a ResourceBinding, &'a ResourceBinding)> {
    let [first, second] = bindings else {
        return Err("linked action requires one primary and one peer binding".to_owned());
    };
    if first.name.is_empty() || second.name.is_empty() || first.name == second.name {
        return Err("linked action requires distinct binding aliases".to_owned());
    }
    let (primary, peer) = if first.object_type.0 == name && second.object_type.0 == target {
        (first, second)
    } else if second.object_type.0 == name && first.object_type.0 == target {
        if second.mode == BindingMode::Pin {
            return Err("link source must be bound before the target".to_owned());
        }
        (second, first)
    } else {
        return Err("linked action must bind primary and target types".to_owned());
    };
    match primary.mode {
        BindingMode::Produce | BindingMode::Pin => {}
        BindingMode::Consume => {
            return Err("linked action primary cannot be consumed".to_owned());
        }
    }
    match peer.mode {
        BindingMode::Pin => {}
        BindingMode::Produce | BindingMode::Consume => {
            return Err("linked action peer must be pinned".to_owned());
        }
    }
    Ok((primary, peer))
}

fn check_writes_read_only_peer(
    action: &Map<String, Value>,
    name: &str,
    primary: &ResourceBinding,
) -> Result<()> {
    let Some(raw_writes) = action.get("writes") else {
        return Ok(());
    };
    let writes = raw_writes.as_array().ok_or("malformed action writes")?;
    for write in writes {
        let binding = write.get("binding").and_then(Value::as_str);
        let object_type = write.get("objectType").and_then(Value::as_str);
        if binding != Some(primary.name.as_str()) || object_type != Some(name) {
            return Err("linked action may write properties only on primary".to_owned());
        }
    }
    Ok(())
}

fn parse_slice(action: &Map<String, Value>) -> Result<Vec<SliceDeclaration>> {
    let raw_slice = action.get("slice").ok_or("missing action slice")?;
    if !raw_slice.is_array() {
        return Err("malformed action slice".to_owned());
    }
    serde_json::from_value(raw_slice.clone()).map_err(|why| why.to_string())
}

fn expected_slice(
    primary: &ResourceBinding,
    peer: &ResourceBinding,
    link_name: &str,
) -> Result<Vec<SliceDeclaration>> {
    match primary.mode {
        BindingMode::Produce => Ok(vec![SliceDeclaration {
            name: peer.name.clone(),
            object_type: peer.object_type.clone(),
            key: SliceKey::TriggerObject,
            optional: false,
        }]),
        BindingMode::Pin => Ok(vec![
            SliceDeclaration {
                name: primary.name.clone(),
                object_type: primary.object_type.clone(),
                key: SliceKey::TriggerObject,
                optional: false,
            },
            SliceDeclaration {
                name: peer.name.clone(),
                object_type: peer.object_type.clone(),
                key: SliceKey::Link {
                    from: primary.name.clone(),
                    link: link_name.to_owned(),
                },
                optional: false,
            },
        ]),
        BindingMode::Consume => Err("linked action primary cannot be consumed".to_owned()),
    }
}

pub(super) fn check_edge(
    edge: &Value,
    name: &str,
    link: Link<'_>,
    primary: &ResourceBinding,
    peer: &ResourceBinding,
) -> Result<()> {
    limited(
        edge,
        &["alias", "objectType", "link", "targetType", "targetBinding"],
    )?;
    if edge.get("alias").and_then(Value::as_str) != Some(primary.name.as_str())
        || edge.get("objectType").and_then(Value::as_str) != Some(name)
        || edge.get("link").and_then(Value::as_str) != Some(link.name)
        || edge.get("targetType").and_then(Value::as_str) != Some(link.target)
        || edge.get("targetBinding").and_then(Value::as_str) != Some(peer.name.as_str())
    {
        return Err("constructor link write must bind primary to pinned peer".to_owned());
    }
    Ok(())
}

fn check_link_writes(
    action: &Map<String, Value>,
    name: &str,
    link: Link<'_>,
    primary: &ResourceBinding,
    peer: &ResourceBinding,
) -> Result<()> {
    let link_writes = match action.get("linkWrites") {
        None => &[][..],
        Some(raw) => raw
            .as_array()
            .map(Vec::as_slice)
            .ok_or("malformed action linkWrites")?,
    };
    match primary.mode {
        BindingMode::Produce => {
            let [edge] = link_writes else {
                return Err("linked constructor requires exactly one link write".to_owned());
            };
            check_edge(edge, name, link, primary, peer)
        }
        BindingMode::Pin => {
            if !link_writes.is_empty() {
                return Err("linked edits cannot relink".to_owned());
            }
            Ok(())
        }
        BindingMode::Consume => Err("linked action primary cannot be consumed".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use norn_ir::{ObjectTypeName, SliceDeclaration, SliceKey};
    use serde_json::{Value, json};

    use super::{BindingMode, Link, ResourceBinding, Result, Subject, bindings, inspect};

    fn subject<'a>(name: &'a str, payload: &'a Value, ancestors: Vec<&'a Value>) -> Subject<'a> {
        Subject {
            name,
            artifact: "art.record",
            payload,
            ancestors,
            candidate: true,
            laws: BTreeMap::new(),
            inherited: BTreeMap::new(),
            writers: BTreeMap::new(),
            reads: BTreeSet::new(),
            boundaries: BTreeSet::new(),
        }
    }

    fn linked_entity(stored_links: Value, typed_links: Value) -> Value {
        let mut entity = json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "demo.Record",
                "properties": [{"id": "code", "type": {"kind": "text"}}],
            },
            "extensions": {
                "norn.v2/1.0.0": {
                    "object": {
                        "name": "demo.Record",
                        "properties": {"code": {"type": {"kind": "text", "maxBytes": 64}}},
                    }
                }
            }
        });
        entity["objectType"]["links"] = stored_links;
        entity["extensions"]["norn.v2/1.0.0"]["object"]["links"] = typed_links;
        entity
    }

    fn binding(name: &str, object_type: &str, mode: BindingMode) -> ResourceBinding {
        ResourceBinding {
            name: name.to_owned(),
            object_type: ObjectTypeName(object_type.to_owned()),
            mode,
            object_id_field: None,
        }
    }

    fn valid_constructor_action() -> Value {
        json!({
            "slice": [{
                "name": "grp",
                "objectType": "demo.Group",
                "key": "triggerObject",
            }],
            "writes": [{
                "binding": "rec",
                "objectType": "demo.Record",
                "property": "code",
                "rule": {},
            }],
            "linkWrites": [{
                "alias": "rec",
                "objectType": "demo.Record",
                "link": "group",
                "targetType": "demo.Group",
                "targetBinding": "grp",
            }],
        })
    }

    fn valid_edit_action() -> Value {
        json!({
            "slice": [
                {
                    "name": "rec",
                    "objectType": "demo.Record",
                    "key": "triggerObject",
                },
                {
                    "name": "grp",
                    "objectType": "demo.Group",
                    "key": {"link": {"from": "rec", "link": "group"}},
                },
            ],
            "writes": [{
                "binding": "rec",
                "objectType": "demo.Record",
                "property": "code",
                "rule": {},
            }],
        })
    }

    #[test]
    fn inspect_accepts_absent_or_exact_local_required_to_one_link() -> Result<()> {
        let inherited_only = json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "demo.Term",
                "properties": [],
            },
            "extensions": {
                "norn.v2/1.0.0": {
                    "object": {
                        "name": "demo.Term",
                        "properties": {},
                        "links": {
                            "parent": {
                                "target": "base.Term",
                                "cardinality": {"from": "many", "to": "one"},
                            }
                        },
                    }
                }
            }
        });
        assert_eq!(
            inspect(&subject("demo.Term", &inherited_only, vec![]))?,
            None
        );

        let card = json!({"from": "many", "to": "one", "required": true});
        let expected = Some(Link {
            name: "group",
            target: "demo.Group",
        });
        let canonical = linked_entity(
            json!([{"id": "group", "target": "demo.Group", "cardinality": card}]),
            json!({"group": {"target": "demo.Group", "cardinality": card}}),
        );
        assert_eq!(
            inspect(&subject("demo.Record", &canonical, vec![]))?,
            expected
        );

        let explicit_acyclic_false = linked_entity(
            json!([{
                "id": "group",
                "target": "demo.Group",
                "cardinality": card,
                "acyclic": false,
            }]),
            json!({"group": {"target": "demo.Group", "cardinality": card}}),
        );
        assert_eq!(
            inspect(&subject("demo.Record", &explicit_acyclic_false, vec![]))?,
            expected
        );
        Ok(())
    }

    #[test]
    fn inspect_refuses_malformed_mismatched_and_unsupported_link_metadata() {
        let req = json!({"from": "many", "to": "one", "required": true});
        let opt = json!({"from": "many", "to": "one"});
        let card = |from: &str, to: &str, required: bool| json!({"from": from, "to": to, "required": required});
        let typed_ok = json!({"group": {"target": "demo.Group", "cardinality": req}});

        for bad in [
            linked_entity(json!([]), typed_ok.clone()),
            linked_entity(json!({}), typed_ok.clone()),
            linked_entity(Value::Null, typed_ok.clone()),
            linked_entity(
                json!([
                    {"id": "group", "target": "demo.Group", "cardinality": req},
                    {"id": "other", "target": "demo.Other", "cardinality": req},
                ]),
                json!({
                    "group": {"target": "demo.Group", "cardinality": req},
                    "other": {"target": "demo.Other", "cardinality": req},
                }),
            ),
            linked_entity(
                json!([{"id": "group", "target": "demo.Group", "cardinality": opt}]),
                json!({"group": {"target": "demo.Group", "cardinality": opt}}),
            ),
            linked_entity(
                json!([{"id": "group", "target": "demo.Group", "cardinality": card("many", "one", false)}]),
                json!({"group": {"target": "demo.Group", "cardinality": card("many", "one", false)}}),
            ),
            linked_entity(
                json!([{"id": "group", "target": "demo.Group", "cardinality": card("one", "one", true)}]),
                json!({"group": {"target": "demo.Group", "cardinality": card("one", "one", true)}}),
            ),
            linked_entity(
                json!([{"id": "group", "target": "demo.Group", "cardinality": card("many", "many", true)}]),
                json!({"group": {"target": "demo.Group", "cardinality": card("many", "many", true)}}),
            ),
            linked_entity(
                json!([{"id": "group", "target": "demo.Record", "cardinality": req}]),
                json!({"group": {"target": "demo.Record", "cardinality": req}}),
            ),
            linked_entity(
                json!([{"id": "group", "target": "demo.Group", "cardinality": req, "acyclic": true}]),
                typed_ok.clone(),
            ),
            linked_entity(
                json!([{"id": "group", "target": "demo.Group", "cardinality": req, "inverse": "records"}]),
                typed_ok.clone(),
            ),
            linked_entity(
                json!([{"id": "group", "target": "demo.Group", "cardinality": req, "properties": []}]),
                typed_ok,
            ),
            linked_entity(
                json!([{"id": "code", "target": "demo.Group", "cardinality": req}]),
                json!({"code": {"target": "demo.Group", "cardinality": req}}),
            ),
        ] {
            assert!(inspect(&subject("demo.Record", &bad, vec![])).is_err());
        }
    }

    #[test]
    fn inspect_refuses_conflicting_typed_and_ancestor_links() {
        let req = json!({"from": "many", "to": "one", "required": true});
        let opt = json!({"from": "many", "to": "one"});
        let stored_ok = json!([{"id": "group", "target": "demo.Group", "cardinality": req}]);
        let typed_ok = json!({"group": {"target": "demo.Group", "cardinality": req}});
        for bad in [
            linked_entity(stored_ok.clone(), json!({})),
            linked_entity(stored_ok.clone(), Value::Null),
            linked_entity(
                stored_ok.clone(),
                json!({"other": {"target": "demo.Group", "cardinality": req}}),
            ),
            linked_entity(
                stored_ok.clone(),
                json!({"group": {"target": "demo.Other", "cardinality": req}}),
            ),
            linked_entity(
                stored_ok.clone(),
                json!({"group": {"target": "demo.Group", "cardinality": opt}}),
            ),
            linked_entity(
                stored_ok.clone(),
                json!({
                    "group": {"target": "demo.Group", "cardinality": req},
                    "parent": {"target": "base.Record", "cardinality": opt},
                }),
            ),
            linked_entity(
                stored_ok.clone(),
                json!({"group": {"target": "demo.Group", "cardinality": req, "extra": true}}),
            ),
        ] {
            assert!(inspect(&subject("demo.Record", &bad, vec![])).is_err());
        }

        let ancestor_with_link = json!({
            "objectType": {
                "name": "base.Record",
                "links": [{"id": "parent", "target": "base.Record", "cardinality": opt}],
            }
        });
        let valid = linked_entity(stored_ok, typed_ok);
        assert!(inspect(&subject("demo.Record", &valid, vec![&ancestor_with_link])).is_err());
    }

    #[test]
    fn constructors_accept_either_binding_order_but_edits_need_the_link_source_first() -> Result<()>
    {
        let link = Link {
            name: "group",
            target: "demo.Group",
        };
        let peer = binding("grp", "demo.Group", BindingMode::Pin);
        let prod = binding("rec", "demo.Record", BindingMode::Produce);
        let pin = binding("rec", "demo.Record", BindingMode::Pin);

        let ctor = valid_constructor_action();
        for pair in [[peer.clone(), prod.clone()], [prod, peer.clone()]] {
            let (writer, linked_peer, slice) = bindings("demo.Record", link, &ctor, &pair)?;
            assert_eq!(writer.name, "rec");
            assert_eq!(linked_peer.name, "grp");
            assert_eq!(
                slice,
                vec![SliceDeclaration {
                    name: "grp".to_owned(),
                    object_type: ObjectTypeName("demo.Group".to_owned()),
                    key: SliceKey::TriggerObject,
                    optional: false,
                }]
            );
        }

        let mut ctor_explicit_opt = ctor;
        *ctor_explicit_opt
            .pointer_mut("/slice/0")
            .ok_or("missing slice entry")? = json!({
            "name": "grp",
            "objectType": "demo.Group",
            "key": "triggerObject",
            "optional": false,
        });
        assert!(
            bindings(
                "demo.Record",
                link,
                &ctor_explicit_opt,
                &[
                    peer.clone(),
                    binding("rec", "demo.Record", BindingMode::Produce),
                ]
            )
            .is_ok()
        );

        let edit = valid_edit_action();
        let mut pair = [pin, peer];
        let (writer, linked_peer, slice) = bindings("demo.Record", link, &edit, &pair)?;
        assert_eq!(writer.name, "rec");
        assert_eq!(linked_peer.name, "grp");
        assert_eq!(
            slice,
            vec![
                SliceDeclaration {
                    name: "rec".to_owned(),
                    object_type: ObjectTypeName("demo.Record".to_owned()),
                    key: SliceKey::TriggerObject,
                    optional: false,
                },
                SliceDeclaration {
                    name: "grp".to_owned(),
                    object_type: ObjectTypeName("demo.Group".to_owned()),
                    key: SliceKey::Link {
                        from: "rec".to_owned(),
                        link: "group".to_owned(),
                    },
                    optional: false,
                },
            ]
        );
        pair.reverse();
        assert!(bindings("demo.Record", link, &edit, &pair).is_err());
        Ok(())
    }

    #[test]
    fn bindings_refuses_invalid_pairs_and_modes() {
        let link = Link {
            name: "group",
            target: "demo.Group",
        };
        let peer = binding("grp", "demo.Group", BindingMode::Pin);
        let prod = binding("rec", "demo.Record", BindingMode::Produce);
        let ctor = valid_constructor_action();

        assert!(
            bindings(
                "demo.Record",
                Link {
                    name: "group",
                    target: "demo.Record",
                },
                &ctor,
                &[peer.clone(), prod.clone()],
            )
            .is_err()
        );

        for bad_pair in [
            vec![prod.clone()],
            vec![
                prod.clone(),
                peer.clone(),
                binding("x", "demo.X", BindingMode::Pin),
            ],
            vec![binding("rec", "demo.Record", BindingMode::Consume), peer],
            vec![
                prod.clone(),
                binding("grp", "demo.Group", BindingMode::Produce),
            ],
            vec![
                prod.clone(),
                binding("grp", "demo.Group", BindingMode::Consume),
            ],
            vec![prod.clone(), binding("rec", "demo.Group", BindingMode::Pin)],
            vec![prod, binding("grp", "demo.Other", BindingMode::Pin)],
        ] {
            assert!(bindings("demo.Record", link, &ctor, &bad_pair).is_err());
        }
    }

    #[test]
    fn bindings_refuses_invalid_constructor_slices_and_link_writes() {
        let link = Link {
            name: "group",
            target: "demo.Group",
        };
        let ctor = valid_constructor_action();
        let ctor_pair = [
            binding("grp", "demo.Group", BindingMode::Pin),
            binding("rec", "demo.Record", BindingMode::Produce),
        ];
        for bad_ctor in [
            json!({"linkWrites": ctor.get("linkWrites")}),
            json!({"slice": [], "linkWrites": ctor.get("linkWrites")}),
            json!({
                "slice": [{"name": "grp", "objectType": "demo.Group", "key": "triggerObject", "optional": true}],
                "linkWrites": ctor.get("linkWrites"),
            }),
            json!({
                "slice": [{"name": "rec", "objectType": "demo.Record", "key": "triggerObject"}],
                "linkWrites": ctor.get("linkWrites"),
            }),
            json!({
                "slice": [{"name": "grp", "objectType": "demo.Group", "key": {"link": {"from": "rec", "link": "group"}}}],
                "linkWrites": ctor.get("linkWrites"),
            }),
            json!({
                "slice": ctor.get("slice"),
                "writes": [{"binding": "grp", "objectType": "demo.Group", "property": "active", "rule": {}}],
                "linkWrites": ctor.get("linkWrites"),
            }),
            json!({"slice": ctor.get("slice")}),
            json!({"slice": ctor.get("slice"), "linkWrites": []}),
            json!({"slice": ctor.get("slice"), "linkWrites": {}}),
            json!({
                "slice": ctor.get("slice"),
                "linkWrites": [{
                    "alias": "rec",
                    "objectType": "demo.Record",
                    "link": "group",
                    "targetType": "demo.Group",
                    "rule": {},
                }],
            }),
            json!({
                "slice": ctor.get("slice"),
                "linkWrites": [{
                    "alias": "rec",
                    "objectType": "demo.Record",
                    "link": "group",
                    "targetType": "demo.Group",
                    "targetBinding": "grp",
                    "rule": null,
                }],
            }),
            json!({
                "slice": ctor.get("slice"),
                "linkWrites": [{
                    "alias": "rec",
                    "objectType": "demo.Record",
                    "link": "other",
                    "targetType": "demo.Group",
                    "targetBinding": "grp",
                }],
            }),
        ] {
            assert!(bindings("demo.Record", link, &bad_ctor, &ctor_pair).is_err());
        }
    }

    #[test]
    fn bindings_refuses_invalid_edit_slices_and_relinks() {
        let link = Link {
            name: "group",
            target: "demo.Group",
        };
        let edit_pair = [
            binding("rec", "demo.Record", BindingMode::Pin),
            binding("grp", "demo.Group", BindingMode::Pin),
        ];
        let ctor = valid_constructor_action();
        let edit = valid_edit_action();

        for bad_edit in [
            json!({"slice": [{"name": "rec", "objectType": "demo.Record", "key": "triggerObject"}]}),
            json!({
                "slice": [
                    {"name": "rec", "objectType": "demo.Record", "key": "triggerObject"},
                    {"name": "grp", "objectType": "demo.Group", "key": "triggerObject"},
                ]
            }),
            json!({
                "slice": [
                    {"name": "rec", "objectType": "demo.Record", "key": "triggerObject"},
                    {"name": "grp", "objectType": "demo.Group", "key": {"link": {"from": "rec", "link": "other"}}},
                ]
            }),
            json!({
                "slice": [
                    {"name": "rec", "objectType": "demo.Record", "key": "triggerObject"},
                    {"name": "grp", "objectType": "demo.Group", "key": {"link": {"from": "rec", "link": "group"}}, "optional": true},
                ]
            }),
            json!({
                "slice": [
                    {"name": "grp", "objectType": "demo.Group", "key": {"link": {"from": "rec", "link": "group"}}},
                    {"name": "rec", "objectType": "demo.Record", "key": "triggerObject"},
                ]
            }),
            json!({
                "slice": edit.get("slice"),
                "linkWrites": ctor.get("linkWrites"),
            }),
            json!({
                "slice": edit.get("slice"),
                "linkWrites": Value::Null,
            }),
            json!({
                "slice": edit.get("slice"),
                "writes": [{"binding": "grp", "objectType": "demo.Group", "property": "active", "rule": {}}],
            }),
        ] {
            assert!(bindings("demo.Record", link, &bad_edit, &edit_pair).is_err());
        }
    }
}
