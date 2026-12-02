//! SNAPSHOT-RECEIPT-1: a co-located hash cannot replace a receipt commitment.
/// The actual digest is computed from the complete canonical snapshot preimage.
pub(crate) fn receipt_digest_matches(expected: Option<&str>, actual: &str) -> bool {
    expected == Some(actual)
}

#[cfg(test)]
mod tests {
    use super::receipt_digest_matches;
    use norn_testkit::proptest::prelude::*;
    proptest! {
        #[test]
        fn only_the_exact_bound_digest_accepts(expected in ".{0,128}", actual in ".{0,128}") {
            prop_assert!(!receipt_digest_matches(None, &actual));
            prop_assert!(receipt_digest_matches(Some(&actual), &actual));
            prop_assert_eq!(receipt_digest_matches(Some(&expected), &actual), expected == actual);
        }
    }

    /// SNAPSHOT-RECEIPT-1, exhaustive over every valid UTF-8 string of type
    /// `[u8; 2]` (18,304 strings) and every ordered pair of them.
    #[test]
    fn only_the_exact_bound_digest_accepts_for_every_two_byte_string() {
        let strings: Vec<String> = (0..=u16::MAX)
            .filter_map(|n| String::from_utf8(n.to_be_bytes().to_vec()).ok())
            .collect();
        // 128 x 128 ASCII pairs plus 30 x 64 two-byte scalars (C2..=DF, 80..=BF).
        assert_eq!(strings.len(), 18_304);
        for expected in &strings {
            assert!(!receipt_digest_matches(None, expected));
            assert!(receipt_digest_matches(Some(expected.as_str()), expected));
            for actual in &strings {
                assert_eq!(
                    receipt_digest_matches(Some(expected.as_str()), actual),
                    expected == actual
                );
            }
        }
    }
}
