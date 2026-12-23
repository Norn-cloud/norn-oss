use std::collections::{BTreeMap, BTreeSet};

use norn_projections::PropertyColumn;
use norn_projections::sqlite_ddl::{
    OVERFLOW_COLUMN, PROPERTY_COLUMN_PREFIX, ValueEncoding, quote_identifier,
};

use super::table_rule_core::Change;
use super::{refused, table_has_rows};
use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::identity::subtype::{KeyRows, insert_prefix};
use crate::model::Model;

const LOOSENED: &str = "_norn_loosened";
const GUARD: &str = "IF NOT EXISTS ";

struct Declared<'a> {
    owner: &'a str,
    table: &'a str,
    create: &'a str,
    columns: &'a [PropertyColumn],
    indexes: Vec<&'a str>,
    derived: bool,
}

struct Stored {
    table: String,
    sql: String,
}

#[derive(Default)]
struct StoredSchema {
    tables: BTreeMap<String, String>,
    indexes: BTreeMap<String, Stored>,
}

struct StoredColumn {
    name: String,
    sql_type: String,
    required: bool,
    default: Option<String>,
}

pub(crate) fn repeated_value(error: CellError) -> CellError {
    match error.unique_key_conflict() {
        CellError::UniqueConflict => {
            refused("cannot apply a unique rule while stored rows repeat a value")
        }
        other => other,
    }
}

fn stored_form(statement: &str) -> String {
    statement.replacen(GUARD, "", 1)
}

fn is_unique(statement: &str) -> bool {
    statement.starts_with("CREATE UNIQUE ")
}

fn names_index(statement: &str, index: &str) -> bool {
    statement.contains(&format!("INDEX {GUARD}{} ON ", quote_identifier(index)))
}

fn index_columns(statement: &str) -> &str {
    statement
        .rsplit_once(" (")
        .and_then(|(_, columns)| columns.strip_suffix(')'))
        .unwrap_or_default()
}

fn declared_table<'a>(
    (owner, table): (&'a str, &'a str),
    columns: &'a [PropertyColumn],
    statements: &'a [String],
    derived: bool,
) -> Option<Declared<'a>> {
    let quoted = quote_identifier(table);
    let create = format!("CREATE TABLE {GUARD}{quoted} (");
    let on = format!(" ON {quoted} (");
    Some(Declared {
        owner,
        table,
        create: statements.iter().find(|s| s.starts_with(&create))?,
        columns,
        indexes: statements
            .iter()
            .filter(|s| !s.starts_with("CREATE TABLE ") && s.contains(&on))
            .map(String::as_str)
            .collect(),
        derived,
    })
}

fn declared_tables(model: &Model) -> Vec<Declared<'_>> {
    let schema = model.schema();
    let mut declared = Vec::new();
    for t in &schema.object_tables {
        let owner = t.object_type.as_str();
        let own = (owner, t.table.as_str());
        declared.extend(declared_table(own, &t.columns, &t.statements, false));
        for key in &t.subtype_keys {
            let own = (owner, key.table.as_str());
            declared.extend(declared_table(own, &key.columns, &t.statements, true));
        }
    }
    for t in &schema.link_tables {
        let own = (t.source.as_str(), t.table.as_str());
        declared.extend(declared_table(own, &t.columns, &t.statements, false));
    }
    declared
}

