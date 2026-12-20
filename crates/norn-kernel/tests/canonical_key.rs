use std::collections::BTreeMap;

use norn_ir::v2::claims::{BindingMode, ClaimRef};
use norn_ir::{ObjectTypeDef, ObjectTypeName};
use norn_kernel::action_commit::v2_claims::claim_fence_held;
use norn_kernel::action_commit::v2_exec::{claim_key, legacy_family_claim_keys};
use norn_kernel::{CanonicalKey, CommitModel, FactKey, FactVersion, KeyScope, TypeCatalog};
use serde_json::json;

fn require_claim_key_sig(_: fn(&CanonicalKey) -> FactKey) {}

fn require_legacy_family_sig(_: for<'a> fn(&TypeCatalog<'a>, &CanonicalKey) -> Vec<FactKey>) {}

fn require_claim_fence_held_sig(
    _: fn(&BTreeMap<CanonicalKey, FactVersion>, &CanonicalKey, BindingMode, FactVersion) -> bool,
) {
}

fn object_def(name: &str, extends: Option<&str>) -> Result<ObjectTypeDef, serde_json::Error> {
    let value = match extends {
        Some(parent) => json!({
            "name": name,
            "extends": parent,
            "properties": []
        }),
        None => json!({
            "name": name,
            "properties": []
        }),
    };
    serde_json::from_value(value)
}

#[test]
fn canonical_key_unifies_subtype_claims_and_legacy_family() -> Result<(), Box<dyn std::error::Error>>
{
    require_claim_key_sig(claim_key);
    require_legacy_family_sig(legacy_family_claim_keys);
    require_claim_fence_held_sig(claim_fence_held);

    let asset = object_def("acme.Asset", None)?;
    let order = object_def("acme.Order", Some("acme.Asset"))?;
    let special = object_def("acme.SpecialOrder", Some("acme.Order"))?;
    let catalog = TypeCatalog::new([&asset, &order, &special]);
    let model = CommitModel::new(&catalog);

    let root_raw = FactKey::new("acme.Asset", "o1");
    let mid_raw = FactKey::new("acme.Order", "o1");
    let leaf_raw = FactKey::new("acme.SpecialOrder", "o1");

    let root_key = model.canonical_key(&root_raw);
    let mid_key = model.canonical_key(&mid_raw);
    let leaf_key = model.canonical_key(&leaf_raw);

    assert_eq!(root_key, mid_key);
    assert_eq!(mid_key, leaf_key);
    assert_eq!(model.try_canonical_key(&leaf_raw), Some(root_key.clone()));
    assert_eq!(leaf_key.object_type().as_str(), "acme.Asset");
    assert_eq!(leaf_key.key(), "o1");
    assert_eq!(leaf_key.as_fact_key(), &root_raw);
    assert_eq!(model.canonical(&leaf_raw), root_raw);

    let subtype_claim = ClaimRef {
        object_type: ObjectTypeName("acme.SpecialOrder".to_owned()),
        object_id: "o1".to_owned(),
    };
    let canonical_claim = model.canonical_claim(&subtype_claim);
    assert_eq!(canonical_claim, root_key);
    assert_eq!(
        model.try_canonical_claim(&subtype_claim),
        Some(root_key.clone())
    );
    assert_eq!(
        canonical_claim.to_claim_ref(),
        ClaimRef {
            object_type: ObjectTypeName("acme.Asset".to_owned()),
            object_id: "o1".to_owned(),
        }
    );
    assert_eq!(claim_key(&leaf_key), claim_key(&root_key));

    let family = legacy_family_claim_keys(&catalog, &leaf_key);
    assert_eq!(family.len(), 3);
    assert_eq!(family.first(), Some(&claim_key(&root_key)));
    Ok(())
}

