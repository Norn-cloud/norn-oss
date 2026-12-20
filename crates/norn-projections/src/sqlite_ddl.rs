use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::fmt::{self, Write as _};

use norn_ir::{
    KeyName, KeySpec, LinkCardinality, LinkId, Multiplicity, ObjectTypeDef, ObjectTypeName,
    Property, PropertyId, PropertyKind, PropertyType, PropertyTypeDef, PropertyTypeName,
};

pub const ADMITTED_SQLITE_SUBSET: &str = "CREATE TABLE IF NOT EXISTS (TEXT/INTEGER, NOT NULL, \
composite PRIMARY KEY, FOREIGN KEY ON DELETE CASCADE); CREATE [UNIQUE] INDEX IF NOT EXISTS; \
quoted identifiers; <=100 columns per table; <=100 KB per statement";

pub use norn_ir::MAX_SQLITE_COLUMNS_PER_TABLE as MAX_COLUMNS_PER_TABLE;

pub const MAX_STATEMENT_BYTES: usize = 100_000;

pub const MAX_CHAIN_DEPTH: usize = 32;

pub const WORLD_COLUMN: &str = "_world";
pub const ID_COLUMN: &str = "_id";
pub const TYPE_COLUMN: &str = "_type";
pub const SCOPE_COLUMN: &str = "_scope";
pub const VERSION_COLUMN: &str = "_version";
pub const OVERFLOW_COLUMN: &str = "_overflow";
pub const SOURCE_COLUMN: &str = "_source";
pub const TARGET_COLUMN: &str = "_target";
pub const PROPERTY_COLUMN_PREFIX: &str = "p:";

#[derive(Debug, Clone, Copy)]
pub struct SqliteDdlInput<'a> {
    pub object_types: &'a [ObjectTypeDef],
    pub property_types: &'a [PropertyTypeDef],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ValueEncoding {
    Text,
    Decimal,
    Integer,
    Boolean,
    Json,
}

impl ValueEncoding {
    #[must_use]
    pub const fn of_kind(kind: PropertyKind) -> Option<Self> {
        match kind {
            PropertyKind::Text
            | PropertyKind::Enum
            | PropertyKind::Date
            | PropertyKind::Timestamp
            | PropertyKind::Duration => Some(Self::Text),
            PropertyKind::Decimal => Some(Self::Decimal),
            PropertyKind::Integer => Some(Self::Integer),
            PropertyKind::Boolean => Some(Self::Boolean),
            PropertyKind::Record | PropertyKind::JsonExt => Some(Self::Json),
            PropertyKind::Ref | PropertyKind::DecimalBinding => None,
        }
    }

