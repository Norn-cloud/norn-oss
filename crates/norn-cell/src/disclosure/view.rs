use std::collections::BTreeMap;
use std::sync::Arc;

use norn_ir::RuntimeValue;

use super::{
    CallerAuthority, DisclosedExportBatch, DisclosedField, DisclosedObject, DisclosedRow,
    DisclosureError, DisclosureRole, MarkingCatalog, catalog, label,
};
use crate::engine::SqlEngine;
use crate::{CellError, HostReader, HostStore, MAIN_WORLD, ObjectRecord};

const SCAN_PAGE: usize = 128;

/// Committed-state reads projected at the caller's authority.
///
/// Filters, limits and cursors operate on the disclosed view. The projection
/// omits withheld fields and never includes raw version or ledger counters.
pub struct GovernedReadView<'a, E: SqlEngine = crate::engine::DefaultEngine> {
    store: &'a HostStore<E>,
    authority: &'a CallerAuthority,
}

/// A caller-facing borrow of a single Cell. Only the host owns storage,
/// issues authority, and can inspect unprojected records. Pass this handle
/// to consumers that should see only disclosed data.
///
/// ```
/// use norn_cell::{CellStore, disclosure::*};
/// fn inspect(store: CellStore<'_>, auth: &CallerAuthority) -> Result<(), DisclosureError> {
///     let view = store.read(auth);
///     let _: Option<DisclosedObject> = view.object("Item", "1")?;
///     let _: Vec<DisclosedRow> = view.list("Item", None, 10)?;
///     let _: DisclosedExportBatch = view.export("Item", None, 10)?;
///     Ok(())
/// }
/// ```
///
/// ```compile_fail,E0061
/// fn unscoped(store: norn_cell::CellStore<'_>) {
///     let _ = store.read();
/// }
/// ```
///
/// ```compile_fail,E0599
/// fn elevate(store: norn_cell::CellStore<'_>, grants: norn_cell::disclosure::AuthorityGrants) {
///     let _ = store.issue_caller_authority(grants);
/// }
/// ```
///
/// ```compile_fail,E0308
/// fn raw(store: norn_cell::CellStore<'_>, auth: &norn_cell::disclosure::CallerAuthority) {
///     let _: Option<norn_cell::ObjectRecord> = store.read(auth).object("Item", "1").unwrap();
/// }
/// ```
pub struct CellStore<'a, E: SqlEngine = crate::engine::DefaultEngine>(&'a HostStore<E>);

impl<E: SqlEngine> HostStore<E> {
    /// Lend only the disclosure boundary to a caller.
    #[must_use]
    pub const fn caller_store(&self) -> CellStore<'_, E> {
        CellStore(self)
    }
}

impl<'store, E: SqlEngine> CellStore<'store, E> {
    /// Bind reads to the caller. Each operation checks its own role and scope.
    #[must_use]
    pub const fn read<'a>(&self, authority: &'a CallerAuthority) -> GovernedReadView<'a, E>
    where
        'store: 'a,
    {
        GovernedReadView {
            store: self.0,
            authority,
        }
    }
}

