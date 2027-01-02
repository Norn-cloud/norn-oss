use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use norn_checker::EffectiveProperty;
use norn_projections::{ObjectTable, PropertyColumn, ValueEncoding};

use crate::codec::{DecodeContext, ValueOwner, decode_stored_value};
use crate::engine::{SqlEngine, SqlRow, SqlValue, params};
use crate::export::{ColumnDefault, ColumnDefaults, TableDefaults};
use crate::migration::{AddedDefaults, column_default, migration_default, text_literal};
use crate::{CellError, Model};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddedFieldReason {
    NotStated,
    NotKnown,
    Unreadable,
    Absent,
    Changed,
    Differs,
}

impl AddedFieldReason {
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::NotStated => {
                "this export doesn't state the default the original has for it; a new backup of the original cell file does"
            }
            Self::NotKnown => {
                "the default the original had for it isn't known, because a later commit removes its type or can't be read"
            }
            Self::Unreadable => "the default the original has for it can't be read",
            Self::Absent => "the original doesn't have it with the type the definition needs",
            Self::Changed => {
                "the original's default for it doesn't mean the same as the definition's"
            }
            Self::Differs => "its restored default isn't the original's",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddedField {
    pub object_type: String,
    pub field: String,
    pub commit: Option<u64>,
    pub reason: AddedFieldReason,
}

impl std::fmt::Display for AddedField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "`{}.{}`", self.object_type, self.field)?;
        if let Some(commit) = self.commit {
            write!(f, ", added at commit {commit}")?;
        }
        write!(f, ": {}", self.reason.text())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddedFields {
    pub refused: Vec<AddedField>,
    pub not_compared: Vec<AddedField>,
}

impl AddedFields {
    pub(crate) fn include(&mut self, found: Self) {
        for (kept, more) in [
            (&mut self.refused, found.refused),
            (&mut self.not_compared, found.not_compared),
        ] {
            for added in more {
                let known = kept.iter().any(|field| {
                    (&field.object_type, &field.field, field.commit)
                        == (&added.object_type, &added.field, added.commit)
                });
                if !known {
                    kept.push(added);
                }
            }
        }
    }
}

pub(crate) fn listed(fields: &[AddedField]) -> String {
    fields
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

pub(crate) fn earlier_literal(
    property: &EffectiveProperty,
    encoding: ValueEncoding,
) -> Option<String> {
    use serde_json::Value;

    let quoted = |text: &str| format!("'{}'", text.replace('\'', "''"));
    match (property.default_value().ok()??, encoding) {
        (Value::String(text), ValueEncoding::Text | ValueEncoding::Json) => Some(quoted(&text)),
        (Value::Bool(flag), ValueEncoding::Integer | ValueEncoding::Boolean) => {
            Some(i64::from(flag).to_string())
        }
        (Value::Number(number), ValueEncoding::Integer) => Some(number.to_string()),
        (Value::Number(number), ValueEncoding::Text | ValueEncoding::Decimal) => {
            Some(quoted(&number.to_string()))
        }
        (
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_),
            _,
        ) => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TableDrop {
    pub(crate) commit: u64,
    pub(crate) table: String,
}

struct NamedTable<'a> {
    table: &'a str,
    owner: String,
    columns: &'a [PropertyColumn],
    derived: bool,
}

fn tables(model: &Model) -> Vec<NamedTable<'_>> {
    let schema = model.schema();
    let objects = schema.object_tables.iter().flat_map(|object| {
        let named = move |table, columns, derived| NamedTable {
            table,
            owner: object.object_type.as_str().to_owned(),
            columns,
            derived,
        };
        let keys = object.subtype_keys.iter();
        std::iter::once(named(
            object.table.as_str(),
            object.columns.as_slice(),
            false,
        ))
        .chain(keys.map(move |key| named(key.table.as_str(), key.columns.as_slice(), true)))
    });
    let links = schema.link_tables.iter().map(|link| NamedTable {
        table: &link.table,
        owner: format!("{}.{}", link.source.as_str(), link.link.as_str()),
        columns: &link.columns,
        derived: false,
    });
    objects.chain(links).collect()
}

pub(crate) fn table_names(model: &Model) -> BTreeSet<String> {
    tables(model)
        .into_iter()
        .map(|named| named.table.to_owned())
        .collect()
}

