use std::collections::BTreeMap;
use std::ops::Deref;

use norn_cell::{ObjectRecord, engine::SqlEngine};
use norn_ir::RuntimeValue;
use serde::Serialize;

use super::{MarkingCatalog, Projected, project};
use crate::host::DevHost;
use crate::objects::{
    NornAppliedQuery, NornObjectPage, NornObjectQueryPage, NornObjectRecord, NornQueriedRecord,
    NornQueryTotal,
};
use crate::refusal::Refusal;

mod sealed {
    pub trait Sealed {}
}

pub trait DisclosedDocument: Serialize + sealed::Sealed {}

impl sealed::Sealed for crate::object_routes::lineage::ObjectLineage {}
impl DisclosedDocument for crate::object_routes::lineage::ObjectLineage {}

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

pub(crate) struct DisclosedListed {
    row: ObjectRecord,
    readable: bool,
    projected: Projected,
}

impl DisclosedListed {
    pub(crate) fn id(&self) -> &str {
        &self.row.id
    }

    pub(crate) const fn comparable_values(&self) -> Option<&BTreeMap<String, RuntimeValue>> {
        if self.readable {
            Some(&self.row.values)
        } else {
            None
        }
    }

    pub(crate) fn to_queried(&self) -> DisclosedQueriedObject {
        DisclosedQueriedObject {
            inner: NornQueriedRecord {
                object_type: self.row.object_type.clone(),
                id: self.row.id.clone(),
                scope: self.row.scope.clone(),
                version: self.readable.then_some(self.row.version),
                values: self.readable.then(|| self.row.values.clone()),
                withheld: !self.readable,
                withheld_properties: self.projected.withheld.clone(),
                masked: self.projected.masked.clone(),
            },
        }
    }
}

pub(crate) fn project_object<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    catalog: &MarkingCatalog,
    markings: Option<&BTreeMap<String, Vec<String>>>,
    mut row: ObjectRecord,
) -> DisclosedObject {
    let projected = project(host, actor, catalog, markings, &mut row);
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

pub(crate) fn project_listed_row<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    readable: bool,
    catalog: Option<&MarkingCatalog>,
    markings: Option<&BTreeMap<String, Vec<String>>>,
    mut row: ObjectRecord,
) -> DisclosedListed {
    if !readable {
        row.values.clear();
        return DisclosedListed {
            row,
            readable: false,
            projected: Projected::default(),
        };
    }
    let projected = match catalog {
        Some(catalog) => project(host, actor, catalog, markings, &mut row),
        None => project(host, actor, &super::built_in_catalog(), None, &mut row),
    };
    DisclosedListed {
        row,
        readable: true,
        projected,
    }
}

pub(crate) fn project_queried_object<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    readable: bool,
    catalog: Option<&MarkingCatalog>,
    markings: Option<&BTreeMap<String, Vec<String>>>,
    row: ObjectRecord,
) -> DisclosedQueriedObject {
    project_listed_row(host, actor, readable, catalog, markings, row).to_queried()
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
            quarantine_count,
            query,
            next,
            total,
        },
    }
}
