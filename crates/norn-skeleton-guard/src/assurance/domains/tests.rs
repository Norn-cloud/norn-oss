use super::{Contracts, Manifest, links};

#[test]
fn longest_owner_prefix_is_the_only_owner_for_a_file() -> Result<(), String> {
    let manifest = Manifest::parse(
        r#"
version = 1
[owners]
"crates/norn-cell/src" = "durable"
"crates/norn-cell/src/search" = "derived"
[links."durable->derived"]
provides = ["strict-serializability"]
consumed_by = ["authorized-snapshot"]
handoff = "A scoped handoff."
"#,
    )?;
    assert_eq!(
        manifest
            .owner_prefix("crates/norn-cell/src/search/index.rs")
            .map(String::as_str),
        Some("crates/norn-cell/src/search")
    );
    assert_eq!(
        manifest
            .owner("crates/norn-cell/src/search/index.rs")
            .map(String::as_str),
        Some("derived")
    );
    Ok(())
}

const DEFINITIONS: &str = include_str!("../../../../../verification/engine/interfaces.toml");
const SPEC: &str = include_str!("../../../../../verification/engine/contracts.toml");

#[test]
fn every_prerequisite_has_a_typed_nonempty_handoff() -> Result<(), String> {
    let contracts = Contracts::parse(SPEC)?;
    let mut manifest = Manifest::parse(DEFINITIONS)?;
    let features = manifest.validate(&contracts)?;
    let action = features.get("action").ok_or("action")?;
    for id in [
        "commit->durable",
        "durable->authority",
        "authority->derived",
        "derived->delivery",
    ] {
        assert!(action.contains(id));
    }
    assert!(
        !features
            .get("health")
            .ok_or("health")?
            .contains("derived->delivery")
    );
    let id = "commit->durable";
    let mut handoff = manifest.links.remove(id).ok_or("handoff")?;
    assert!(manifest.validate(&contracts).is_err());
    handoff.provides.insert("classification-version".into());
    manifest.links.insert(id.into(), handoff);
    assert!(manifest.validate(&contracts).is_err());
    for invalid in [
        DEFINITIONS.replace("durable->delivery", "unregistered->delivery"),
        DEFINITIONS.replace("authority->delivery", "authority->authority"),
        DEFINITIONS.replace("crates/norn-ir/src", "../norn-ir/src"),
        DEFINITIONS.replace(
            "consumed_by = [\"complete-mediation\", \"protocol-fidelity\", \"response-redaction\"]",
            "consumed_by = []",
        ),
    ] {
        assert!(
            Manifest::parse(&invalid)
                .and_then(|m| m.validate(&contracts))
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn changing_one_handoff_preserves_every_unrelated_link_key() -> Result<(), String> {
    let original = Manifest::parse(DEFINITIONS)?;
    let mut edited = Manifest::parse(DEFINITIONS)?;
    let edge = "durable->authority";
    edited
        .links
        .get_mut(edge)
        .ok_or("storage read")?
        .handoff
        .push_str(" Require a pinned policy epoch.");
    let before = links(original, &["semantics".into()])?;
    let after = links(edited, &["semantics".into()])?;
    for (name, link) in before {
        let new = after.get(&name).ok_or("missing link")?;
        assert_eq!(link.contract_sha256 != new.contract_sha256, name == edge);
    }
    Ok(())
}
