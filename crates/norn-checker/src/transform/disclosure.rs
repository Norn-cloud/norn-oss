//! Column-level marking propagation through view transformations.

use super::{Builder, Column};
use std::collections::BTreeSet;

impl Builder<'_, '_> {
    pub(super) fn scan_markings<'a>(
        &mut self,
        alias: &'a str,
        markings: impl IntoIterator<Item = &'a norn_ir::MarkingId>,
        at: &str,
    ) -> Option<BTreeSet<String>> {
        self.join_markings(markings.into_iter().map(|m| (alias, m.as_str())), at)
    }

    pub(super) fn read_markings<'a>(
        &mut self,
        columns: impl IntoIterator<Item = &'a Column>,
        at: &str,
    ) -> Option<BTreeSet<String>> {
        self.join_markings(
            columns.into_iter().flat_map(|column| {
                column
                    .markings
                    .iter()
                    .map(|m| (column.name.as_str(), m.as_str()))
            }),
            at,
        )
    }

    fn join_markings<'a>(
        &mut self,
        origins: impl IntoIterator<Item = (&'a str, &'a str)>,
        at: &str,
    ) -> Option<BTreeSet<String>> {
        crate::markings::sink_markings(origins)
            .map_err(|error| self.fail("verification.analysis.refused", error.to_string(), at))
            .ok()
    }
}