enum Step<'a> {
    Statement(&'a str),
    DropTable {
        derived: bool,
        filled: bool,
    },
    DropIndex(&'a str),
    DropColumn {
        name: &'a str,
        filled: bool,
        copied: bool,
    },
    AddColumn(&'a str, &'a str),
    CopyColumn {
        from: &'a str,
        to: &'a str,
    },
    RenameColumn {
        from: &'a str,
        to: &'a str,
    },
}

fn change<E: SqlEngine>(engine: &E, table: &str, step: &Step<'_>) -> Result<(), CellError> {
    let quoted = quote_identifier(table);
    let (change, sql) = match *step {
        Step::Statement(sql) if sql.starts_with("CREATE TABLE ") || sql.starts_with("INSERT ") => {
            (Change::Add, sql.to_owned())
        }
        Step::Statement(_) => {
            return Err(CellError::Engine(
                "a table statement neither creates nor fills".to_owned(),
            ));
        }
        Step::DropTable { derived, filled } => (
            Change::RemoveTable { derived, filled },
            format!("DROP TABLE {quoted}"),
        ),
        Step::DropIndex(name) => (
            Change::RemoveIndex,
            format!("DROP INDEX {}", quote_identifier(name)),
        ),
        Step::DropColumn {
            name,
            filled,
            copied,
        } => (
            Change::RemoveColumn { filled, copied },
            format!(
                "ALTER TABLE {quoted} DROP COLUMN {}",
                quote_identifier(name)
            ),
        ),
        Step::AddColumn(name, sql_type) => (
            Change::Add,
            format!(
                "ALTER TABLE {quoted} ADD COLUMN {} {sql_type}",
                quote_identifier(name)
            ),
        ),
        Step::CopyColumn { from, to } => (
            Change::Add,
            format!(
                "UPDATE {quoted} SET {} = {}",
                quote_identifier(to),
                quote_identifier(from)
            ),
        ),
        Step::RenameColumn { from, to } => (
            Change::Add,
            format!(
                "ALTER TABLE {quoted} RENAME COLUMN {} TO {}",
                quote_identifier(from),
                quote_identifier(to)
            ),
        ),
    };
    if !crate::migration::table_rule_core::is_definition_table(table.as_bytes())
        || !crate::migration::table_rule_core::keeps_recorded_values(change)
    {
        return Err(refused(format!(
            "cannot change table `{table}`: recorded values would be lost"
        )));
    }
    engine.execute_batch(&sql)
}

fn finds<E: SqlEngine>(engine: &E, probe: &str) -> Result<bool, CellError> {
    let found = engine.query_optional(probe, params![], |row| row.get::<i64>(0))?;
    crate::migration::table_rule_core::probe_answer(found)
        .ok_or_else(|| CellError::Engine("a stored rows probe gave an unknown answer".to_owned()))
}

fn stored_schema<E: SqlEngine>(engine: &E) -> Result<StoredSchema, CellError> {
    let mut stored = StoredSchema::default();
    for values in engine.query(
        "SELECT type, name, tbl_name, sql FROM main.sqlite_schema \
         WHERE sql IS NOT NULL AND (tbl_name GLOB 'o:*' OR tbl_name GLOB 'l:*')",
        params![],
    )? {
        let row = SqlRow(values);
        let (kind, name, table, sql) = (
            row.get::<String>(0)?,
            row.get::<String>(1)?,
            row.get::<String>(2)?,
            row.get::<String>(3)?,
        );
        if !crate::migration::table_rule_core::is_definition_table(table.as_bytes()) {
            continue;
        }
        match kind.as_str() {
            "table" => {
                stored.tables.insert(name, sql);
            }
            "index" => {
                stored.indexes.insert(name, Stored { table, sql });
            }
            _ => {}
        }
    }
    Ok(stored)
}

fn stored_columns<E: SqlEngine>(engine: &E, table: &str) -> Result<Vec<StoredColumn>, CellError> {
    if !crate::migration::table_rule_core::is_definition_table(table.as_bytes()) {
        return Err(CellError::Engine(format!(
            "`{table}` is not a table of the definitions"
        )));
    }
    engine
        .query(
            "SELECT c.name, c.type, c.\"notnull\", c.dflt_value \
             FROM main.sqlite_schema AS t JOIN pragma_table_info(t.name, 'main') AS c \
             WHERE t.type = 'table' AND t.name = ?1",
            params![table],
        )?
        .into_iter()
        .map(|values| {
            let row = SqlRow(values);
            Ok(StoredColumn {
                name: row.get(0)?,
                sql_type: row.get(1)?,
                required: row.get::<i64>(2)? != 0,
                default: row.get(3)?,
            })
        })
        .collect()
}

pub(crate) fn has_column<E: SqlEngine>(
    engine: &E,
    table: &str,
    column: &str,
) -> Result<bool, CellError> {
    Ok(stored_columns(engine, table)?
        .iter()
        .any(|held| held.name == column))
}

fn holds_values<E: SqlEngine>(
    engine: &E,
    table: &str,
    column: &StoredColumn,
) -> Result<bool, CellError> {
    let name = quote_identifier(&column.name);
    let beyond_default = column
        .default
        .as_ref()
        .map_or_else(String::new, |value| format!(" AND {name} IS NOT {value}"));
    let sql = format!(
        "SELECT 1 FROM {} WHERE {name} IS NOT NULL{beyond_default} LIMIT 1",
        quote_identifier(table)
    );
    finds(engine, &sql)
}

fn repeats<E: SqlEngine>(engine: &E, source: &str, unique: &str) -> Result<bool, CellError> {
    let columns = index_columns(unique);
    let filled: Vec<_> = columns
        .split(", ")
        .map(|column| format!("{column} IS NOT NULL"))
        .collect();
    let sql = format!(
        "SELECT 1 FROM {source} WHERE {} GROUP BY {columns} HAVING count(*) > 1 LIMIT 1",
        filled.join(" AND ")
    );
    finds(engine, &sql)
}

struct Follower<'a, E> {
    engine: &'a E,
    stored: StoredSchema,
}