pub(crate) fn read_tables(
    engine: &impl SqlEngine,
    model: &Model,
) -> Result<BTreeMap<String, TableDefaults>, CellError> {
    let declared: BTreeMap<_, _> = tables(model)
        .into_iter()
        .map(|named| (named.table, named.columns))
        .collect();
    let mut found: BTreeMap<_, _> = declared
        .keys()
        .map(|table| ((*table).to_owned(), TableDefaults::new()))
        .collect();
    for row in engine.query(
        "SELECT t.name, c.name, c.type, c.dflt_value \
         FROM main.sqlite_schema AS t JOIN pragma_table_info(t.name, 'main') AS c \
         WHERE t.type = 'table'",
        params![],
    )? {
        let row = SqlRow(row);
        let (stored_table, stored_column): (String, String) = (row.get(0)?, row.get(1)?);
        let stored = ColumnDefault {
            sql_type: row.get(2)?,
            default: row.get(3)?,
        };
        let Some((table, columns)) = declared.get_key_value(stored_table.as_str()) else {
            continue;
        };
        let field = columns.iter().find_map(|column| {
            let name = column.column.as_deref()?;
            (name == stored_column).then_some((name, column.encoding))
        });
        if let Some((name, encoding)) = field {
            let numeric = matches!(encoding, ValueEncoding::Integer | ValueEncoding::Boolean);
            if !crate::marking_evidence::same_migrated_column(
                table,
                name,
                numeric,
                &stored_table,
                &stored_column,
                &stored.sql_type,
            ) {
                continue;
            }
        }
        if let Some(stated) = found.get_mut(*table) {
            stated.insert(stored_column, stored);
        }
    }
    Ok(found)
}

#[derive(Debug)]
pub(crate) struct ReplayedDefaults {
    originals: Option<ColumnDefaults>,
    drops: Vec<TableDrop>,
    first_installed: BTreeSet<String>,
    cut: u64,
    at: Cell<u64>,
    added: RefCell<BTreeMap<(String, String), u64>>,
    settled: RefCell<BTreeSet<(String, String)>>,
    found: RefCell<AddedFields>,
}

impl ReplayedDefaults {
    pub(crate) fn new(
        originals: Option<ColumnDefaults>,
        drops: Vec<TableDrop>,
        first_installed: BTreeSet<String>,
        cut: u64,
    ) -> Self {
        Self {
            originals,
            drops,
            first_installed,
            cut,
            at: Cell::new(0),
            added: RefCell::default(),
            settled: RefCell::default(),
            found: RefCell::default(),
        }
    }

    pub(crate) fn replaying(&self, commit: u64) {
        self.at.set(commit);
    }

    pub(crate) fn into_found(self) -> AddedFields {
        self.found.into_inner()
    }

    fn dropped(&self, table: &str, when: impl Fn(u64) -> bool) -> bool {
        self.drops
            .iter()
            .any(|drop| drop.table == table && when(drop.commit))
    }

    fn original(
        &self,
        table: &str,
        column: &PropertyColumn,
        name: &str,
    ) -> Result<(&ColumnDefault, SqlValue), AddedFieldReason> {
        let Some(originals) = &self.originals else {
            return Err(AddedFieldReason::NotStated);
        };
        if self.dropped(table, |commit| commit > self.cut) {
            return Err(AddedFieldReason::NotKnown);
        }
        let stored = match originals.tables.get(table) {
            Some(None) => return Err(AddedFieldReason::NotKnown),
            Some(Some(columns)) => columns.get(name),
            None => None,
        }
        .ok_or(AddedFieldReason::Absent)?;
        if stored.sql_type != column.encoding.sql_type() {
            return Err(AddedFieldReason::Unreadable);
        }
        column_default(column, stored.default.as_deref())
            .map(|value| (stored, value))
            .ok_or(AddedFieldReason::Unreadable)
    }

    fn as_original(
        &self,
        (target, column, property): (&ObjectTable, &PropertyColumn, &EffectiveProperty),
        candidate: &Model,
        name: &str,
        defined: Option<&str>,
    ) -> Result<Result<Option<String>, AddedFieldReason>, CellError> {
        let (stored, value) = match self.original(&target.table, column, name) {
            Ok(original) => original,
            Err(reason) => return Ok(Err(reason)),
        };
        if stored.default.as_deref() == defined {
            return Ok(Ok(defined.map(str::to_owned)));
        }
        let literal = match &value {
            SqlValue::Null => return Ok(Ok(None)),
            SqlValue::Integer(number) => Some(number.to_string()),
            SqlValue::Text(text) => text_literal(text),
            SqlValue::Real(_) | SqlValue::Blob(_) => None,
        };
        let context = DecodeContext {
            model: candidate,
            owner: ValueOwner::Object {
                object_type: target.object_type.as_str(),
            },
        };
        let (Some(literal), Ok(read)) = (
            literal,
            decode_stored_value(context, &target.table, column, &value),
        ) else {
            return Ok(Err(AddedFieldReason::Unreadable));
        };
        Ok(if migration_default(property)?.as_ref() == Some(&read) {
            Ok(Some(literal))
        } else {
            Err(AddedFieldReason::Changed)
        })
    }

