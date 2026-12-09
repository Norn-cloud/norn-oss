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

impl<E: SqlEngine> Writer<'_, E> {
    /// Add the presence-only and written-value labels to `inherited`, the
    /// whole-commit lineage, and keep the program counter apart.
    pub(super) fn split_lineage(
        &self,
        inherited: &mut BTreeSet<String>,
    ) -> Result<SplitLineage, CellError> {
        inherited.extend(self.presence_lineage_markings()?);
        let counter = inherited.clone();
        let values = self.write_value_markings()?;
        for labels in values.values() {
            inherited.extend(labels.iter().cloned());
        }
        Ok(SplitLineage { counter, values })
    }

    /// Labels of the kernel-proven presence-only operands, without the
    /// markings whose mask already shows null apart from non-null.
    fn presence_lineage_markings(&self) -> Result<BTreeSet<String>, CellError> {
        let mut labels = BTreeSet::new();
        if self.batch.marking_presence_reads.is_empty() {
            return Ok(labels);
        }
        for (read, properties) in &self.batch.marking_presence_reads {
            labels.extend(self.property_lineage_markings(read, properties)?);
        }
        let preserving = crate::disclosure::presence_preserving(&self.reader())?;
        Ok(labels.difference(&preserving).cloned().collect())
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

    /// Apply `whole` to `properties` of a snapshot, unless the kernel split
    /// its target's lineage: then each changed property inherits the
    /// program counter plus only its own value operands, and derived
    /// properties keep `whole`.
    pub(super) fn apply_split_lineage(
        &self,
        (object_type, key, version): (&str, &str, u64),
        (properties, derived): (&BTreeSet<String>, &BTreeSet<String>),
        whole: &BTreeSet<String>,
        (split, destinations): (&SplitLineage, &DestinationMarkings),
    ) -> Result<(), CellError> {
        let root = self.reader().root_type(object_type)?.to_owned();
        let targeted = split
            .values
            .keys()
            .any(|(target_root, target_key, _)| *target_root == root && target_key == key);
        if !targeted || properties.is_empty() {
            return self.apply_read_lineage_to_version(
                object_type,
                key,
                version,
                properties,
                whole,
            );
        }
        let counter =
            self.destination_value_lineage(&split.counter, destinations, object_type, key)?;
        if !whole.is_empty() {
            for property in properties.intersection(derived) {
                self.extend_marking_snapshot(object_type, key, property, version, whole)?;
            }
        }
        for property in properties.difference(derived) {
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
