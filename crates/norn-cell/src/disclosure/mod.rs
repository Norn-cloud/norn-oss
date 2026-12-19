use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_ir::{ArtifactEnvelope, MarkingId, MarkingIr, RuntimeValue};
use serde::Serialize;

use crate::classification::ClassificationLabel;
use crate::engine::{DefaultEngine, SqlEngine};
use crate::{CellError, HostReader, HostStore, MAIN_WORLD, MarkingDeclassification, ObjectRecord};

const SCAN_PAGE: usize = 128;
type MarkingCatalog = BTreeMap<MarkingId, MarkingIr>;

macro_rules! disclosure_types { ($($item:item)*) => {$($item)*}; }

disclosure_types! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub enum DisclosureRole { Read, Export, Mirror, Declassify }
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    pub struct DeclassificationGrant {
        pub object_type: String, pub key: String, pub property: String,
        pub version: u64, pub markings: BTreeSet<String>,
    }
    pub struct AuthorityGrants {
        pub principal: String, pub clearance: ClassificationLabel,
        pub roles: BTreeMap<DisclosureRole, BTreeSet<String>>,
        pub declassifications: BTreeSet<DeclassificationGrant>,
    }
    pub struct CallerAuthority { cell: Arc<()>, grants: AuthorityGrants }
    #[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, Serialize)]
    pub enum DisclosureError {
        #[error("disclosure.unavailable")] #[serde(rename = "disclosure.unavailable")] Unavailable,
    }
    #[derive(Debug, Clone, PartialEq, Serialize)] #[serde(transparent)]
    pub struct DisclosedField(RuntimeValue);
    #[derive(Debug, Clone, PartialEq, Serialize)] #[serde(transparent)]
    pub struct DisclosedObject(DisclosedRow);
    #[derive(Debug, Clone, PartialEq, Serialize)] #[serde(rename_all = "camelCase")]
    pub struct DisclosedRow { object_type: String, id: String, fields: BTreeMap<String, DisclosedField> }
    #[derive(Debug, Clone, PartialEq, Serialize)]
    pub struct DisclosedExportBatch { rows: Vec<DisclosedRow> }
    #[derive(Debug, Clone)]
    pub(crate) struct CachedCatalog { identity: Option<(u64, String)>, external_version: u64, catalog: Arc<MarkingCatalog> }
    pub struct GovernedReadView<'a, E: SqlEngine = DefaultEngine> { store: &'a HostStore<E>, authority: &'a CallerAuthority }
    pub struct CellStore<'a, E: SqlEngine = DefaultEngine>(&'a HostStore<E>);
    struct Projection<'a, E: SqlEngine> { reader: HostReader<'a, E>, catalog: Arc<MarkingCatalog>, authority: &'a CallerAuthority, role: DisclosureRole }
}

impl From<&MarkingDeclassification> for DeclassificationGrant {
    fn from(c: &MarkingDeclassification) -> Self {
        Self {
            object_type: c.object_type.clone(),
            key: c.key.clone(),
            property: c.property.clone(),
            version: c.expected_version,
            markings: c.markings.iter().cloned().collect(),
        }
    }
}

impl<E: SqlEngine> HostStore<E> {
    #[must_use]
    pub fn issue_caller_authority(&self, grants: AuthorityGrants) -> CallerAuthority {
        CallerAuthority {
            cell: Arc::clone(&self.instance_identity),
            grants,
        }
    }
    #[must_use]
    pub const fn caller_store(&self) -> CellStore<'_, E> {
        CellStore(self)
    }
}

impl CallerAuthority {
    fn check<E: SqlEngine>(
        &self,
        store: &HostStore<E>,
        role: DisclosureRole,
    ) -> Result<(), DisclosureError> {
        if Arc::ptr_eq(&self.cell, &store.instance_identity)
            && !self.grants.principal.trim().is_empty()
            && self
                .grants
                .roles
                .get(&role)
                .is_some_and(|s| s.iter().any(|x| !x.trim().is_empty()))
        {
            Ok(())
        } else {
            Err(DisclosureError::Unavailable)
        }
    }
    fn permits_scope(&self, role: DisclosureRole, scope: &str) -> bool {
        !scope.trim().is_empty()
            && self
                .grants
                .roles
                .get(&role)
                .is_some_and(|s| s.contains(scope))
    }
    fn permits_label(&self, role: DisclosureRole, label: &ClassificationLabel) -> bool {
        (!label.local_only() || role == DisclosureRole::Read)
            && label.flows_to(&self.grants.clearance)
    }
}