    #[must_use]
    pub const fn sql_type(self) -> &'static str {
        match self {
            Self::Integer | Self::Boolean => "INTEGER",
            Self::Text | Self::Decimal | Self::Json => "TEXT",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyColumn {
    pub property: PropertyId,
    pub column: Option<String>,
    pub kind: PropertyKind,
    pub encoding: ValueEncoding,
    pub nullable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectTable {
    pub object_type: ObjectTypeName,
    pub table: String,
    pub parent: Option<ObjectTypeName>,
    pub columns: Vec<PropertyColumn>,
    pub has_overflow: bool,
    pub subtype_keys: Vec<SubtypeKeyTable>,
    pub statements: Vec<String>,
}

impl ObjectTable {
    #[must_use]
    pub const fn is_root(&self) -> bool {
        self.parent.is_none()
    }

    #[must_use]
    pub fn identity_storage(&self, key: &KeyName) -> (&str, &[PropertyColumn], String) {
        match self
            .subtype_keys
            .iter()
            .find(|projection| projection.key == *key)
        {
            Some(projection) => (
                &projection.table,
                &projection.columns,
                subtype_index_name(&projection.table),
            ),
            None => (
                &self.table,
                &self.columns,
                key_storage_name(&self.table, key),
            ),
        }
    }
}

fn key_storage_name(table: &str, key: &KeyName) -> String {
    format!("{table}/key:{}", key.as_str())
}

fn subtype_index_name(table: &str) -> String {
    format!("{table}/uniq")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtypeKeyTable {
    pub key: KeyName,
    pub table: String,
    pub columns: Vec<PropertyColumn>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkTable {
    pub source: ObjectTypeName,
    pub link: LinkId,
    pub target: ObjectTypeName,
    pub cardinality: LinkCardinality,
    pub table: String,
    pub columns: Vec<PropertyColumn>,
    pub has_overflow: bool,
    pub statements: Vec<String>,
}

#[derive(Debug, Clone, Eq, Default)]
pub struct SqliteSchema {
    pub object_tables: Vec<ObjectTable>,
    pub link_tables: Vec<LinkTable>,
    object_table_index: BTreeMap<String, usize>,
    link_table_index: BTreeMap<(String, String), usize>,
}

impl PartialEq for SqliteSchema {
    fn eq(&self, other: &Self) -> bool {
        self.object_tables == other.object_tables && self.link_tables == other.link_tables
    }
}

impl SqliteSchema {
    #[must_use = "the statements are the schema"]
    pub fn statements(&self) -> impl Iterator<Item = &str> {
        self.object_tables
            .iter()
            .flat_map(|table| table.statements.iter())
            .chain(
                self.link_tables
                    .iter()
                    .flat_map(|table| table.statements.iter()),
            )
            .map(String::as_str)
    }

    #[must_use]
    pub fn to_sql(&self) -> String {
        let mut out = String::new();
        for statement in self.statements() {
            out.push_str(statement);
            out.push_str(";\n");
        }
        out
    }

    #[must_use]
    pub fn object_table(&self, object_type: &str) -> Option<&ObjectTable> {
        if let Some(&idx) = self.object_table_index.get(object_type)
            && let Some(table) = self.object_tables.get(idx)
            && table.object_type.as_str() == object_type
        {
            return Some(table);
        }
        self.object_tables
            .iter()
            .find(|table| table.object_type.as_str() == object_type)
    }

    #[must_use]
    pub fn link_table(&self, source: &str, link: &str) -> Option<&LinkTable> {
        if let Some(&idx) = self
            .link_table_index
            .get(&(source.to_owned(), link.to_owned()))
            && let Some(table) = self.link_tables.get(idx)
            && table.source.as_str() == source
            && table.link.as_str() == link
        {
            return Some(table);
        }
        self.link_tables
            .iter()
            .find(|table| table.source.as_str() == source && table.link.as_str() == link)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqliteDdlError {
    DuplicateObjectType(String),
    DuplicatePropertyType(String),
    UnknownSupertype {
        object_type: String,
        supertype: String,
    },
    SupertypeChain(String),
    UnresolvedPropertyType {
        owner: String,
        property: String,
        name: String,
    },
    PropertyTypeChain(String),
    KeyNotLocal {
        object_type: String,
        key: String,
        property: String,
    },
    TooManyColumns(String),
    StatementTooLarge(String),
    NameCollision {
        first: String,
        second: String,
    },
}

impl fmt::Display for SqliteDdlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateObjectType(name) => write!(f, "object type `{name}` is declared twice"),
            Self::DuplicatePropertyType(name) => {
                write!(f, "property type `{name}` is declared twice")
            }
            Self::UnknownSupertype {
                object_type,
                supertype,
            } => write!(
                f,
                "object type `{object_type}` extends `{supertype}`, which is not in the input"
            ),
            Self::SupertypeChain(name) => {
                write!(f, "supertype chain of `{name}` is cyclic or too deep")
            }
            Self::UnresolvedPropertyType {
                owner,
                property,
                name,
            } => write!(
                f,
                "property `{owner}.{property}` refs `{name}`, which is not in the input"
            ),
            Self::PropertyTypeChain(name) => {
                write!(f, "property type chain of `{name}` is cyclic or too deep")
            }
            Self::KeyNotLocal {
                object_type,
                key,
                property,
            } => write!(
                f,
                "key `{object_type}.{key}` component `{property}` has no physical column in the type's lineage"
            ),
            Self::TooManyColumns(table) => {
                write!(f, "table `{table}` exceeds {MAX_COLUMNS_PER_TABLE} columns")
            }
            Self::StatementTooLarge(table) => write!(
                f,
                "a statement of table `{table}` exceeds {MAX_STATEMENT_BYTES} bytes"
            ),
            Self::NameCollision { first, second } => write!(
                f,
                "SQLite names `{first}` and `{second}` are equal up to ASCII case and would share one table or index"
            ),
        }
    }
}

impl std::error::Error for SqliteDdlError {}

#[must_use]
pub fn object_table_name(object_type: &str) -> String {
    format!("o:{object_type}")
}

#[must_use]
pub fn link_table_name(source: &str, link: &str) -> String {
    format!("l:{source}.{link}")
}

#[must_use]
pub fn property_column_name(property: &str) -> String {
    format!("{PROPERTY_COLUMN_PREFIX}{property}")
}

#[must_use]
pub fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub fn project_sqlite_ddl(input: &SqliteDdlInput<'_>) -> Result<SqliteSchema, SqliteDdlError> {
    project(input, ColumnNaming::Physical)
}

pub fn project_logical_sqlite_ddl(
    input: &SqliteDdlInput<'_>,
) -> Result<SqliteSchema, SqliteDdlError> {
    project(input, ColumnNaming::Logical)
}

#[derive(Clone, Copy)]
enum ColumnNaming {
    Physical,
    Logical,
}

impl ColumnNaming {
    fn column_name(self, property_id: &str) -> String {
        match self {
            Self::Physical => property_column_name(property_id),
            Self::Logical => property_id.to_owned(),
        }
    }
}

fn project(
    input: &SqliteDdlInput<'_>,
    naming: ColumnNaming,
) -> Result<SqliteSchema, SqliteDdlError> {
    let mut by_name: BTreeMap<&str, &ObjectTypeDef> = BTreeMap::new();
    for def in input.object_types {
        if by_name.insert(def.name.as_str(), def).is_some() {
            return Err(SqliteDdlError::DuplicateObjectType(
                def.name.as_str().to_owned(),
            ));
        }
    }
    let mut property_types: BTreeMap<&str, &PropertyTypeDef> = BTreeMap::new();
    for def in input.property_types {
        if property_types.insert(def.name.as_str(), def).is_some() {
            return Err(SqliteDdlError::DuplicatePropertyType(
                def.name.as_str().to_owned(),
            ));
        }
    }

    let mut ancestors: BTreeMap<&str, Vec<&ObjectTypeDef>> = BTreeMap::new();
    for def in by_name.values() {
        ancestors.insert(def.name.as_str(), ancestor_chain(def, &by_name)?);
    }

    let mut order: Vec<(usize, &str)> = ancestors
        .iter()
        .map(|(name, chain)| (chain.len(), *name))
        .collect();
    order.sort_unstable();

    let mut names = PhysicalNames::default();
    let mut schema = SqliteSchema::default();
    for (_, name) in &order {
        let Some(def) = by_name.get(name) else {
            continue;
        };
        let chain = ancestors.get(name).map_or(&[][..], Vec::as_slice);
        let table = object_table(
            def,
            chain,
            &property_types,
            naming,
            &mut names,
            &schema.object_tables,
        )?;
        let idx = schema.object_tables.len();
        schema
            .object_table_index
            .insert(table.object_type.as_str().to_owned(), idx);
        schema.object_tables.push(table);
    }

    let mut links = Vec::new();
    for def in by_name.values() {
        let chain = ancestors
            .get(def.name.as_str())
            .map_or(&[][..], Vec::as_slice);
        let inherited: BTreeSet<&str> = chain
            .iter()
            .flat_map(|ancestor| ancestor.links.iter().map(|link| link.id.as_str()))
            .collect();
        for link in &def.links {
            if inherited.contains(link.id.as_str()) {
                continue;
            }
            links.push(link_table(def, link, &by_name, &property_types, naming)?);
        }
    }
    links.sort_by(|a, b| (&a.source, &a.link).cmp(&(&b.source, &b.link)));
    for (idx, link) in links.iter().enumerate() {
        names.claim(&link.table)?;
        names.claim(&link_index_name(&link.table, "target"))?;
        if link.cardinality.to == Multiplicity::One {
            names.claim(&link_index_name(&link.table, "source"))?;
        }
        schema.link_table_index.insert(
            (
                link.source.as_str().to_owned(),
                link.link.as_str().to_owned(),
            ),
            idx,
        );
    }
    schema.link_tables = links;
    Ok(schema)
}

fn ancestor_chain<'a>(
    def: &'a ObjectTypeDef,
    by_name: &BTreeMap<&str, &'a ObjectTypeDef>,
) -> Result<Vec<&'a ObjectTypeDef>, SqliteDdlError> {
    let mut chain = Vec::new();
    let mut visited: BTreeSet<&str> = BTreeSet::from([def.name.as_str()]);
    let mut current = def;
    while let Some(parent) = &current.extends {
        let Some(parent_def) = by_name.get(parent.as_str()) else {
            return Err(SqliteDdlError::UnknownSupertype {
                object_type: current.name.as_str().to_owned(),
                supertype: parent.as_str().to_owned(),
            });
        };
        if chain.len() >= MAX_CHAIN_DEPTH || !visited.insert(parent_def.name.as_str()) {
            return Err(SqliteDdlError::SupertypeChain(def.name.as_str().to_owned()));
        }
        chain.push(*parent_def);
        current = parent_def;
    }
    Ok(chain)
}

fn resolve(
    owner: &str,
    property: &Property,
    property_types: &BTreeMap<&str, &PropertyTypeDef>,
) -> Result<(PropertyKind, bool), SqliteDdlError> {
    let mut nullable = property.constraints.nullable;
    let mut current: &PropertyType = &property.property_type;
    let mut visited: BTreeSet<&str> = BTreeSet::new();
    let mut depth = 0_usize;
    loop {
        let PropertyType::Ref { name, .. } = current else {
            return Ok((current.kind(), nullable));
        };
        if !visited.insert(name.as_str()) {
            return Err(SqliteDdlError::PropertyTypeChain(name.as_str().to_owned()));
        }
        let def = lookup(owner, property, name, property_types)?;
        nullable = nullable || def.constraints.nullable;
        current = &def.property_type;
        depth = depth.saturating_add(1);
        if depth > MAX_CHAIN_DEPTH {
            return Err(SqliteDdlError::PropertyTypeChain(name.as_str().to_owned()));
        }
    }
}

fn lookup<'a>(
    owner: &str,
    property: &Property,
    name: &PropertyTypeName,
    property_types: &BTreeMap<&str, &'a PropertyTypeDef>,
) -> Result<&'a PropertyTypeDef, SqliteDdlError> {
    property_types.get(name.as_str()).copied().ok_or_else(|| {
        SqliteDdlError::UnresolvedPropertyType {
            owner: owner.to_owned(),
            property: property.id.as_str().to_owned(),
            name: name.as_str().to_owned(),
        }
    })
}

