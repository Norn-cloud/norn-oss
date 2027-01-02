use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;

use norn_cell::{ObjectRecord, engine::SqlEngine};
use norn_ir::RuntimeValue;
use serde::Serialize;

use super::{MarkingCatalog, Projected, project};
use crate::host::DevHost;
use crate::object_routes::{ObservedRow, RowIdentity, RowValues};
use crate::objects::{
    NornAppliedQuery, NornObjectPage, NornObjectQueryPage, NornObjectRecord, NornQueriedRecord,
    NornQueryTotal, NornShownRecord,
};
use crate::refusal::Refusal;

mod sealed {
    pub trait Sealed {}
}

pub trait DisclosedDocument: Serialize + sealed::Sealed {}

impl sealed::Sealed for crate::object_routes::lineage::ObjectLineage {}
impl DisclosedDocument for crate::object_routes::lineage::ObjectLineage {}

impl sealed::Sealed for crate::object_routes::activity::ActivityPage {}
impl DisclosedDocument for crate::object_routes::activity::ActivityPage {}

pub fn serialize_disclosed(document: &impl DisclosedDocument) -> Result<String, Refusal> {
    serde_json::to_string(document).map_err(Refusal::host)
}

macro_rules! sealed_projection_eq {
    (
        $(#[$meta:meta])*
        pub struct $name:ident($inner:ty);
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Serialize)]
        #[serde(transparent)]
        pub struct $name {
            inner: $inner,
        }

        impl $name {
            #[must_use]
            pub const fn as_inner(&self) -> &$inner {
                &self.inner
            }
        }

        impl Deref for $name {
            type Target = $inner;

            fn deref(&self) -> &Self::Target {
                &self.inner
            }
        }

        impl AsRef<$inner> for $name {
            fn as_ref(&self) -> &$inner {
                &self.inner
            }
        }

        impl sealed::Sealed for $name {}
        impl DisclosedDocument for $name {}
    };
}

sealed_projection_eq!(
    pub struct DisclosedObject(NornObjectRecord);
);
sealed_projection_eq!(
    pub struct DisclosedObjectPage(NornObjectPage);
);
sealed_projection_eq!(
    pub struct DisclosedQueriedObject(NornQueriedRecord);
);
sealed_projection_eq!(
    pub struct DisclosedObjectQueryPage(NornObjectQueryPage);
);

sealed_projection_eq!(
    pub struct DisclosedShownRecord(NornShownRecord);
);

impl DisclosedQueriedObject {
    pub(crate) fn shown(self, seen: Option<String>) -> DisclosedShownRecord {
        DisclosedShownRecord {
            inner: NornShownRecord {
                record: self.inner,
                seen,
            },
        }
    }
}

impl DisclosedObjectQueryPage {
    pub(crate) fn shown(mut self, seen: Vec<Option<String>>) -> Self {
        self.inner.seen = Some(seen);
        self
    }
}

pub(crate) enum DisclosedListed {
    Withheld(RowIdentity),
    Projected {
        row: ObjectRecord,
        projected: Projected,
    },
}

impl DisclosedListed {
    pub(crate) fn id(&self) -> &str {
        match self {
            Self::Withheld(identity) => &identity.id,
            Self::Projected { row, .. } => &row.id,
        }
    }

    pub(crate) const fn comparable_values(&self) -> Option<&BTreeMap<String, RuntimeValue>> {
        match self {
            Self::Withheld(_) => None,
            Self::Projected { row, .. } => Some(&row.values),
        }
    }

    pub(crate) fn note_compared(&self, compared: &BTreeSet<&str>) {
        if let Self::Projected { projected, .. } = self
            && compared
                .iter()
                .any(|property| projected.masked.contains_key(*property))
        {
            note_marked_record();
        }
    }