impl<E: SqlEngine> Follower<'_, E> {
    fn drop_table(&mut self, table: &str, derived: bool, filled: bool) -> Result<(), CellError> {
        change(self.engine, table, &Step::DropTable { derived, filled })?;
        self.stored.indexes.retain(|_, index| index.table != table);
        Ok(())
    }

    fn drop_indexes(
        &mut self,
        table: &str,
        obsolete: impl Fn(&str, &str) -> Result<bool, CellError>,
    ) -> Result<(), CellError> {
        let mut dropped = Vec::new();
        for (name, index) in &self.stored.indexes {
            if index.table == table && obsolete(name, &index.sql)? {
                change(self.engine, table, &Step::DropIndex(name))?;
                dropped.push(name.clone());
            }
        }
        self.stored
            .indexes
            .retain(|name, _| !dropped.contains(name));
        Ok(())
    }

    fn drop_indexes_over(&mut self, table: &str, column: &str) -> Result<(), CellError> {
        let quoted = quote_identifier(column);
        self.drop_indexes(table, |_, sql| {
            Ok(index_columns(sql)
                .split(", ")
                .any(|part| part.starts_with(&quoted)))
        })
    }

    fn drop_column(
        &mut self,
        table: &str,
        name: &str,
        (filled, copied): (bool, bool),
    ) -> Result<(), CellError> {
        self.drop_indexes_over(table, name)?;
        let step = Step::DropColumn {
            name,
            filled,
            copied,
        };
        change(self.engine, table, &step)
    }

    fn loosen(&mut self, table: &str, column: &StoredColumn) -> Result<(), CellError> {
        let name = column.name.as_str();
        change(
            self.engine,
            table,
            &Step::AddColumn(LOOSENED, &column.sql_type),
        )?;
        let copy = Step::CopyColumn {
            from: name,
            to: LOOSENED,
        };
        change(self.engine, table, &copy)?;
        let differs = format!(
            "SELECT 1 FROM {} WHERE {} IS NOT {} LIMIT 1",
            quote_identifier(table),
            quote_identifier(LOOSENED),
            quote_identifier(name)
        );
        let copied = !finds(self.engine, &differs)?;
        self.drop_column(table, name, (true, copied))?;
        let rename = Step::RenameColumn {
            from: LOOSENED,
            to: name,
        };
        change(self.engine, table, &rename)
    }

    fn follow_columns(
        &mut self,
        table: &Declared<'_>,
        known: &BTreeSet<&str>,
    ) -> Result<(), CellError> {
        for column in stored_columns(self.engine, table.table)? {
            if !column.name.starts_with(PROPERTY_COLUMN_PREFIX) {
                continue;
            }
            let declared = table
                .columns
                .iter()
                .find(|c| c.column.as_deref() == Some(column.name.as_str()));
            if declared.is_none() || !known.contains(column.name.as_str()) {
                let filled = holds_values(self.engine, table.table, &column)?;
                if !filled {
                    self.drop_column(table.table, &column.name, (filled, false))?;
                    continue;
                }
                if let Some(declared) = declared {
                    return Err(refused(format!(
                        "cannot add property `{}.{}`: stored rows still hold values of an earlier property with that name",
                        table.owner,
                        declared.property.as_str()
                    )));
                }
            }
            if column.required && declared.is_none_or(|c| c.nullable) {
                self.loosen(table.table, &column)?;
            }
        }
        Ok(())
    }

    fn follow(&mut self, table: &Declared<'_>, known: &BTreeSet<&str>) -> Result<(), CellError> {
        let Some(held) = self.stored.tables.get(table.table) else {
            return Ok(());
        };
        let differs = *held != stored_form(table.create);
        if differs {
            let filled = table_has_rows(self.engine, table.table)?;
            if table.derived || !filled {
                self.drop_table(table.table, table.derived, filled)?;
                return change(self.engine, table.table, &Step::Statement(table.create));
            }
        }
        let engine = self.engine;
        let quoted = quote_identifier(table.table);
        self.drop_indexes(table.table, |name, sql| {
            let wanted = table.indexes.iter().find(|index| names_index(index, name));
            Ok(match wanted {
                Some(wanted) if stored_form(wanted) == sql => false,
                Some(wanted) if is_unique(sql) && !is_unique(wanted) => true,
                Some(wanted) => !(is_unique(wanted) && repeats(engine, &quoted, wanted)?),
                None => true,
            })
        })?;
        let added = table
            .columns
            .iter()
            .filter_map(|column| column.column.as_deref())
            .any(|column| !known.contains(column));
        if differs || added {
            self.follow_columns(table, known)?;
        }
        Ok(())
    }
}

