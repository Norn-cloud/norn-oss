//! `LawInterpretationIr` endpoint, member coverage, and contract checks.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::definition_catalog::{Member, MemberRef};
use norn_ir::mapping::LawInterpretationIr;
use norn_ir::{ArtifactEnvelope, ArtifactKind, EntityRoot};

use super::{err_ptr, in_payload, is_semver};
use crate::Diagnostic;
use crate::entity_scopes::ScopedView;
use crate::receipt::ArtifactRef;

pub(super) type ArtifactIndex<'a> = BTreeMap<(&'a str, &'a str), Vec<&'a ArtifactEnvelope>>;

pub(super) fn index_artifacts(artifacts: &[ArtifactEnvelope]) -> ArtifactIndex<'_> {
    let mut map: ArtifactIndex<'_> = BTreeMap::new();
    for a in artifacts {
        map.entry((a.artifact_id.as_str(), a.version.as_str()))
            .or_default()
            .push(a);
    }
    map
}

pub(super) fn check_interpretation(
    a: &ArtifactEnvelope,
    doc: &LawInterpretationIr,
    base: &[ArtifactEnvelope],
    idx: &ArtifactIndex<'_>,
    out: &mut Vec<Diagnostic>,
) {
    for (at, pin) in [
        ("/sourceLayer", &doc.source_layer),
        ("/targetLayer", &doc.target_layer),
    ] {
        let ret = idx
            .get(&(pin.artifact_id.as_str(), pin.version.as_str()))
            .map_or(&[][..], Vec::as_slice);
        let deps: Vec<_> = a
            .dependencies
            .iter()
            .filter(|d| d.artifact_id == pin.artifact_id)
            .collect();
        let dep_ok = matches!(
            deps.as_slice(),
            [d] if d.kind == ArtifactKind::BusinessPack
                && d.required
                && d.version.as_deref() == Some(pin.version.as_str())
        );
        let ret_ok = matches!(
            ret,
            [l] if l.kind() == ArtifactKind::BusinessPack
                && ArtifactRef::of(l).is_ok_and(|r| r.sha256 == pin.sha256)
        );
        if !dep_ok || !ret_ok || !is_semver(&pin.version) {
            let msg = format!(
                "interpretation endpoint {:?} requires one retained business pack, an exact required dependency and matching version/content identity",
                pin.artifact_id
            );
            out.push(in_payload(
                err_ptr("mapping.interpretation.invalid_endpoint", msg, at),
                a,
            ));
        }
    }
    if !members_ok(a, doc, base, idx) {
        let msg = "interpretation must cover the retained source contract exactly with unique compatible target members";
        out.push(in_payload(
            err_ptr("core.composition.mapping_gap", msg, "/members"),
            a,
        ));
    }
}

fn members_ok(
    owner: &ArtifactEnvelope,
    doc: &LawInterpretationIr,
    base: &[ArtifactEnvelope],
    idx: &ArtifactIndex<'_>,
) -> bool {
    let (Some(src), Some(dst)) = (
        layer_members(&doc.source_layer, base, idx),
        layer_members(&doc.target_layer, base, idx),
    ) else {
        return false;
    };
    let (mut seen, mut images) = (BTreeSet::new(), BTreeSet::new());
    doc.members.iter().all(|b| {
        src.contains(&b.source)
            && dst.contains(&b.target)
            && std::mem::discriminant(&b.source.member) == std::mem::discriminant(&b.target.member)
            && seen.insert(b.source.clone())
            && images.insert(b.target.clone())
    }) && seen == src
        && contracts_ok(owner, doc, base, idx)
}

