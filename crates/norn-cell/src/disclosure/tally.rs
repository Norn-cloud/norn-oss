use std::collections::BTreeSet;

use norn_ir::RuntimeObject;

use super::{CallerAuthority, DisclosureError, DisclosureRole, Projection, ReadMarkings, catalog};
use crate::bucket_sums::Totals;
use crate::engine::SqlEngine;
use crate::kept_tally::{Lists, TallyPlan};
use crate::{CellError, HostStore};

pub struct PermittedTally {
    rows: Vec<(RuntimeObject, ReadMarkings)>,
    lists: Lists,
    examined: u64,
}

impl PermittedTally {
    #[must_use]
    pub fn rows(&self) -> &[(RuntimeObject, ReadMarkings)] {
        &self.rows
    }

    #[must_use]
    pub const fn examined(&self) -> u64 {
        self.examined
    }

    #[must_use]
    pub fn total(&self, property: Option<&str>, rows: &BTreeSet<usize>) -> Option<Totals> {
        let rows = rows.iter().copied().collect::<Vec<_>>();
        self.lists.total(property, &rows)
    }
}

impl<E: SqlEngine> HostStore<E> {
    pub fn permitted_tally(
        &self,
        authority: &CallerAuthority,
        reveals: &[String],
        plan: &TallyPlan,
        mut reads: impl FnMut(&str, &str) -> (bool, bool),
    ) -> Result<Option<PermittedTally>, CellError> {
        authority
            .check(self, DisclosureRole::Read)
            .map_err(|DisclosureError::Unavailable| {
                CellError::ComputeRefused("disclosure.unavailable")
            })?;
        self.conn.read_snapshot(|| {
            let Some(kept) = self.kept_tally(plan)? else {
                return Ok(None);
            };
            let reader = self.read();
            let held = reader.quarantined_object_types(&plan.object_type)?;
            let catalog = catalog(self, &reader)?;
            let projection = Projection {
                reader,
                catalog,
                authority,
                reveals: Some(reveals),
                role: DisclosureRole::Read,
            };
            let (mut rows, mut lists) = (Vec::new(), Lists::new(plan));
            for (group, buckets) in kept.groups() {
                if reads(&group.object_type, &group.scope) != (true, true)
                    || held.contains(&group.object_type)
                    || !projection.permits_group(group)?
                {
                    continue;
                }
                let Some(buckets) = buckets else {
                    return Ok(None);
                };
                let Some(shown) = buckets.copied_to(&mut lists)? else {
                    return Ok(None);
                };
                rows.extend(shown.into_iter().map(|bucket| {
                    let markings = ReadMarkings {
                        fields: bucket.markings.clone(),
                        deciding: group.markings.clone(),
                    };
                    (bucket.values.clone(), markings)
                }));
            }
            Ok(Some(PermittedTally {
                rows,
                lists,
                examined: kept.examined,
            }))
        })
    }
}
