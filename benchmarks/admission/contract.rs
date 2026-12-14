//! Compile beside the production module with rustc. No external dependencies.
mod commit_versions;
use commit_versions::{CurrentVersion, first_conflict};

struct View(Result<u64, ()>);

impl CurrentVersion<(), ()> for View {
    fn current(&mut self, _: &()) -> Result<u64, ()> {
        self.0
    }
}

fn admits(expected: u64, observed: Result<u64, ()>) -> bool {
    first_conflict(&mut View(observed), &[], &[((), expected)]) == Ok(None)
}

fn main() {
    // Enumerate in increasing order so the first discrepancy is minimal.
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
    // A lying host can claim an absent key at durable version one.
    assert!(admits(0, Ok(0)));
    assert!(!admits(0, Ok(1)));
    println!("25 observations, 5 errors, stale witness (0,1)");
}