fn contracts_ok(
    owner: &ArtifactEnvelope,
    doc: &LawInterpretationIr,
    base: &[ArtifactEnvelope],
    idx: &ArtifactIndex<'_>,
) -> bool {
    let catalog = ScopedView::of(owner, &[], base, &BTreeSet::new()).into_catalog();
    let (mut owners, mut types) = (BTreeSet::new(), BTreeSet::new());
    for b in &doc.members {
        owners.insert((&b.source, &b.target));
        if let (Member::Type { type_name: a }, Member::Type { type_name: t }) =
            (&b.source.member, &b.target.member)
        {
            types.insert((a.as_str(), t.as_str()));
        }
    }
    let lc = |ty: &str, name: &str| {
        catalog
            .object_type_named(ty)
            .and_then(Result::ok)
            .and_then(|o| o.lifecycle(name))
    };
    doc.members.iter().all(|b| {
        let (Some(so), Some(to)) = (member_owner(&b.source), member_owner(&b.target)) else {
            return false;
        };
        if !owners.contains(&(&so, &to)) {
            return false;
        }
        match (&b.source.member, &b.target.member) {
            (Member::Type { .. }, Member::Type { .. }) => true,
            (Member::Property { .. }, Member::Property { .. }) => {
                let s = property_sig(&b.source, &catalog, idx);
                s.is_some() && s == property_sig(&b.target, &catalog, idx)
            }
            (Member::Link { .. }, Member::Link { .. }) => {
                let (Some((s, a)), Some((d, da))) = (
                    link_sig(&b.source, &catalog, idx),
                    link_sig(&b.target, &catalog, idx),
                ) else {
                    return false;
                };
                a == da
                    && (types.contains(&(s.as_str(), d.as_str()))
                        || (s == d && catalog.target_types(&s).is_some()))
            }
            _ => {
                let (Some((sk, st, sl, si)), Some((tk, tt, tl, ti))) = (
                    lifecycle_member(&b.source.member),
                    lifecycle_member(&b.target.member),
                ) else {
                    return false;
                };
                sk == tk
                    && sl == tl
                    && si == ti
                    && lc(st, sl).is_some_and(|s| Some(s) == lc(tt, tl))
            }
        }
    })
}

fn lifecycle_member(m: &Member) -> Option<(bool, &str, &str, &str)> {
    match m {
        Member::State {
            type_name,
            lifecycle,
            state,
        } => Some((false, type_name, lifecycle, state)),
        Member::Transition {
            type_name,
            lifecycle,
            transition,
        } => Some((true, type_name, lifecycle, transition)),
        Member::Artifact {}
        | Member::Type { .. }
        | Member::Property { .. }
        | Member::Link { .. }
        | Member::ObjectMap { .. }
        | Member::Law { .. } => None,
    }
}

fn member_owner(at: &MemberRef) -> Option<MemberRef> {
    let type_name = match &at.member {
        Member::Type { type_name }
        | Member::Property { type_name, .. }
        | Member::Link { type_name, .. }
        | Member::State { type_name, .. }
        | Member::Transition { type_name, .. } => type_name.clone(),
        Member::Artifact {} | Member::ObjectMap { .. } | Member::Law { .. } => return None,
    };
    Some(MemberRef {
        member: Member::Type { type_name },
        ..at.clone()
    })
}

fn interface_root(
    at: &MemberRef,
    idx: &ArtifactIndex<'_>,
) -> Option<norn_ir::EntityInterfaceRootV2> {
    let def = idx
        .get(&(at.artifact_id.as_str(), at.version.as_str()))?
        .first()?;
    let crate::entity_artifacts::Decoded::Root(root) = crate::entity_artifacts::decode_v2(def)
    else {
        return None;
    };
    let EntityRoot::V2Interface(root) = *root else {
        return None;
    };
    Some(root)
}

fn property_sig(
    at: &MemberRef,
    catalog: &crate::entity_instance::EffectiveCatalog,
    idx: &ArtifactIndex<'_>,
) -> Option<(norn_ir::PropertyType, bool)> {
    let Member::Property {
        type_name,
        property,
    } = &at.member
    else {
        return None;
    };
    if let Some(Ok(obj)) = catalog.object_type_named(type_name) {
        let p = obj.properties.iter().find(|p| p.id.as_str() == property)?;
        let crate::entity_instance::EffectiveKind::Base(kind) = &p.kind else {
            return None;
        };
        return Some((kind.clone(), p.nullable));
    }
    let root = interface_root(at, idx)?;
    let p = root
        .interface
        .properties
        .iter()
        .find(|p| p.id.as_str() == property)?;
    let kind = crate::property_types::resolved_property_type(&p.property_type, &[])?;
    Some((kind.clone(), p.constraints.nullable))
}

