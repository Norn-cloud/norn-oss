//! Refusal pins never constitute proof or admission evidence.
use norn_checker::consistency::report::{Attempt, diagnose_attempt};
use norn_expr::schema::Schema;
use std::collections::BTreeSet;

proptest::proptest! {
    #[test]
    fn attempted_bytes_reproduce_and_a_changed_byte_changes_pins(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..256)) {
        let schema = Schema::Boolean;
        let none = BTreeSet::new();
        let mut attempt = Attempt { source: &bytes, base: b"base", profile: b"profile", assumptions: "finite Boolean universe", schema: &schema, members: &[], editable: &none, protected: &none, max_calls: 100 };
        let first = diagnose_attempt(&attempt).digests;
        proptest::prop_assert_eq!(&first, &diagnose_attempt(&attempt).digests);
        let mut changed = bytes.clone(); changed.push(0);
        attempt.source = &changed;
        proptest::prop_assert_ne!(first, diagnose_attempt(&attempt).digests);
    }
}
