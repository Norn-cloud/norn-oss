//! Refusal pins never constitute proof or admission evidence.
use norn_checker::consistency::report::{Attempt, diagnose_attempt};
use norn_expr::schema::Schema;
use norn_testkit::hegel::generators as gs;
use std::collections::BTreeSet;

#[test]
fn attempted_bytes_reproduce_and_a_changed_byte_changes_pins() {
    crate::checker_fixture::hegel(256, |tc| {
        let bytes = tc.draw(gs::vecs(gs::integers::<u8>()).max_size(255));

        let schema = Schema::Boolean;
        let none = BTreeSet::new();
        let mut attempt = Attempt {
            source: &bytes,
            base: b"base",
            profile: b"profile",
            assumptions: "finite Boolean universe",
            schema: &schema,
            members: &[],
            editable: &none,
            protected: &none,
            max_calls: 100,
        };
        let first = diagnose_attempt(&attempt).digests;
        assert_eq!(&first, &diagnose_attempt(&attempt).digests);
        let mut changed = bytes.clone();
        changed.push(0);
        attempt.source = &changed;
        assert_ne!(first, diagnose_attempt(&attempt).digests);
    });
}