fn link_sig(
    at: &MemberRef,
    catalog: &crate::entity_instance::EffectiveCatalog,
    idx: &ArtifactIndex<'_>,
) -> Option<(String, norn_ir::LinkCardinality)> {
    let Member::Link { type_name, link } = &at.member else {
        return None;
    };
    if let Some(links) = catalog.links_for_object_type(type_name) {
        let l = links.iter().find(|l| l.id.as_str() == link)?;
        return (!l.acyclic && l.inverse.is_none() && l.properties.is_empty())
            .then(|| (l.target.as_str().to_owned(), l.cardinality));
    }
    let l = interface_root(at, idx)?
        .interface
        .links
        .into_iter()
        .find(|l| l.id.as_str() == link)?;
    Some((l.target.as_str().to_owned(), l.cardinality))
}

fn layer_members(
    pin: &norn_ir::mapping::InterpretationEndpoint,
    base: &[ArtifactEnvelope],
    idx: &ArtifactIndex<'_>,
) -> Option<BTreeSet<MemberRef>> {
    use norn_ir::{BusinessPackRoot, PackArtifactKind};
    let [layer] = idx
        .get(&(pin.artifact_id.as_str(), pin.version.as_str()))?
        .as_slice()
    else {
        return None;
    };
    let BusinessPackRoot::Composition(pack) = serde_json::to_value(layer.payload.to_json_value())
        .ok()
        .and_then(|v| serde_json::from_value::<BusinessPackRoot>(v).ok())?
    else {
        return None;
    };
    let catalog = ScopedView::of(layer, &[], base, &BTreeSet::new()).into_catalog();
    let mut members = BTreeSet::new();
    for r in pack.artifacts {
        if r.kind == PackArtifactKind::BusinessPack {
            return None;
        }
        if r.kind != PackArtifactKind::Entity {
            continue;
        }
        let defs: Vec<_> = idx
            .get(&(r.artifact_id.as_str(), r.version.as_str()))
            .into_iter()
            .flatten()
            .copied()
            .filter(|a| a.kind() == ArtifactKind::Entity)
            .collect();
        let [def] = defs.as_slice() else { return None };
        let crate::entity_artifacts::Decoded::Root(root) = crate::entity_artifacts::decode_v2(def)
        else {
            return None;
        };
        members.extend(definition_members(&r, &root, &catalog)?);
    }
    (!members.is_empty()).then_some(members)
}

fn definition_members(
    r: &norn_ir::PackArtifactRef,
    root: &EntityRoot,
    catalog: &crate::entity_instance::EffectiveCatalog,
) -> Option<BTreeSet<MemberRef>> {
    let mut members = BTreeSet::new();
    let mut add = |member| {
        members.insert(MemberRef {
            artifact_id: r.artifact_id.clone(),
            version: r.version.clone(),
            member,
        });
    };
    let (name, props, links) = match root {
        EntityRoot::V2(_) => {
            let eff = catalog.object_type(&r.artifact_id)?.ok()?;
            let name = eff.name.as_str().to_owned();
            for m in &eff.lifecycles {
                let lc = m.lifecycle.property.as_str().to_owned();
                for s in &m.states {
                    add(Member::State {
                        type_name: name.clone(),
                        lifecycle: lc.clone(),
                        state: s.clone(),
                    });
                }
                for t in &m.lifecycle.transitions {
                    add(Member::Transition {
                        type_name: name.clone(),
                        lifecycle: lc.clone(),
                        transition: t.id.as_str().to_owned(),
                    });
                }
            }
            let ps: Vec<_> = eff
                .properties
                .iter()
                .map(|p| p.id.as_str().to_owned())
                .collect();
            let ls: Vec<_> = catalog
                .links_for_object_type(eff.name.as_str())?
                .iter()
                .map(|l| l.id.as_str().to_owned())
                .collect();
            (name, ps, ls)
        }
        EntityRoot::V2Interface(i) if i.interface.extends.is_empty() => (
            i.interface.name.as_str().to_owned(),
            i.interface
                .properties
                .iter()
                .map(|p| p.id.as_str().to_owned())
                .collect(),
            i.interface
                .links
                .iter()
                .map(|l| l.id.as_str().to_owned())
                .collect(),
        ),
        EntityRoot::V2PropertyTypes(_) | EntityRoot::V2Markings(_) => return Some(members),
        EntityRoot::V1(_) | EntityRoot::V2Extension(_) | EntityRoot::V2Interface(_) => return None,
    };
    add(Member::Type {
        type_name: name.clone(),
    });
    for property in props {
        add(Member::Property {
            type_name: name.clone(),
            property,
        });
    }
    for link in links {
        add(Member::Link {
            type_name: name.clone(),
            link,
        });
    }
    Some(members)
}