impl From<CellError> for DisclosureError {
    fn from(_: CellError) -> Self {
        Self::Unavailable
    }
}
impl DisclosedField {
    #[must_use]
    pub const fn value(&self) -> &RuntimeValue {
        &self.0
    }
}
impl DisclosedObject {
    #[must_use]
    pub const fn row(&self) -> &DisclosedRow {
        &self.0
    }
}
impl DisclosedRow {
    #[must_use]
    pub fn object_type(&self) -> &str {
        &self.object_type
    }
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
    #[must_use]
    pub const fn fields(&self) -> &BTreeMap<String, DisclosedField> {
        &self.fields
    }
}
impl DisclosedExportBatch {
    #[must_use]
    pub fn rows(&self) -> &[DisclosedRow] {
        &self.rows
    }
}

fn catalog<E: SqlEngine>(
    store: &HostStore<E>,
    reader: &HostReader<'_, E>,
) -> Result<Arc<MarkingCatalog>, CellError> {
    let (external, identity) = (
        store.conn.external_data_version()?,
        reader.active_definitions_identity()?,
    );
    if let Some(ev) = external
        && let Some(cached) = store.disclosure_catalog.borrow().as_ref()
        && cached.external_version == ev
        && cached.identity == identity
    {
        return Ok(Arc::clone(&cached.catalog));
    }
    *store.disclosure_catalog.borrow_mut() = None;
    let cat = match identity.as_ref() {
        None => Arc::new(BTreeMap::new()),
        Some((ver, receipt)) => {
            let inst = reader.installed_definitions(Some(*ver))?.ok_or_else(|| {
                CellError::LedgerCorrupt {
                    seq: *ver,
                    reason: "active definitions pointer has no retained version".to_owned(),
                }
            })?;
            if inst.version != *ver || inst.receipt_sha256 != *receipt {
                return Err(CellError::LedgerCorrupt {
                    seq: *ver,
                    reason: "active definitions changed while reading disclosure catalog"
                        .to_owned(),
                });
            }
            let artifacts: Vec<ArtifactEnvelope> =
                serde_json::from_str(&inst.canonical_set).map_err(CellError::Json)?;
            Arc::new(norn_checker::marking_catalog_from_artifacts(&artifacts))
        }
    };
    if let Some(ev) = external {
        *store.disclosure_catalog.borrow_mut() = Some(CachedCatalog {
            identity,
            external_version: ev,
            catalog: Arc::clone(&cat),
        });
    }
    Ok(cat)
}

impl<'store, E: SqlEngine> CellStore<'store, E> {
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
    pub fn object(
        &self,
        object_type: &str,
        id: &str,
    ) -> Result<Option<DisclosedObject>, DisclosureError> {
        self.authority.check(self.store, DisclosureRole::Read)?;
        Ok(self.store.conn.read_snapshot(|| {
            let reader = self.store.read();
            let Some(row) = reader.authoritative_object(MAIN_WORLD, object_type, id)? else {
                return Ok(None);
            };
            let cat = catalog(self.store, &reader)?;
            Ok(Projection {
                reader,
                catalog: cat,
                authority: self.authority,
                role: DisclosureRole::Read,
            }
            .row(row)?
            .map(DisclosedObject))
        })?)
    }

    pub fn may_count(
        &self,
        object_type: &str,
        id: &str,
        version: u64,
    ) -> Result<bool, DisclosureError> {
        self.authority.check(self.store, DisclosureRole::Read)?;
        Ok(self.store.conn.read_snapshot(|| {
            let reader = self.store.read();
            let Some(row) = reader.object(MAIN_WORLD, object_type, id)? else {
                return Ok(false);
            };
            if row.version != version {
                return Ok(false);
            }
            let cat = catalog(self.store, &reader)?;
            Ok(Projection {
                reader,
                catalog: cat,
                authority: self.authority,
                role: DisclosureRole::Read,
            }
            .row(row)?
            .is_some())
        })?)
    }

