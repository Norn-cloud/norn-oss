#![doc = " Did-you-mean suggestions for actionable CLI and MCP argument errors."]

#[doc = " The closest candidate to `unknown` by case-insensitive edit distance, when it is close enough"]
#[doc = " to be a plausible typo (1 edit for names up to 3 bytes, 2 up to 6, 3 beyond)."]
pub(crate) fn closest<'a>(unknown: &str, candidates: &[&'a str]) -> Option<&'a str> {
    let max_dist = match unknown.len() {
        0..=3 => 1_usize,
        4..=6 => 2,
        _ => 3,
    };
    let mut best: Option<(&'a str, usize)> = None;
    for &candidate in candidates {
        let dist = edit_distance(unknown, candidate);
        if dist <= max_dist && best.is_none_or(|(_, best_dist)| dist < best_dist) {
            best = Some((candidate, dist));
        }
    }
    best.map(|(cand, _)| cand)
}

#[doc = " ` (did you mean `x`?)` for the closest candidate, or an empty string."]
pub(crate) fn did_you_mean(unknown: &str, candidates: &[&str]) -> String {
    closest(unknown, candidates)
        .map_or_else(String::new, |cand| format!(" (did you mean `{cand}`?)"))
}

#[doc = " Case-insensitive Levenshtein distance over ASCII-lowered bytes."]
fn edit_distance(left: &str, right: &str) -> usize {
    let left_bytes: Vec<u8> = left.as_bytes().iter().map(u8::to_ascii_lowercase).collect();
    let right_bytes: Vec<u8> = right
        .as_bytes()
        .iter()
        .map(u8::to_ascii_lowercase)
        .collect();
    let mut prev: Vec<usize> = (0..=right_bytes.len()).collect();
    let mut curr = vec![0_usize; prev.len()];
    for (row_idx, &left_byte) in left_bytes.iter().enumerate() {
        if let Some(first) = curr.first_mut() {
            *first = row_idx.saturating_add(1);
        }
        for (col_idx, &right_byte) in right_bytes.iter().enumerate() {
            let at = |row: &[usize], idx: usize| row.get(idx).copied().unwrap_or(usize::MAX);
            let deletion = at(&prev, col_idx.saturating_add(1)).saturating_add(1);
            let insertion = at(&curr, col_idx).saturating_add(1);
            let substitution =
                at(&prev, col_idx).saturating_add(usize::from(left_byte != right_byte));
            if let Some(slot) = curr.get_mut(col_idx.saturating_add(1)) {
                *slot = deletion.min(insertion).min(substitution);
            }
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev.last().copied().unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::{closest, did_you_mean, edit_distance};
    use norn_testkit::hegel::generators as gs;

    #[test]
    fn suggestions_respect_distance_and_case() {
        crate::test_support::assert_hegel(256, |tc| {
            let word = tc.draw(gs::from_regex("[a-z]{1,20}"));
            let suffix = tc.draw(gs::from_regex("[a-z]{0,6}"));
            let candidate = word.to_uppercase() + &suffix;
            assert_eq!(edit_distance(&word, &candidate), suffix.len());
            let accepted = suffix.len() <= word.len().div_ceil(3).min(3);
            assert_eq!(
                closest(&word, &[&candidate]),
                accepted.then_some(candidate.as_str())
            );
            assert_eq!(did_you_mean(&word, &[&candidate]).is_empty(), !accepted);
            Ok(())
        });
    }
}
