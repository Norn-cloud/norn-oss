//! SNAPSHOT-RECEIPT-1: a co-located hash cannot replace a receipt commitment.
/// The actual digest is computed from the complete canonical snapshot preimage.
pub(crate) fn receipt_digest_matches(expected: Option<&str>, actual: &str) -> bool {
    expected == Some(actual)
}
