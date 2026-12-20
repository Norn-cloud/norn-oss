#[path = "../../crates/norn-kernel/src/commit_versions.rs"]
mod commit_versions;
#[path = "../../verification/kernel-v2/drivers/lookups.rs"]
mod lookups;

fn admits(expected: u64, observed: Result<u64, ()>) -> bool {
    commit_versions::compare_version((), expected, observed) == Ok(None)
}

fn main() {
    lookups::check_order();
    for expected in 0..=4 {
        for actual in 0..=4 {
            assert_eq!(
                admits(expected, Ok(actual)),
                actual == expected,
                "cas_safe expected={expected} actual={actual}"
            );
        }
        assert!(!admits(expected, Err(())));
    }
    assert!(admits(0, Ok(0)));
    assert!(!admits(0, Ok(1)));
    println!("25 observations, 5 errors, stale witness (0,1)");
}
