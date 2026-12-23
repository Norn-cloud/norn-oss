use std::collections::{BTreeMap, BTreeSet};

use norn_projections::PropertyColumn;
use norn_projections::sqlite_ddl::{
    OVERFLOW_COLUMN, PROPERTY_COLUMN_PREFIX, ValueEncoding, quote_identifier,
};

use super::table_rule_core::Change;
use super::{refused, sql_default_literal, table_has_rows};
use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::identity::subtype::{KeyRows, insert_prefix};
use crate::model::Model;

const LOOSENED: &str = "_norn_loosened";
const GUARD: &str = "IF NOT EXISTS ";
const ADDING: [&str; 4] = [
    "CREATE TABLE ",
    "CREATE INDEX ",
    "CREATE UNIQUE INDEX ",
    "INSERT ",
];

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

#[cfg(test)]
fn earlier_engine() -> bool {
    crate::test_door::installs_as_earlier_engine()
}

#[cfg(not(test))]
const fn earlier_engine() -> bool {
    false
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
        Step::Statement(sql) if ADDING.iter().any(|start| sql.starts_with(start)) => {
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

fn tell(tables: &[&str], what: &str) {
    if tables
        .iter()
        .all(|table| crate::migration::table_rule_core::is_definition_table(table.as_bytes()))
    {
        tracing::warn!(tables = %tables.join(", "), "{what}");
    }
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
    if earlier_engine() {
        return Ok(false);
    }
    Ok(stored_columns(engine, table)?
        .iter()
        .any(|held| held.name.eq_ignore_ascii_case(column)))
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

impl Declared<'_> {
    fn column(&self, name: &str) -> Option<&PropertyColumn> {
        self.columns
            .iter()
            .find(|column| column.column.as_deref() == Some(name))
    }

    fn leaves_over(&self, name: &str, known: &BTreeSet<&str>) -> bool {
        self.column(name).is_none() || !known.contains(name)
    }

    fn refuse_held(&self, name: &str) -> Result<(), CellError> {
        let named = self.columns.iter().find(|column| {
            column
                .column
                .as_deref()
                .is_some_and(|column| column.eq_ignore_ascii_case(name))
        });
        named.map_or(Ok(()), |column| {
            Err(refused(format!(
                "cannot add property `{}.{}`: stored rows still hold values of an earlier property with that name",
                self.owner,
                column.property.as_str()
            )))
        })
    }
}

impl<E: SqlEngine> Follower<'_, E> {
    fn drop_table(&mut self, table: &str, derived: bool, filled: bool) -> Result<(), CellError> {
        change(self.engine, table, &Step::DropTable { derived, filled })?;
        self.stored.indexes.retain(|_, index| index.table != table);
        Ok(())
    }

    fn drop_index(&mut self, table: &str, name: &str) -> Result<(), CellError> {
        change(self.engine, table, &Step::DropIndex(name))?;
        self.stored.indexes.remove(name);
        Ok(())
    }

    fn drop_indexes_over(&mut self, table: &str, column: &str) -> Result<(), CellError> {
        let quoted = quote_identifier(column);
        let over: Vec<_> = stored_schema(self.engine)?
            .indexes
            .into_iter()
            .filter(|(_, index)| {
                index.table == table
                    && index_columns(&index.sql)
                        .split(", ")
                        .any(|part| part.starts_with(&quoted))
            })
            .map(|(name, _)| name)
            .collect();
        for name in over {
            self.drop_index(table, &name)?;
        }
        Ok(())
    }

    fn follow_indexes(
        &mut self,
        table: &Declared<'_>,
        publishing: bool,
    ) -> Result<bool, CellError> {
        let mut changes = Vec::new();
        for (name, index) in &self.stored.indexes {
            if index.table != table.table {
                continue;
            }
            let held = is_unique(&index.sql);
            let Some(wanted) = table.indexes.iter().find(|i| names_index(i, name)) else {
                if publishing || held {
                    changes.push((name.clone(), None));
                }
                continue;
            };
            if stored_form(wanted) == index.sql {
                continue;
            }
            let repeated = is_unique(wanted)
                && match stored_rows(self.engine, &self.stored, table, wanted, None)? {
                    Some(source) => repeats(self.engine, &source, wanted)?,
                    None => false,
                };
            if repeated {
                if held {
                    let plain = wanted.replacen("CREATE UNIQUE ", "CREATE ", 1);
                    changes.push((name.clone(), Some(plain)));
                }
            } else if publishing || held || is_unique(wanted) {
                let next = (!publishing).then(|| (*wanted).to_owned());
                changes.push((name.clone(), next));
            }
        }
        for (name, next) in &changes {
            self.drop_index(table.table, name)?;
            if let Some(next) = next {
                change(self.engine, table.table, &Step::Statement(next))?;
            }
        }
        Ok(!changes.is_empty())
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
        before: Option<&BTreeSet<&str>>,
    ) -> Result<bool, CellError> {
        let mut changed = false;
        for column in stored_columns(self.engine, table.table)? {
            if !column.name.starts_with(PROPERTY_COLUMN_PREFIX) {
                continue;
            }
            let declared = table.column(&column.name);
            if before.is_some_and(|known| table.leaves_over(&column.name, known)) {
                let filled = holds_values(self.engine, table.table, &column)?;
                if !filled {
                    self.drop_column(table.table, &column.name, (filled, false))?;
                    changed = true;
                    continue;
                }
                table.refuse_held(&column.name)?;
            }
            if column.required && declared.is_none_or(|c| c.nullable) {
                self.loosen(table.table, &column)?;
                changed = true;
            }
        }
        Ok(changed)
    }

    fn follow(
        &mut self,
        table: &Declared<'_>,
        before: Option<&BTreeMap<&str, BTreeSet<&str>>>,
    ) -> Result<bool, CellError> {
        let Some(held) = self.stored.tables.get(table.table) else {
            return Ok(false);
        };
        let differs = *held != stored_form(table.create);
        let publishing = before.is_some();
        let known = before.map(|tables| tables.get(table.table));
        let rebuilt = table.derived && known.is_some_and(|known| differs || known.is_none());
        let filled = (rebuilt || differs) && table_has_rows(self.engine, table.table)?;
        if rebuilt || (differs && !filled) {
            self.drop_table(table.table, table.derived, filled)?;
            change(self.engine, table.table, &Step::Statement(table.create))?;
            return Ok(true);
        }
        let loosened = self.follow_indexes(table, publishing)?;
        let none = BTreeSet::new();
        let before = known.map(|known| known.unwrap_or(&none));
        Ok((differs && self.follow_columns(table, before)?) || loosened)
    }
}

pub(crate) fn tell_unrepaired<E: SqlEngine>(engine: &E, model: &Model, error: &CellError) {
    let stored = stored_schema(engine).unwrap_or_default();
    let differing: Vec<_> = declared_tables(model)
        .into_iter()
        .filter(|table| stored.tables.get(table.table) != Some(&stored_form(table.create)))
        .map(|table| table.table)
        .collect();
    tell(
        &differing,
        &format!(
            "table rules differ from the installed definitions until the next publish: {error}"
        ),
    );
}

pub(crate) fn repair<E: SqlEngine>(engine: &E, model: &Model) -> Result<(), CellError> {
    follow_definitions(engine, None, model)?;
    add_link_columns(engine, model)?;
    let schema = model.schema();
    for (table, statements) in schema
        .object_tables
        .iter()
        .map(|t| (&t.table, &t.statements))
        .chain(schema.link_tables.iter().map(|t| (&t.table, &t.statements)))
    {
        for statement in statements {
            change(engine, table, &Step::Statement(statement))?;
        }
    }
    Ok(())
}

fn known_columns(previous: &Model) -> BTreeMap<&str, BTreeSet<&str>> {
    declared_tables(previous)
        .into_iter()
        .map(|table| {
            let columns = table.columns.iter();
            (
                table.table,
                columns
                    .filter_map(|column| column.column.as_deref())
                    .collect(),
            )
        })
        .collect()
}

pub(crate) fn refuse_held_values<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<(), CellError> {
    if earlier_engine() {
        return Ok(());
    }
    let (before, none) = (known_columns(previous), BTreeSet::new());
    for table in declared_tables(candidate) {
        if table.derived {
            continue;
        }
        let known = before.get(table.table).unwrap_or(&none);
        for column in stored_columns(engine, table.table)? {
            if column.name.starts_with(PROPERTY_COLUMN_PREFIX)
                && table.leaves_over(&column.name, known)
                && holds_values(engine, table.table, &column)?
            {
                table.refuse_held(&column.name)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn follow_definitions<E: SqlEngine>(
    engine: &E,
    previous: Option<&Model>,
    model: &Model,
) -> Result<(), CellError> {
    if earlier_engine() {
        return Ok(());
    }
    let declared = declared_tables(model);
    let before = previous.map(known_columns);
    let mut changed = Vec::new();
    let mut follower = Follower {
        engine,
        stored: stored_schema(engine)?,
    };
    if let Some(previous) = previous {
        let wanted: BTreeSet<_> = declared.iter().map(|table| table.table).collect();
        for table in declared_tables(previous) {
            if table.derived
                && !wanted.contains(table.table)
                && follower.stored.tables.contains_key(table.table)
            {
                let filled = table_has_rows(engine, table.table)?;
                follower.drop_table(table.table, table.derived, filled)?;
                changed.push(table.table);
            }
        }
    }
    for table in &declared {
        if follower.follow(table, before.as_ref())? {
            changed.push(table.table);
        }
    }
    if previous.is_none() && !changed.is_empty() {
        tell(
            &changed,
            "table rules brought in line with the installed definitions",
        );
    }
    Ok(())
}

pub(crate) fn refuse_repeats<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<(), CellError> {
    if earlier_engine() {
        return Ok(());
    }
    let (stored, before) = (stored_schema(engine)?, known_columns(previous));
    for table in declared_tables(candidate) {
        let carried = !table.derived || before.contains_key(table.table);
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
                stored_rows(engine, &stored, &table, unique, Some(candidate))?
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
    candidate: Option<&Model>,
) -> Result<Option<String>, CellError> {
    if !stored.tables.contains_key(table.table) {
        return Ok(None);
    }
    let held = stored_columns(engine, table.table)?;
    let mut added = Vec::new();
    for name in index_columns(unique).split(", ") {
        if held
            .iter()
            .any(|column| quote_identifier(&column.name) == name)
        {
            continue;
        }
        let column = table
            .columns
            .iter()
            .find(|c| c.column.as_deref().map(quote_identifier).as_deref() == Some(name));
        let (Some(column), Some(candidate)) = (column, candidate) else {
            return Ok(None);
        };
        let object = candidate.query_contract(table.owner)?;
        let property = object.properties.iter().find(|p| p.id == column.property);
        let Some(default) = property
            .map(|property| sql_default_literal(property, column))
            .transpose()?
            .flatten()
        else {
            return Ok(None);
        };
        added.push(format!("{default} AS {name}"));
    }
    let quoted = quote_identifier(table.table);
    Ok(Some(if added.is_empty() {
        quoted
    } else {
        format!("(SELECT *, {} FROM {quoted})", added.join(", "))
    }))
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

pub(crate) fn add_link_columns<E: SqlEngine>(engine: &E, model: &Model) -> Result<(), CellError> {
    if earlier_engine() {
        return Ok(());
    }
    for link in &model.schema().link_tables {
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
    if earlier_engine() {
        return Ok(());
    }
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
    if earlier_engine() {
        return Ok(());
    }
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
            if keep_first {
                let missing = format!(
                    "SELECT 1 WHERE (SELECT count(*) FROM ({})) > (SELECT count(*) FROM {})",
                    rows.physical_key(key)?,
                    quote_identifier(&key.table)
                );
                if finds(engine, &missing)? {
                    tell(
                        &[&key.table],
                        "stored rows repeat a value of a unique rule; the first of each is kept",
                    );
                }
            }
        }
    }
    Ok(())
}