    pub(crate) fn to_queried(&self) -> DisclosedQueriedObject {
        let inner = match self {
            Self::Withheld(identity) => NornQueriedRecord {
                object_type: identity.object_type.clone(),
                id: identity.id.clone(),
                scope: identity.scope.clone(),
                version: None,
                values: None,
                withheld: true,
                withheld_properties: Vec::new(),
                masked: BTreeMap::new(),
            },
            Self::Projected { row, projected } => NornQueriedRecord {
                object_type: row.object_type.clone(),
                id: row.id.clone(),
                scope: row.scope.clone(),
                version: Some(row.version),
                values: Some(row.values.clone()),
                withheld: false,
                withheld_properties: projected.withheld.clone(),
                masked: projected.masked.clone(),
            },
        };
        DisclosedQueriedObject { inner }
    }
}

pub(crate) fn project_object<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    catalog: &MarkingCatalog,
    identity: RowIdentity,
    values: RowValues,
    markings: &BTreeMap<String, Vec<String>>,
) -> DisclosedObject {
    let mut row = identity.with_values(values);
    let concealed = crate::fork_gate::conceal(&mut row, markings);
    let mut projected = project(host, actor, catalog, markings, &mut row);
    crate::personal::shown_in_row(&mut row);
    projected.withheld.extend(concealed);
    DisclosedObject {
        inner: NornObjectRecord::projected(row, projected),
    }
}

pub(crate) fn project_object_page(
    object_type: String,
    records: Vec<DisclosedObject>,
    quarantine_count: u64,
    scanned_through: Option<String>,
) -> DisclosedObjectPage {
    DisclosedObjectPage {
        inner: NornObjectPage {
            object_type,
            records: records.into_iter().map(|record| record.inner).collect(),
            quarantine_count,
            scanned_through,
        },
    }
}

thread_local! {
    static MARKED: Cell<bool> = const { Cell::new(false) };
}

struct Noted(bool);

impl Drop for Noted {
    fn drop(&mut self) {
        MARKED.set(self.0);
    }
}

pub fn noting_marked_records<T>(read: impl FnOnce() -> T) -> (T, bool) {
    let _outer = Noted(MARKED.replace(false));
    let answer = read();
    (answer, MARKED.get())
}

pub(crate) fn note_marked_record() {
    MARKED.set(true);
}

pub(crate) fn project_listed_row<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    catalog: &MarkingCatalog,
    observed: ObservedRow,
) -> Option<DisclosedListed> {
    match observed {
        ObservedRow::Quarantined => None,
        ObservedRow::Withheld(identity) => {
            note_marked_record();
            Some(DisclosedListed::Withheld(identity))
        }
        ObservedRow::Projected(identity, values, markings) => {
            if !markings.deciding().is_empty() {
                note_marked_record();
            }
            let mut row = identity.with_values(values);
            let concealed = crate::fork_gate::conceal(&mut row, markings.by_field());
            let mut projected = project(host, actor, catalog, markings.by_field(), &mut row);
            crate::personal::shown_in_row(&mut row);
            projected.withheld.extend(concealed);
            Some(DisclosedListed::Projected { row, projected })
        }
    }
}

impl DisclosedObjectQueryPage {
    pub(crate) const fn still_counting(mut self) -> Self {
        self.inner.total = None;
        self.inner.quarantine_count = None;
        self.inner.total_pending = true;
        self
    }
}

pub(crate) fn project_object_query_page(
    object_type: String,
    records: Vec<DisclosedQueriedObject>,
    quarantine_count: u64,
    query: NornAppliedQuery,
    next: Option<String>,
    total: Option<NornQueryTotal>,
) -> DisclosedObjectQueryPage {
    DisclosedObjectQueryPage {
        inner: NornObjectQueryPage {
            object_type,
            records: records.into_iter().map(|record| record.inner).collect(),
            quarantine_count: Some(quarantine_count),
            query,
            next,
            total,
            seen: None,
            total_pending: false,
        },
    }
}