    pub(crate) fn compare(&self, engine: &impl SqlEngine, model: &Model) -> Result<(), CellError> {
        let Some(originals) = &self.originals else {
            return Ok(());
        };
        let restored = read_tables(engine, model)?;
        let nothing = TableDefaults::new();
        for named in tables(model) {
            if named.derived || self.dropped(named.table, |commit| commit > self.cut) {
                continue;
            }
            let original = match originals.tables.get(named.table) {
                Some(None) => continue,
                Some(Some(columns)) => columns,
                None => &nothing,
            };
            let restored = restored.get(named.table).unwrap_or(&nothing);
            let names: BTreeSet<_> = original.keys().chain(restored.keys()).collect();
            for name in names {
                let field = named
                    .columns
                    .iter()
                    .find(|column| column.column.as_ref() == Some(name));
                let both = (original.get(name), restored.get(name));
                let reason = match both {
                    (Some(before), Some(after)) if before == after => continue,
                    (Some(_), None) if field.is_none() => continue,
                    (None, _) => AddedFieldReason::Absent,
                    (Some(_), _) => AddedFieldReason::Differs,
                };
                let first = self.before_any_record(named.table, name, both);
                self.differs(&named, name, field, (reason, first));
            }
        }
        Ok(())
    }

    fn before_any_record(
        &self,
        table: &str,
        name: &str,
        both: (Option<&ColumnDefault>, Option<&ColumnDefault>),
    ) -> bool {
        let (Some(before), Some(after)) = both else {
            return false;
        };
        let key = (table.to_owned(), name.to_owned());
        before.sql_type == after.sql_type
            && after.default.is_none()
            && self.first_installed.contains(table)
            && !self.dropped(table, |commit| commit <= self.cut)
            && !self.added.borrow().contains_key(&key)
    }

    fn differs(
        &self,
        named: &NamedTable<'_>,
        name: &str,
        field: Option<&PropertyColumn>,
        (reason, first): (AddedFieldReason, bool),
    ) {
        let key = (named.table.to_owned(), name.to_owned());
        if self.settled.borrow().contains(&key) {
            return;
        }
        let added = AddedField {
            object_type: named.owner.clone(),
            field: field
                .map_or(name, |column| column.property.as_str())
                .to_owned(),
            commit: first
                .then_some(1)
                .or_else(|| self.added.borrow().get(&key).copied()),
            reason,
        };
        let mut found = self.found.borrow_mut();
        if first {
            found.not_compared.push(added);
        } else {
            found.refused.push(added);
        }
    }
}

impl AddedDefaults for ReplayedDefaults {
    fn literal(
        &self,
        field: (&ObjectTable, &PropertyColumn, &EffectiveProperty),
        candidate: &Model,
        defined: Option<String>,
        has_rows: &dyn Fn() -> Result<bool, CellError>,
    ) -> Result<Option<String>, CellError> {
        let (target, column, property) = field;
        let Some(name) = column.column.as_deref() else {
            return Ok(defined);
        };
        let at = self.at.get();
        if self.dropped(&target.table, |commit| commit > at && commit <= self.cut) {
            return Ok(defined);
        }
        let key = (target.table.clone(), name.to_owned());
        self.added.borrow_mut().insert(key.clone(), at);
        if earlier_literal(property, column.encoding) == defined {
            return Ok(defined);
        }
        let reason = match self.as_original(field, candidate, name, defined.as_deref())? {
            Ok(literal) => return Ok(literal),
            Err(reason) => reason,
        };
        self.settled.borrow_mut().insert(key);
        let unsettled = AddedField {
            object_type: target.object_type.as_str().to_owned(),
            field: column.property.as_str().to_owned(),
            commit: Some(at),
            reason,
        };
        let mut found = self.found.borrow_mut();
        if has_rows()? {
            found.refused.push(unsettled);
        } else {
            found.not_compared.push(unsettled);
        }
        Ok(defined)
    }
}