impl<E: SqlEngine> GovernedReadView<'_, E> {
    /// Read one visible object. Absent and withheld identities both yield `None`.
    ///
    /// # Errors
    /// The caller cannot read this Cell or the snapshot could not be served.
    pub fn object(
        &self,
        object_type: &str,
        id: &str,
    ) -> Result<Option<DisclosedObject>, DisclosureError> {
        self.authority.check(self.store, DisclosureRole::Read)?;
        Ok(self.store.conn.read_snapshot(|| {
            let reader = self.store.read();
            let Some(row) = reader.object(MAIN_WORLD, object_type, id)? else {
                return Ok(None);
            };
            let catalog = catalog(self.store, &reader)?;
            let projection = Projection {
                reader,
                catalog,
                authority: self.authority,
                role: DisclosureRole::Read,
            };
            Ok(projection.row(row)?.map(DisclosedObject))
        })?)
    }

    /// Read the durable observation of an action call by its record identity.
    ///
    /// # Errors
    /// As for a governed object read.
    pub fn action_observation(&self, id: &str) -> Result<Option<DisclosedObject>, DisclosureError> {
        self.object(norn_kernel::ACTION_CALL_TYPE, id)
    }

    /// List visible rows after the given id in deterministic id order.
    ///
    /// # Errors
    /// The caller cannot read this Cell or the snapshot could not be served.
    pub fn list(
        &self,
        object_type: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<DisclosedRow>, DisclosureError> {
        self.query(object_type, &BTreeMap::new(), after, limit)
    }

    /// Evaluate equality predicates exclusively against visible fields.
    ///
    /// # Errors
    /// The caller cannot read this Cell or the snapshot could not be served.
    pub fn query(
        &self,
        object_type: &str,
        filter: &BTreeMap<String, RuntimeValue>,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<DisclosedRow>, DisclosureError> {
        self.select(DisclosureRole::Read, object_type, filter, after, limit)
    }

    /// Produce a batch for export. Cell-resident rows and fields are withheld.
    ///
    /// # Errors
    /// The caller cannot export from this Cell or the snapshot could not be served.
    pub fn export(
        &self,
        object_type: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<DisclosedExportBatch, DisclosureError> {
        let rows = self.select(
            DisclosureRole::Export,
            object_type,
            &BTreeMap::new(),
            after,
            limit,
        )?;
        Ok(DisclosedExportBatch { rows })
    }

    /// Produce a remote mirror batch under its separate scope grant.
    ///
    /// # Errors
    /// The caller cannot mirror from this Cell or the snapshot could not be served.
    pub fn mirror(
        &self,
        object_type: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<DisclosedExportBatch, DisclosureError> {
        let rows = self.select(
            DisclosureRole::Mirror,
            object_type,
            &BTreeMap::new(),
            after,
            limit,
        )?;
        Ok(DisclosedExportBatch { rows })
    }

    fn select(
        &self,
        role: DisclosureRole,
        object_type: &str,
        filter: &BTreeMap<String, RuntimeValue>,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<DisclosedRow>, DisclosureError> {
        self.authority.check(self.store, role)?;
        Ok(self.store.conn.read_snapshot(|| {
            let reader = self.store.read();
            let catalog = catalog(self.store, &reader)?;
            Projection {
                reader,
                catalog,
                authority: self.authority,
                role,
            }
            .select(object_type, filter, after, limit)
        })?)
    }
}

struct Projection<'a, E: SqlEngine> {
    reader: HostReader<'a, E>,
    catalog: Arc<MarkingCatalog>,
    authority: &'a CallerAuthority,
    role: DisclosureRole,
}

impl<E: SqlEngine> Projection<'_, E> {
    fn select(
        &self,
        object_type: &str,
        filter: &BTreeMap<String, RuntimeValue>,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<DisclosedRow>, CellError> {
        if !self.reader.model().has_type(object_type) {
            return Err(CellError::UnknownObjectType(object_type.to_owned()));
        }
        let mut rows = Vec::new();
        let mut cursor = after.map(str::to_owned);
        while rows.len() < limit {
            let page =
                self.reader
                    .list_after(MAIN_WORLD, object_type, cursor.as_deref(), SCAN_PAGE)?;
            let Some(last) = page.last() else {
                break;
            };
            cursor = Some(last.id.clone());
            let exhausted = page.len() < SCAN_PAGE;
            for raw in page {
                if let Some(row) = self.row(raw)?
                    && filter.iter().all(|(field, value)| {
                        row.fields
                            .get(field)
                            .is_some_and(|visible| visible.value() == value)
                    })
                {
                    rows.push(row);
                    if rows.len() == limit {
                        return Ok(rows);
                    }
                }
            }
            if exhausted {
                break;
            }
        }
        Ok(rows)
    }

    fn permits<'b>(&self, ids: impl IntoIterator<Item = &'b str>) -> bool {
        label(&self.catalog, ids)
            .is_some_and(|label| self.authority.permits_label(self.role, &label))
    }

    fn row(&self, record: ObjectRecord) -> Result<Option<DisclosedRow>, CellError> {
        if !self.authority.permits_scope(self.role, &record.scope) {
            return Ok(None);
        }
        let Some(occurrence) = self.reader.fact_occurrence_markings(
            MAIN_WORLD,
            &record.object_type,
            &record.id,
            None,
        )?
        else {
            return Ok(None);
        };
        if !self.permits(occurrence.iter().map(String::as_str)) {
            return Ok(None);
        }
        let Some(markings) =
            self.reader
                .effective_markings(MAIN_WORLD, &record.object_type, &record.id, None)?
        else {
            return Ok(None);
        };
        let field_visible = |field: &str| {
            self.permits(
                markings
                    .get(field)
                    .into_iter()
                    .flatten()
                    .map(String::as_str),
            )
        };
        if action_identity_requires_field_lineage(&record)
            && !self.permits(markings.values().flatten().map(String::as_str))
        {
            return Ok(None);
        }
        if !self
            .reader
            .identity_properties(&record.object_type)?
            .iter()
            .all(|field| field_visible(field))
        {
            return Ok(None);
        }
        let fields = record
            .values
            .into_iter()
            .filter(|(field, _)| field_visible(field))
            .map(|(field, value)| (field, DisclosedField(value)))
            .collect();
        Ok(Some(DisclosedRow {
            object_type: record.object_type,
            id: record.id,
            fields,
        }))
    }
}

/// System action-call ids encode the submission key. The call's occurrence
/// must be covered by the same lineage as its fields.
fn action_identity_requires_field_lineage(record: &ObjectRecord) -> bool {
    record.object_type == norn_kernel::ACTION_CALL_TYPE
}