fn property_columns(
    owner: &str,
    properties: &[Property],
    skip: &BTreeSet<&str>,
    budget: usize,
    property_types: &BTreeMap<&str, &PropertyTypeDef>,
    naming: ColumnNaming,
) -> Result<(Vec<PropertyColumn>, bool), SqliteDdlError> {
    let stored: Vec<&Property> = properties
        .iter()
        .filter(|property| property.computed.is_none() && !skip.contains(property.id.as_str()))
        .collect();
    let overflow = stored.len() > budget;
    let fits = if overflow {
        budget.saturating_sub(1)
    } else {
        budget
    };
    let mut columns = Vec::with_capacity(stored.len());
    for (index, property) in stored.into_iter().enumerate() {
        let (kind, nullable) = resolve(owner, property, property_types)?;
        let encoding = ValueEncoding::of_kind(kind)
            .ok_or_else(|| SqliteDdlError::PropertyTypeChain(property.id.as_str().to_owned()))?;
        columns.push(PropertyColumn {
            property: property.id.clone(),
            column: (index < fits).then(|| naming.column_name(property.id.as_str())),
            kind,
            encoding,
            nullable,
        });
    }
    Ok((columns, overflow))
}

fn check_table_columns(
    system: &[&str],
    columns: &[PropertyColumn],
    has_overflow: bool,
    naming: ColumnNaming,
) -> Result<(), SqliteDdlError> {
    let mut seen = PhysicalNames::default();
    match naming {
        ColumnNaming::Physical => {
            for column in system {
                seen.claim(column)?;
            }
            for column in columns {
                if let Some(name) = &column.column {
                    seen.claim(name)?;
                }
            }
            if has_overflow {
                seen.claim(OVERFLOW_COLUMN)?;
            }
        }
        ColumnNaming::Logical => {
            for column in columns {
                if let Some(name) = &column.column {
                    seen.claim(name)?;
                }
            }
        }
    }
    Ok(())
}