#[test]
fn declared_parent_map_and_key_scope_match_catalog() -> Result<(), Box<dyn std::error::Error>> {
    let asset = object_def("acme.Asset", None)?;
    let order = object_def("acme.Order", Some("acme.Asset"))?;
    let special = object_def("acme.SpecialOrder", Some("acme.Order"))?;
    let catalog = TypeCatalog::new([&asset, &order, &special]);
    let root_key = CommitModel::new(&catalog).canonical_key(&FactKey::new("acme.Asset", "o1"));
    let leaf_raw = FactKey::new("acme.SpecialOrder", "o1");
    let subtype_claim = ClaimRef {
        object_type: ObjectTypeName("acme.SpecialOrder".to_owned()),
        object_id: "o1".to_owned(),
    };
    let parents = BTreeMap::from([
        (ObjectTypeName("acme.Asset".to_owned()), None),
        (
            ObjectTypeName("acme.Order".to_owned()),
            Some(ObjectTypeName("acme.Asset".to_owned())),
        ),
        (
            ObjectTypeName("acme.SpecialOrder".to_owned()),
            Some(ObjectTypeName("acme.Order".to_owned())),
        ),
    ]);
    assert_eq!(
        CanonicalKey::try_from_parent_map(&leaf_raw, &parents),
        Some(root_key.clone())
    );
    assert_eq!(
        CanonicalKey::try_from_claim_parent_map(&subtype_claim, &parents),
        Some(root_key.clone())
    );
    assert_eq!(
        KeyScope::Catalog(&catalog).try_canonical_key(&leaf_raw),
        Some(root_key.clone())
    );
    assert_eq!(
        KeyScope::Parents(&parents).try_canonical_key(&leaf_raw),
        Some(root_key.clone())
    );
    assert_eq!(
        KeyScope::Parents(&parents).try_canonical_claim(&subtype_claim),
        Some(root_key)
    );
    Ok(())
}

#[test]
fn empty_dangling_and_cyclic_scopes_fail_closed() -> Result<(), Box<dyn std::error::Error>> {
    let leaf_raw = FactKey::new("acme.SpecialOrder", "o1");
    let subtype_claim = ClaimRef {
        object_type: ObjectTypeName("acme.SpecialOrder".to_owned()),
        object_id: "o1".to_owned(),
    };
    let empty_parents = BTreeMap::new();
    let empty_catalog = TypeCatalog::default();
    assert_eq!(
        CanonicalKey::try_from_parent_map(&leaf_raw, &empty_parents),
        None
    );
    assert_eq!(
        CanonicalKey::try_from_claim_parent_map(&subtype_claim, &empty_parents),
        None
    );
    assert_eq!(
        KeyScope::Parents(&empty_parents).try_canonical_key(&leaf_raw),
        None
    );
    assert_eq!(
        KeyScope::Catalog(&empty_catalog).try_canonical_key(&leaf_raw),
        None
    );
    assert_eq!(
        KeyScope::Catalog(&empty_catalog).try_canonical_claim(&subtype_claim),
        None
    );

    let dangling = BTreeMap::from([(
        ObjectTypeName("acme.SpecialOrder".to_owned()),
        Some(ObjectTypeName("acme.Missing".to_owned())),
    )]);
    assert_eq!(
        CanonicalKey::try_from_parent_map(&leaf_raw, &dangling),
        None
    );

    let cyclic_parents = BTreeMap::from([
        (
            ObjectTypeName("acme.A".to_owned()),
            Some(ObjectTypeName("acme.B".to_owned())),
        ),
        (
            ObjectTypeName("acme.B".to_owned()),
            Some(ObjectTypeName("acme.A".to_owned())),
        ),
    ]);
    let cycle_raw = FactKey::new("acme.A", "c1");
    assert_eq!(
        CanonicalKey::try_from_parent_map(&cycle_raw, &cyclic_parents),
        None
    );

    let cycle_a = object_def("acme.A", Some("acme.B"))?;
    let cycle_b = object_def("acme.B", Some("acme.A"))?;
    let cyclic_catalog = TypeCatalog::new([&cycle_a, &cycle_b]);
    assert_eq!(
        CommitModel::new(&cyclic_catalog).try_canonical_key(&cycle_raw),
        None
    );
    Ok(())
}

#[test]
fn claim_fence_held_enforces_modes_across_canonical_aliases()
-> Result<(), Box<dyn std::error::Error>> {
    let asset = object_def("acme.Asset", None)?;
    let special = object_def("acme.SpecialOrder", Some("acme.Asset"))?;
    let catalog = TypeCatalog::new([&asset, &special]);
    let model = CommitModel::new(&catalog);

    let root_key = model.canonical_key(&FactKey::new("acme.Asset", "o1"));
    let leaf_key = model.canonical_key(&FactKey::new("acme.SpecialOrder", "o1"));
    let other_key = model.canonical_key(&FactKey::new("acme.SpecialOrder", "o2"));

    let written = BTreeMap::from([(leaf_key, FactVersion(3))]);
    assert!(claim_fence_held(
        &written,
        &root_key,
        BindingMode::Consume,
        FactVersion(3)
    ));
    assert!(!claim_fence_held(
        &written,
        &root_key,
        BindingMode::Consume,
        FactVersion(2)
    ));
    assert!(!claim_fence_held(
        &written,
        &root_key,
        BindingMode::Pin,
        FactVersion(3)
    ));
    assert!(claim_fence_held(
        &written,
        &other_key,
        BindingMode::Pin,
        FactVersion(1)
    ));
    Ok(())
}
