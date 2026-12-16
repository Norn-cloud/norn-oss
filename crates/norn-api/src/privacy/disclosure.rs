#![doc = " Sealed, response-ready disclosure projections for object reads."]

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

#[doc = " A response-ready wire document produced exclusively by [`crate::privacy::disclosure`]."]
pub trait DisclosedDocument: Serialize + sealed::Sealed {}

#[doc = " Serialize a sealed [`DisclosedDocument`] into its wire JSON representation."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " A serialization failure."]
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
            #[doc = " Read-only access to the already-projected wire document."]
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
    #[doc = " One projected object record (`GET` / page item)."]
    pub struct DisclosedObject(NornObjectRecord);
);
sealed_projection_eq!(
    #[doc = " One projected page of objects."]
    pub struct DisclosedObjectPage(NornObjectPage);
);
sealed_projection_eq!(
    #[doc = " One projected grid record (`GET /v1/objects/{type}/{id}` or grid item)."]
    pub struct DisclosedQueriedObject(NornQueriedRecord);
);
sealed_projection_eq!(
    #[doc = " One projected page of grid query results (`GET /v1/objects/{type}`)."]
    pub struct DisclosedObjectQueryPage(NornObjectQueryPage);
);

#[doc = " A sealed grid-scan row: Population was granted, and when `readable` is true"]
#[doc = " its values have already passed through `privacy::project`."]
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

#[doc = " Project one readable `ObjectRecord` through PRIVACY-1 masking."]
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

#[doc = " Assemble a sealed page from already-projected [`DisclosedObject`] entries."]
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

#[doc = " Project one grid-scan row under its visibility (`readable`) and effective markings."]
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

#[doc = " Project one grid record (`GET /v1/objects/{type}/{id}`)."]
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

#[doc = " Assemble a sealed grid query page from already-projected records."]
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