fn column_definitions(out: &mut Vec<String>, columns: &[PropertyColumn], has_overflow: bool) {
    for column in columns {
        if let Some(name) = &column.column {
            let null = if column.nullable { "" } else { " NOT NULL" };
            out.push(format!(
                "{} {}{null}",
                quote_identifier(name),
                column.encoding.sql_type()
            ));
        }
    }
    if has_overflow {
        out.push(format!("{} TEXT", quote_identifier(OVERFLOW_COLUMN)));
    }
}

#[derive(Default)]
struct PhysicalNames(BTreeMap<String, String>);

impl PhysicalNames {
    fn claim(&mut self, name: &str) -> Result<(), SqliteDdlError> {
        match self.0.entry(name.to_ascii_lowercase()) {
            Entry::Vacant(slot) => {
                slot.insert(name.to_owned());
                Ok(())
            }
            Entry::Occupied(first) => Err(SqliteDdlError::NameCollision {
                first: first.get().clone(),
                second: name.to_owned(),
            }),
        }
    }
}

fn link_index_name(table: &str, end: &str) -> String {
    format!("{table}/{end}")
}

fn create_table(table: &str, definitions: &[String]) -> String {
    let mut out = format!("CREATE TABLE IF NOT EXISTS {} (", quote_identifier(table));
    for (index, definition) in definitions.iter().enumerate() {
        let separator = if index == 0 { "\n  " } else { ",\n  " };
        #[expect(
            clippy::let_underscore_must_use,
            reason = "fmt::Write for String is infallible; its trait signature still returns Result"
        )]
        let _ = write!(out, "{separator}{definition}");
    }
    out.push_str("\n)");
    out
}

