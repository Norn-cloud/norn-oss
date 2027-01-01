use std::collections::BTreeMap;

use norn_ir::RuntimeValue;

#[must_use]
pub fn matches_filter<'row>(
    filter: &BTreeMap<String, RuntimeValue>,
    shown: impl Fn(&str) -> Option<&'row RuntimeValue>,
) -> bool {
    filter.iter().all(|(name, want)| shown(name) == Some(want))
}