    pub fn list(
        &self,
        object_type: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<DisclosedRow>, DisclosureError> {
        self.select(
            DisclosureRole::Read,
            object_type,
            &BTreeMap::new(),
            after,
            limit,
        )
    }

    pub fn query(
        &self,
        object_type: &str,
        filter: &BTreeMap<String, RuntimeValue>,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<DisclosedRow>, DisclosureError> {
        self.select(DisclosureRole::Read, object_type, filter, after, limit)
    }

    pub fn export(
        &self,
        object_type: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<DisclosedExportBatch, DisclosureError> {
        Ok(DisclosedExportBatch {
            rows: self.select(
                DisclosureRole::Export,
                object_type,
                &BTreeMap::new(),
                after,
                limit,
            )?,
        })
    }

    pub fn mirror(
        &self,
        object_type: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<DisclosedExportBatch, DisclosureError> {
        Ok(DisclosedExportBatch {
            rows: self.select(
                DisclosureRole::Mirror,
                object_type,
                &BTreeMap::new(),
                after,
                limit,
            )?,
        })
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
            let cat = catalog(self.store, &reader)?;
            Projection {
                reader,
                catalog: cat,
                authority: self.authority,
                role,
            }
            .select(object_type, filter, after, limit)
        })?)
    }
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
        let (mut rows, mut cursor) = (Vec::new(), after.map(str::to_owned));
        while rows.len() < limit {
            let page =
                self.reader
                    .list_after(MAIN_WORLD, object_type, cursor.as_deref(), SCAN_PAGE)?;
            let Some(last) = page.last() else { break };
            cursor = Some(last.id.clone());
            let done = page.len() < SCAN_PAGE;
            let held = self
                .reader
                .observations_quarantined_batch(MAIN_WORLD, &page.iter().collect::<Vec<_>>())?;
            for (raw, quarantined) in page.into_iter().zip(held) {
                if quarantined {
                    continue;
                }
                if let Some(row) = self.row(raw)?
                    && filter
                        .iter()
                        .all(|(f, v)| row.fields.get(f).is_some_and(|vis| vis.value() == v))
                {
                    rows.push(row);
                    if rows.len() == limit {
                        return Ok(rows);
                    }
                }
            }
            if done {
                break;
            }
        }
        Ok(rows)
    }

    fn permits<'b>(&self, ids: impl IntoIterator<Item = &'b str>) -> bool {
        ids.into_iter()
            .try_fold(ClassificationLabel::default(), |acc, id| {
                (id != "norn.unknown-lineage")
                    .then(|| self.catalog.get(&MarkingId(id.to_owned())))
                    .flatten()
                    .map(|m| acc.join(&ClassificationLabel::from_marking(m)))
            })
            .is_some_and(|l| self.authority.permits_label(self.role, &l))
    }

    fn row(&self, rec: ObjectRecord) -> Result<Option<DisclosedRow>, CellError> {
        if !self.authority.permits_scope(self.role, &rec.scope) {
            return Ok(None);
        }
        let Some((markings, occ)) = self.reader.effective_and_occurrence_markings(
            MAIN_WORLD,
            &rec.object_type,
            &rec.id,
            None,
        )?
        else {
            return Ok(None);
        };
        if !self.permits(occ.iter().map(String::as_str)) {
            return Ok(None);
        }
        let visible =
            |f: &str| self.permits(markings.get(f).into_iter().flatten().map(String::as_str));
        if (rec.object_type == norn_kernel::ACTION_CALL_TYPE
            && !self.permits(markings.values().flatten().map(String::as_str)))
            || !self
                .reader
                .identity_properties(&rec.object_type)?
                .iter()
                .all(|f| visible(f))
        {
            return Ok(None);
        }
        let fields = rec
            .values
            .into_iter()
            .filter(|(f, _)| visible(f))
            .map(|(f, v)| (f, DisclosedField(v)))
            .collect();
        Ok(Some(DisclosedRow {
            object_type: rec.object_type,
            id: rec.id,
            fields,
        }))
    }
}