fn create_index(unique: bool, index: &str, table: &str, columns: &[&str]) -> String {
    let unique = if unique { "UNIQUE " } else { "" };
    format!(
        "CREATE {unique}INDEX IF NOT EXISTS {} ON {} ({})",
        quote_identifier(index),
        quote_identifier(table),
        key_list(columns)
    )
}

fn key_list(columns: &[&str]) -> String {
    columns
        .iter()
        .map(|column| quote_identifier(column))
        .collect::<Vec<_>>()
        .join(", ")
}

fn check_statements(table: &str, statements: &[String]) -> Result<(), SqliteDdlError> {
    if statements
        .iter()
        .any(|statement| statement.len() > MAX_STATEMENT_BYTES)
    {
        return Err(SqliteDdlError::StatementTooLarge(table.to_owned()));
    }
    Ok(())
}

fn object_table(
    def: &ObjectTypeDef,
    ancestors: &[&ObjectTypeDef],
    property_types: &BTreeMap<&str, &PropertyTypeDef>,
    naming: ColumnNaming,
    names: &mut PhysicalNames,
    projected: &[ObjectTable],
) -> Result<ObjectTable, SqliteDdlError> {
    let name = def.name.as_str();
    let table = object_table_name(name);
    names.claim(&table)?;
    let parent = def.extends.clone();
    let root = parent.is_none();
    let system: &[&str] = if root {
        &[
            WORLD_COLUMN,
            ID_COLUMN,
            TYPE_COLUMN,
            SCOPE_COLUMN,
            VERSION_COLUMN,
        ]
    } else {
        &[WORLD_COLUMN, ID_COLUMN, SCOPE_COLUMN]
    };
    let budget = MAX_COLUMNS_PER_TABLE
        .checked_sub(system.len())
        .ok_or_else(|| SqliteDdlError::TooManyColumns(table.clone()))?;
    let inherited: BTreeSet<&str> = ancestors
        .iter()
        .flat_map(|ancestor| {
            ancestor
                .properties
                .iter()
                .map(|property| property.id.as_str())
        })
        .collect();
    let (columns, has_overflow) = property_columns(
        name,
        &def.properties,
        &inherited,
        budget,
        property_types,
        naming,
    )?;
    check_table_columns(system, &columns, has_overflow, naming)?;

    let mut definitions = Vec::new();
    for column in system {
        let sql_type = if *column == VERSION_COLUMN {
            "INTEGER"
        } else {
            "TEXT"
        };
        definitions.push(format!("{} {sql_type} NOT NULL", quote_identifier(column)));
    }
    column_definitions(&mut definitions, &columns, has_overflow);
    let pk = key_list(&[WORLD_COLUMN, ID_COLUMN]);
    definitions.push(format!("PRIMARY KEY ({pk})"));
    if let Some(parent) = &parent {
        definitions.push(format!(
            "FOREIGN KEY ({pk}) REFERENCES {} ({pk}) ON DELETE CASCADE",
            quote_identifier(&object_table_name(parent.as_str()))
        ));
    }
    let mut statements = vec![create_table(&table, &definitions)];
    let mut subtype_keys = Vec::new();
    for key in &def.identity {
        match key_index(name, &table, key, &columns, names) {
            Ok(index) => statements.push(index),
            Err(SqliteDdlError::KeyNotLocal { .. }) if !root => {
                let lineage = ancestors
                    .iter()
                    .filter_map(|ancestor| {
                        projected
                            .iter()
                            .find(|table| table.object_type == ancestor.name)
                    })
                    .flat_map(|table| &table.columns)
                    .chain(&columns);
                let (metadata, ddl) = subtype_key_table(name, &table, key, &lineage, names)?;
                subtype_keys.push(metadata);
                statements.extend(ddl);
            }
            Err(error) => return Err(error),
        }
    }
    check_statements(&table, &statements)?;
    Ok(ObjectTable {
        object_type: def.name.clone(),
        table,
        parent,
        columns,
        has_overflow,
        subtype_keys,
        statements,
    })
}