pub(crate) fn follow_definitions<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    model: &Model,
) -> Result<(), CellError> {
    let declared = declared_tables(model);
    let wanted: BTreeSet<_> = declared.iter().map(|table| table.table).collect();
    let mut known = BTreeMap::new();
    let mut follower = Follower {
        engine,
        stored: stored_schema(engine)?,
    };
    for table in declared_tables(previous) {
        if table.derived
            && !wanted.contains(table.table)
            && follower.stored.tables.contains_key(table.table)
        {
            let filled = table_has_rows(engine, table.table)?;
            follower.drop_table(table.table, table.derived, filled)?;
        }
        let columns: BTreeSet<_> = table
            .columns
            .iter()
            .filter_map(|column| column.column.as_deref())
            .collect();
        known.insert(table.table, columns);
    }
    let unknown = BTreeSet::new();
    for table in &declared {
        if table.derived
            && !known.contains_key(table.table)
            && follower.stored.tables.remove(table.table).is_some()
        {
            let filled = table_has_rows(engine, table.table)?;
            follower.drop_table(table.table, table.derived, filled)?;
        }
        follower.follow(table, known.get(table.table).unwrap_or(&unknown))?;
    }
    Ok(())
}

pub(crate) fn refuse_repeats<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<(), CellError> {
    let stored = stored_schema(engine)?;
    let known: BTreeSet<_> = declared_tables(previous)
        .into_iter()
        .map(|table| table.table)
        .collect();
    for table in declared_tables(candidate) {
        let carried = !table.derived || known.contains(table.table);
        for unique in table.indexes.iter().filter(|index| is_unique(index)) {
            let kept = carried
                && stored
                    .indexes
                    .values()
                    .any(|index| index.table == table.table && index.sql == stored_form(unique));
            if kept {
                continue;
            }
            let source = if table.derived {
                derived_rows(previous, candidate, &table)?
            } else {
                stored_rows(engine, &stored, &table, unique)?
            };
            if let Some(source) = source
                && repeats(engine, &source, unique)?
            {
                let members: Vec<_> = index_columns(unique)
                    .split(", ")
                    .filter_map(|column| {
                        table.columns.iter().find(|c| {
                            c.column.as_deref().map(quote_identifier).as_deref() == Some(column)
                        })
                    })
                    .map(|column| column.property.as_str())
                    .collect();
                let what = if members.is_empty() {
                    "a link end".to_owned()
                } else {
                    format!("`{}`", members.join(", "))
                };
                return Err(refused(format!(
                    "cannot make {what} unique for `{}` while stored rows repeat a value",
                    table.owner
                )));
            }
        }
    }
    Ok(())
}

