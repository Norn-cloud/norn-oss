//! Structural fingerprints of object types for smells and retrieval.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use norn_ir::{Link, ObjectTypeDef, Property};
use sha2::{Digest as _, Sha256};

const SHAPE_DOMAIN: &[u8] = b"norn-lint-shape/v1\n";

/// Structural fingerprint of one object type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuralFingerprint {
    pub shape: Vec<String>,
    pub digest: String,
    pub member_names: BTreeSet<String>,
}

/// Structural fingerprint of `def`'s own members.
#[must_use]
pub fn fingerprint(def: &ObjectTypeDef) -> StructuralFingerprint {
    let mut shape: Vec<String> = def
        .properties
        .iter()
        .map(property_feature)
        .chain(def.links.iter().map(link_feature))
        .collect();
    shape.sort_unstable();
    let mut hasher = Sha256::new();
    hasher.update(SHAPE_DOMAIN);
    for feature in &shape {
        hasher.update(feature.as_bytes());
        hasher.update(b"\n");
    }
    StructuralFingerprint {
        shape,
        digest: format!("{:x}", hasher.finalize()),
        member_names: member_names(def),
    }
}

pub(super) fn member_names(def: &ObjectTypeDef) -> BTreeSet<String> {
    def.properties
        .iter()
        .map(|p| p.id.as_str())
        .chain(def.links.iter().map(|l| l.id.as_str()))
        .map(normalize_name)
        .collect()
}

fn property_feature(p: &Property) -> String {
    let mut shape = serde_json::json!({
        "type": serde_json::to_value(&p.property_type).ok(),
        "constraints": serde_json::to_value(&p.constraints).ok(),
    });
    super::duplicates::strip_descriptions(&mut shape);
    format!("property:{}", canonical(&shape))
}

fn link_feature(l: &Link) -> String {
    let card = serde_json::to_value(l.cardinality)
        .ok()
        .map_or_else(String::new, |v| canonical(&v));
    format!("link:{}:{card}", l.target.as_str())
}

/// Normalize a name to lower-case ASCII alphanumerics.
#[must_use]
pub fn normalize_name(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Multiset `(shared, union)` overlap of two sorted shapes in O(L + R) with zero allocations.
#[must_use]
pub fn shape_overlap(
    left: &StructuralFingerprint,
    right: &StructuralFingerprint,
) -> (usize, usize) {
    let (mut li, mut ri) = (left.shape.iter().peekable(), right.shape.iter().peekable());
    let (mut shared, mut union) = (0_usize, 0_usize);
    while let (Some(&l), Some(&r)) = (li.peek(), ri.peek()) {
        match l.cmp(r) {
            Ordering::Equal => {
                shared = shared.saturating_add(1);
                li.next();
                ri.next();
            }
            Ordering::Less => {
                li.next();
            }
            Ordering::Greater => {
                ri.next();
            }
        }
        union = union.saturating_add(1);
    }
    union = union.saturating_add(li.count()).saturating_add(ri.count());
    (shared, union)
}

fn canonical(value: &serde_json::Value) -> String {
    norn_canonical::legacy_canonicalize_value(value)
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .unwrap_or_default()
}