fn subtype_key_table<'a>(
    object_type: &str,
    owner: &str,
    key: &KeySpec,
    lineage: &(impl Iterator<Item = &'a PropertyColumn> + Clone),
    names: &mut PhysicalNames,
) -> Result<(SubtypeKeyTable, [String; 2]), SqliteDdlError> {
    let columns = key
        .properties
        .iter()
        .map(|property| {
            lineage
                .clone()
                .find(|column| column.property == *property && column.column.is_some())
                .cloned()
                .ok_or_else(|| SqliteDdlError::KeyNotLocal {
                    object_type: object_type.to_owned(),
                    key: key.name.as_str().to_owned(),
                    property: property.as_str().to_owned(),
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let table = key_storage_name(owner, &key.name);
    let index = subtype_index_name(&table);
    let system = [WORLD_COLUMN, ID_COLUMN, SCOPE_COLUMN];
    if columns.len().saturating_add(system.len()) > MAX_COLUMNS_PER_TABLE {
        return Err(SqliteDdlError::TooManyColumns(table));
    }
    check_table_columns(&system, &columns, false, ColumnNaming::Physical)?;
    let mut definitions: Vec<_> = system
        .iter()
        .map(|column| format!("{} TEXT NOT NULL", quote_identifier(column)))
        .collect();
    column_definitions(&mut definitions, &columns, false);
    let pk = key_list(&[WORLD_COLUMN, ID_COLUMN]);
    definitions.push(format!("PRIMARY KEY ({pk})"));
    definitions.push(format!(
        "FOREIGN KEY ({pk}) REFERENCES {} ({pk}) ON DELETE CASCADE",
        quote_identifier(owner)
    ));
    let index_columns: Vec<_> = [SCOPE_COLUMN, WORLD_COLUMN]
        .into_iter()
        .chain(columns.iter().filter_map(|column| column.column.as_deref()))
        .collect();
    names.claim(&table)?;
    names.claim(&index)?;
    let ddl = [
        create_table(&table, &definitions),
        create_index(true, &index, &table, &index_columns),
    ];
    Ok((
        SubtypeKeyTable {
            key: key.name.clone(),
            table,
            columns,
        },
        ddl,
    ))
}

fn key_index(
    object_type: &str,
    table: &str,
    key: &KeySpec,
    columns: &[PropertyColumn],
    names: &mut PhysicalNames,
) -> Result<String, SqliteDdlError> {
    let mut index_columns: Vec<&str> = vec![SCOPE_COLUMN, WORLD_COLUMN];
    for component in &key.properties {
        let column = columns
            .iter()
            .find(|column| column.property == *component)
            .and_then(|column| column.column.as_deref())
            .ok_or_else(|| SqliteDdlError::KeyNotLocal {
                object_type: object_type.to_owned(),
                key: key.name.as_str().to_owned(),
                property: component.as_str().to_owned(),
            })?;
        index_columns.push(column);
    }
    let index = key_storage_name(table, &key.name);
    names.claim(&index)?;
    Ok(create_index(true, &index, table, &index_columns))
}

fn link_table(
    def: &ObjectTypeDef,
    link: &norn_ir::Link,
    by_name: &BTreeMap<&str, &ObjectTypeDef>,
    property_types: &BTreeMap<&str, &PropertyTypeDef>,
    naming: ColumnNaming,
) -> Result<LinkTable, SqliteDdlError> {
    let source = def.name.as_str();
    let table = link_table_name(source, link.id.as_str());
    let system = [WORLD_COLUMN, SOURCE_COLUMN, TARGET_COLUMN];
    let budget = MAX_COLUMNS_PER_TABLE
        .checked_sub(system.len())
        .ok_or_else(|| SqliteDdlError::TooManyColumns(table.clone()))?;
    let owner = format!("{source}.{}", link.id.as_str());
    let (columns, has_overflow) = property_columns(
        &owner,
        &link.properties,
        &BTreeSet::new(),
        budget,
        property_types,
        naming,
    )?;
    check_table_columns(&system, &columns, has_overflow, naming)?;

    let mut definitions: Vec<String> = system
        .iter()
        .map(|column| format!("{} TEXT NOT NULL", quote_identifier(column)))
        .collect();
    column_definitions(&mut definitions, &columns, has_overflow);
    definitions.push(format!(
        "PRIMARY KEY ({})",
        key_list(&[WORLD_COLUMN, SOURCE_COLUMN, TARGET_COLUMN])
    ));
    let object_pk = key_list(&[WORLD_COLUMN, ID_COLUMN]);
    definitions.push(format!(
        "FOREIGN KEY ({}) REFERENCES {} ({object_pk}) ON DELETE CASCADE",
        key_list(&[WORLD_COLUMN, SOURCE_COLUMN]),
        quote_identifier(&object_table_name(source))
    ));
    if by_name.contains_key(link.target.as_str()) {
        definitions.push(format!(
            "FOREIGN KEY ({}) REFERENCES {} ({object_pk}) ON DELETE CASCADE",
            key_list(&[WORLD_COLUMN, TARGET_COLUMN]),
            quote_identifier(&object_table_name(link.target.as_str()))
        ));
    }
    let mut statements = vec![create_table(&table, &definitions)];
    statements.push(create_index(
        link.cardinality.from == Multiplicity::One,
        &link_index_name(&table, "target"),
        &table,
        &[WORLD_COLUMN, TARGET_COLUMN],
    ));
    if link.cardinality.to == Multiplicity::One {
        statements.push(create_index(
            true,
            &link_index_name(&table, "source"),
            &table,
            &[WORLD_COLUMN, SOURCE_COLUMN],
        ));
    }
    check_statements(&table, &statements)?;
    Ok(LinkTable {
        source: def.name.clone(),
        link: link.id.clone(),
        target: link.target.clone(),
        cardinality: link.cardinality,
        table,
        columns,
        has_overflow,
        statements,
    })
}