fn stored_rows<E: SqlEngine>(
    engine: &E,
    stored: &StoredSchema,
    table: &Declared<'_>,
    unique: &str,
) -> Result<Option<String>, CellError> {
    if !stored.tables.contains_key(table.table) {
        return Ok(None);
    }
    let held: BTreeSet<_> = stored_columns(engine, table.table)?
        .iter()
        .map(|column| quote_identifier(&column.name))
        .collect();
    Ok(index_columns(unique)
        .split(", ")
        .all(|column| held.contains(column))
        .then(|| quote_identifier(table.table)))
}

fn derived_rows(
    previous: &Model,
    candidate: &Model,
    table: &Declared<'_>,
) -> Result<Option<String>, CellError> {
    let (Some(owner), Some(key)) = (
        previous.schema().object_table(table.owner),
        candidate
            .schema()
            .object_table(table.owner)
            .and_then(|t| t.subtype_keys.iter().find(|key| key.table == table.table)),
    ) else {
        return Ok(None);
    };
    let rows = KeyRows::new(previous, owner, true)?;
    if key
        .columns
        .iter()
        .any(|column| rows.property(&column.property).is_none())
    {
        return Ok(None);
    }
    Ok(Some(format!("({})", rows.physical_key(key)?)))
}

pub(crate) fn add_link_columns<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<(), CellError> {
    for link in &candidate.schema().link_tables {
        let Some(before) = previous
            .schema()
            .link_table(link.source.as_str(), link.link.as_str())
        else {
            continue;
        };
        if before.columns == link.columns && before.has_overflow == link.has_overflow {
            continue;
        }
        let overflow = link
            .has_overflow
            .then_some((OVERFLOW_COLUMN, ValueEncoding::Text));
        let columns = link
            .columns
            .iter()
            .filter_map(|column| Some((column.column.as_deref()?, column.encoding)));
        for (column, encoding) in columns.chain(overflow) {
            if !has_column(engine, &link.table, column)? {
                let step = Step::AddColumn(column, encoding.sql_type());
                change(engine, &link.table, &step)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn refuse_link_columns<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<(), CellError> {
    for before in &previous.schema().link_tables {
        let name = format!("{}.{}", before.source.as_str(), before.link.as_str());
        let Some(after) = candidate
            .schema()
            .link_table(before.source.as_str(), before.link.as_str())
        else {
            continue;
        };
        if before.columns == after.columns || !table_has_rows(engine, &before.table)? {
            continue;
        }
        for column in &before.columns {
            let property = column.property.as_str();
            let Some(next) = after.columns.iter().find(|c| c.property == column.property) else {
                return Err(refused(format!(
                    "cannot remove property `{name}.{property}` while edges exist"
                )));
            };
            if next.encoding != column.encoding || next.column != column.column {
                return Err(refused(format!(
                    "cannot change the stored form of `{name}.{property}` while edges exist"
                )));
            }
            if column.nullable
                && !next.nullable
                && let Some(stored) = &column.column
                && finds(
                    engine,
                    &format!(
                        "SELECT 1 FROM {} WHERE {} IS NULL LIMIT 1",
                        quote_identifier(&before.table),
                        quote_identifier(stored)
                    ),
                )?
            {
                return Err(refused(format!(
                    "cannot require property `{name}.{property}` while stored edges lack a value"
                )));
            }
        }
        if let Some(added) = after.columns.iter().find(|next| {
            !next.nullable && before.columns.iter().all(|c| c.property != next.property)
        }) {
            return Err(refused(format!(
                "cannot require property `{name}.{}` while stored edges lack a value",
                added.property.as_str()
            )));
        }
    }
    Ok(())
}

pub(crate) fn fill_derived_keys<E: SqlEngine>(
    engine: &E,
    candidate: &Model,
    keep_first: bool,
) -> Result<(), CellError> {
    for owner in &candidate.schema().object_tables {
        if owner.subtype_keys.is_empty() || !table_has_rows(engine, &owner.table)? {
            continue;
        }
        let rows = KeyRows::new(candidate, owner, true)?;
        for key in &owner.subtype_keys {
            if table_has_rows(engine, &key.table)? {
                continue;
            }
            let mut insert = insert_prefix(key);
            if keep_first {
                insert = insert.replacen("INSERT ", "INSERT OR IGNORE ", 1);
            }
            let filled = format!("{insert} {}", rows.physical_key(key)?);
            change(engine, &key.table, &Step::Statement(&filled)).map_err(repeated_value)?;
        }
    }
    Ok(())
}
