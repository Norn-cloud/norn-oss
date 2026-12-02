//! ID-STABLE-1 second lens for the public `FactVersion` API (the inline Verus
//! proof in `src/version_check.rs` is the first lens).
//!
//! Boundary-exhaustive, not a proof: every listed version class (genesis, the
//! first and a middle version, and both ends of the `u64` range) crossed with
//! both liveness values, checked against the written ID-STABLE-1 truth table.

use norn_kernel::FactVersion;

const VERSIONS: [u64; 6] = [0, 1, 2, u64::MAX / 2, u64::MAX - 1, u64::MAX];

#[test]
fn deletion_is_exactly_retained_nonzero_absence() {
    for version in VERSIONS {
        for live in [false, true] {
            assert_eq!(
                FactVersion(version).has_committed_deletion(live),
                version != 0 && !live,
                "version {version}, live {live}",
            );
        }
    }
}

#[test]
fn successor_is_gapless_and_refuses_only_exhaustion() {
    for version in VERSIONS {
        match FactVersion(version).checked_next() {
            Some(FactVersion(next)) => {
                assert_eq!(next.checked_sub(1), Some(version), "gap after {version}");
                assert!(!FactVersion(next).has_committed_deletion(true));
            }
            None => assert_eq!(version, u64::MAX, "early exhaustion at {version}"),
        }
    }
}
