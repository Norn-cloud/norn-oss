//! Per-write marking lineage: the kernel splits a target's reads into the
//! program counter every changed property inherits and each written
//! property's own value operands.

use std::collections::{BTreeMap, BTreeSet};

use super::{DestinationMarkings, Writer};
use crate::engine::SqlEngine;
use crate::error::CellError;

/// Labels of each written `(root type, key, property)` value's operands.
type WriteValueMarkings = BTreeMap<(String, String, String), BTreeSet<String>>;

/// The program-counter labels every changed target property inherits, with
/// each written property's value labels.
pub(super) struct SplitLineage {
    counter: BTreeSet<String>,
    values: WriteValueMarkings,
}

impl SplitLineage {
    /// What every write and link of the commit inherits: its reads and
    /// traversed links, never the value operands only split properties
    /// carry.
    pub(super) const fn counter(&self) -> &BTreeSet<String> {
        &self.counter
    }

    /// What a created row's occurrence inherits: in a split commit, the
    /// program counter, never the value operands only its properties carry.
    pub(super) fn occurrence<'s>(
        &'s self,
        split: bool,
        whole: &'s BTreeSet<String>,
    ) -> &'s BTreeSet<String> {
        if split || !self.values.is_empty() {
            &self.counter
        } else {
            whole
        }
    }
}

impl<E: SqlEngine> Writer<'_, E> {
    /// Add the written-value labels to `inherited`, the whole-commit
    /// lineage, and keep the program counter apart.
    pub(super) fn split_lineage(
        &self,
        inherited: &mut BTreeSet<String>,
    ) -> Result<SplitLineage, CellError> {
        let counter = inherited.clone();
        let values = self.write_value_markings()?;
        for labels in values.values() {
            inherited.extend(labels.iter().cloned());
        }
        Ok(SplitLineage { counter, values })
    }

    /// Resolve each written property's kernel-proven value operands before
    /// this commit mutates any of them.
    fn write_value_markings(&self) -> Result<WriteValueMarkings, CellError> {
        let mut values = WriteValueMarkings::new();
        for (target, property, reads) in &self.batch.marking_write_reads {
            let root = self
                .reader()
                .root_type(target.object_type.as_str())?
                .to_owned();
            let labels = values
                .entry((root, target.key.clone(), property.clone()))
                .or_default();
            for (read, properties) in reads {
                labels.extend(self.property_lineage_markings(read, properties)?);
            }
        }
        Ok(values)
    }

    /// The properties of `(object_type, key)` whose value the kernel split
    /// from the program counter; empty when it split none of them.
    pub(super) fn split_targets(
        &self,
        split: &SplitLineage,
        object_type: &str,
        key: &str,
    ) -> Result<BTreeSet<String>, CellError> {
        let root = self.reader().root_type(object_type)?.to_owned();
        Ok(split
            .values
            .keys()
            .filter(|(target_root, target_key, _)| *target_root == root && target_key == key)
            .map(|(_, _, property)| property.clone())
            .collect())
    }

    /// Whether `(object_type, key)` has any split property lineage.
    pub(super) fn has_split_targets(
        &self,
        split: &SplitLineage,
        object_type: &str,
        key: &str,
    ) -> Result<bool, CellError> {
        Ok(!self.split_targets(split, object_type, key)?.is_empty())
    }

    /// Apply `whole` to `properties` of a snapshot, unless the kernel split
    /// its target's lineage: then each changed property, and each split one
    /// whether or not its value changed, inherits the program counter plus
    /// only its own value operands, and derived properties keep `whole`.
    /// Labelling every split property keeps an unchanged secret-derived value
    /// from labelling differently than a changed one.
    pub(super) fn apply_split_lineage(
        &self,
        (object_type, key, version): (&str, &str, u64),
        (properties, derived): (&BTreeSet<String>, &BTreeSet<String>),
        whole: &BTreeSet<String>,
        (split, destinations): (&SplitLineage, &DestinationMarkings),
    ) -> Result<(), CellError> {
        let targets = self.split_targets(split, object_type, key)?;
        if targets.is_empty() {
            return self.apply_read_lineage_to_version(
                object_type,
                key,
                version,
                properties,
                whole,
            );
        }
        let root = self.reader().root_type(object_type)?.to_owned();
        let counter =
            self.destination_value_lineage(&split.counter, destinations, object_type, key)?;
        if !whole.is_empty() {
            for property in properties.intersection(derived) {
                self.extend_marking_snapshot(object_type, key, property, version, whole)?;
            }
        }
        for property in &labelled(properties, derived, &targets) {
            let mut labels = counter.clone();
            if let Some(values) =
                split
                    .values
                    .get(&(root.clone(), key.to_owned(), property.clone()))
            {
                labels.extend(values.iter().cloned());
            }
            if !labels.is_empty() {
                self.extend_marking_snapshot(object_type, key, property, version, &labels)?;
            }
        }
        Ok(())
    }
}

/// The properties a split write labels with the program counter and their
/// own value operands: every changed and every split one, whether or not
/// its value changed, but never a derived one.
fn labelled(
    changed: &BTreeSet<String>,
    derived: &BTreeSet<String>,
    targets: &BTreeSet<String>,
) -> BTreeSet<String> {
    let touched: BTreeSet<String> = changed.union(targets).cloned().collect();
    touched.difference(derived).cloned().collect()
}

#[cfg(test)]
#[test]
fn split_writes_label_unchanged_split_properties_but_never_derived_ones() {
    let set = |names: &str| names.split_whitespace().map(str::to_owned).collect();
    for (changed, derived, targets, want) in [
        ("status", "", "flag", "flag status"),
        ("status flag", "", "flag", "flag status"),
        ("status total", "total", "flag total", "flag status"),
    ] {
        let got = labelled(&set(changed), &set(derived), &set(targets));
        assert_eq!(got, set(want), "{changed} / {targets}");
    }
}
