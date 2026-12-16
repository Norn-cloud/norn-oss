#![doc = " Embed rational octagonal comparisons on a common integer grid (`> 4n`)."]

use super::MAX_OCTAGON_VARS;

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        (a, b) = (b, a.checked_rem(b).unwrap_or(0));
    }
    a
}

fn literal(text: &str) -> Option<(i128, i128)> {
    let (n, d) = if let Some((whole, frac)) = text.split_once('.') {
        if frac.is_empty() || !frac.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let d = 10_i128.checked_pow(u32::try_from(frac.len()).ok()?)?;
        let n = whole
            .parse::<i128>()
            .ok()?
            .checked_mul(d)?
            .checked_add(frac.parse().ok()?)?;
        (n, d)
    } else if let Some((n, d)) = text.split_once('/') {
        (n.parse().ok()?, d.parse().ok()?)
    } else {
        (text.parse().ok()?, 1)
    };
    if d <= 0 {
        return None;
    }
    let g = gcd(n, d);
    Some((n.checked_div(g)?, d.checked_div(g)?))
}

pub(in crate::formal) fn normalize(source: &str) -> Option<String> {
    if source.len() > 4096 {
        return None;
    }
    let mut parts = Vec::new();
    let (mut rest, mut denom) = (source, 1_i128);
    while let Some(first) = rest.chars().next() {
        let len = if first.is_ascii_digit() {
            rest.bytes()
                .take_while(|c| c.is_ascii_digit() || matches!(c, b'.' | b'/'))
                .count()
        } else if first.is_ascii_alphabetic() || first == '_' {
            rest.bytes()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_'))
                .count()
        } else {
            first.len_utf8()
        };
        let (part, tail) = rest.split_at_checked(len)?;
        let value = if first.is_ascii_digit() {
            let (n, d) = literal(part)?;
            denom = denom.checked_div(gcd(denom, d))?.checked_mul(d)?;
            Some((n, d))
        } else {
            None
        };
        parts.push((part, value));
        rest = tail;
    }
    let grid = i128::try_from(MAX_OCTAGON_VARS)
        .ok()?
        .checked_mul(8)?
        .checked_add(8)?;
    let max_scaled = i128::MAX.checked_div(grid.checked_mul(grid)?)?;
    let mut output = String::with_capacity(source.len());
    for (part, value) in parts {
        if let Some((n, d)) = value {
            let scaled = denom.checked_div(d)?.checked_mul(n)?.checked_mul(grid)?;
            if scaled > max_scaled {
                return None;
            }
            output.push_str(&scaled.to_string());
        } else {
            output.push_str(part);
        }
    }
    Some(output)
}

#[doc = " Decide satisfiability over exact rational numbers, including strict bounds."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " The formula is unsupported or exceeds the deterministic analysis budget."]
pub fn check_guard_satisfiable(guard: &str) -> Result<bool, String> {
    let scaled =
        normalize(guard).ok_or("rational literal or formula exceeds the exact octagon profile")?;
    match super::check_guard_satisfiable(&scaled).map_err(|e| format!("{e:?}"))? {
        super::GuardSatResult::Satisfiable => Ok(true),
        super::GuardSatResult::Unsatisfiable => Ok(false),
        super::GuardSatResult::Unknown { unsupported_atoms } => Err(format!(
            "unsupported atoms: {}",
            unsupported_atoms.join(", ")
        )),
    }
}

#[doc = " Decide whether the guards share a rational valuation."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Either guard is unsupported or the conjunction exceeds the analysis budget."]
pub fn check_guards_overlap(left: &str, right: &str) -> Result<bool, String> {
    check_guard_satisfiable(&format!("({left}) and ({right})"))
}

#[doc = " Decide whether every rational valuation of the premise satisfies the conclusion."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Either guard is unsupported or the implication exceeds the analysis budget."]
pub fn check_guard_entailment(premise: &str, conclusion: &str) -> Result<bool, String> {
    check_guard_satisfiable(&format!("({premise}) and not ({conclusion})")).map(|sat| !sat)
}
