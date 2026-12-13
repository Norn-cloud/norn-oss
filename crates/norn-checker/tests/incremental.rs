#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "differential admission fixtures"
)]
use std::collections::BTreeSet;

use norn_checker::{Admission, AdmissionCache};
use norn_checker::{EntityArtifactSetContext, check_artifact_set, diagnostics_to_json};
use norn_ir::ArtifactEnvelope;
use norn_testkit::hegel::generators as gs;

#[path = "../../../registry/core/src/units.rs"]
mod units;

fn registry() -> BTreeSet<norn_ir::PropertyTypeName> {
    BTreeSet::new()
}

fn fixture() -> Vec<ArtifactEnvelope> {
    let mut pool = vec![units::pack().expect("units")];
    for text in [
        include_str!("../../../registry/packs/rea/artifacts/core.Commitment.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.Resource.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.EconomicEvent.interface.json"),
        include_str!("../../../registry/packs/rea/artifacts/core.Agent.interface.json"),
    ] {
        pool.push(serde_json::from_str(text).expect("REA interface"));
    }
    pool.extend(
        serde_json::from_str::<Vec<ArtifactEnvelope>>(include_str!(
            "../../../tools/norn-ts/fixtures/definitions/jewelry-pricing.ir.json"
        ))
        .expect("jewelry"),
    );
    pool
}

fn compare(
    cache: &mut AdmissionCache,
    pool: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> Admission {
    let incremental = cache.check(pool, context);
    let full = check_artifact_set(pool, context);
    assert_eq!(
        diagnostics_to_json(&incremental.findings),
        diagnostics_to_json(&full)
    );
    let fresh = AdmissionCache::new(&[7; 32], "structural", "no solver").check(pool, context);
    assert_eq!(
        incremental
            .evidence
            .iter()
            .map(|e| (&e.artifact_id, &e.closure_digest))
            .collect::<Vec<_>>(),
        fresh
            .evidence
            .iter()
            .map(|e| (&e.artifact_id, &e.closure_digest))
            .collect::<Vec<_>>()
    );
    incremental
}

#[test]
fn generated_edits_equal_full_admission() {
    crate::checker_fixture::hegel(64, |tc| {
        let edits = tc.draw(
            gs::vecs(norn_testkit::hegel::tuples!(
                gs::integers::<u8>().max_value(8),
                gs::integers::<u8>()
            ))
            .min_size(1)
            .max_size(31),
        );

        let registry = registry();
        let mut cache = AdmissionCache::new(&[7; 32], "structural", "no solver");
        let original = fixture();
        let mut pool = original.clone();
        let mut base = Vec::new();
        for (op, value) in edits {
            let i = usize::from(value)
                .checked_rem(pool.len())
                .expect("nonempty pool");
            match op {
                0 => {
                    pool[i].name = if value % 2 == 0 {
                        String::new()
                    } else {
                        format!("edited {value}")
                    }
                }
                1 => pool[i].version = format!("{value}.0.0"),
                2 => pool[i].scope.tenant_id = Some(format!("tenant{value}")),
                3 => {
                    pool[i].dependencies.clear();
                }
                4 => {
                    pool.rotate_left(1);
                }
                5 if pool.len() > 1 => {
                    pool.remove(i);
                }
                6 => {
                    pool.push(
                        original[usize::from(value)
                            .checked_rem(original.len())
                            .expect("fixture")]
                        .clone(),
                    );
                }
                7 => {
                    base = if value % 2 == 0 {
                        original.clone()
                    } else {
                        Vec::new()
                    };
                }
                _ => {
                    pool = original.clone();
                }
            }
            let context = EntityArtifactSetContext {
                registry: &registry,
                base: &base,
                tenant: None,
            };
            compare(&mut cache, &pool, &context);
        }
    });
}
