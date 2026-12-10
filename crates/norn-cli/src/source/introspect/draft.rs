use super::{Reference, Scalar, Table, singular, snake};
use norn_ir::entity::{LinkImage, PathMapping};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// Generated TypeScript and reviewable source metadata.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::source) struct IntrospectReport {
    /// Self-contained authoring source.
    pub typescript: String,
    /// Per-dataset discoveries and proposed mappings.
    pub tables: Vec<TableDraft>,
    /// Review notes applying to the entire draft.
    pub warnings: Vec<String>,
}

/// Reviewable source schema and mapping proposal for one dataset.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::source) struct TableDraft {
    source_schema: Table,
    entity: String,
    properties: BTreeMap<String, String>,
    synthesized_identity: Option<String>,
    links: Vec<LinkDraft>,
    path_mapping: PathMapping,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LinkDraft {
    id: String,
    target: String,
    confidence: &'static str,
    note: &'static str,
}

fn entity_name(native: &str) -> String {
    let mut name = String::new();
    for word in snake(native).split('_') {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            name.push(first.to_ascii_uppercase());
            name.extend(chars);
        }
    }
    if !name.starts_with(|ch: char| ch.is_ascii_uppercase())
        || matches!(name.as_str(), "Norn" | "Schema")
    {
        name.insert_str(0, "Source");
    }
    name
}

pub(super) fn unique(base: &str, separator: &str, used: &mut BTreeSet<String>) -> String {
    let mut value = base.to_owned();
    for index in 2.. {
        if used.insert(value.clone()) {
            break;
        }
        value = format!("{base}{separator}{index}");
    }
    value
}

const OBSERVATION_PROPERTIES: &[(&str, &str)] = &[
    ("observation_id", "Schema.String"),
    ("source_system", "Schema.String"),
    ("source_record", "Schema.String"),
    ("phenomenon_time", "Schema.NullOr(Norn.json())"),
    ("result_time", "Schema.NullOr(Schema.Int)"),
    ("knowledge_frontier", "Schema.NullOr(Schema.Int)"),
];

fn properties(table: &Table) -> BTreeMap<String, String> {
    let mut used: BTreeSet<String> = OBSERVATION_PROPERTIES
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    table
        .columns
        .iter()
        .map(|column| {
            let mut property = snake(&column.name);
            if property.is_empty() {
                property.push_str("field");
            }
            if !property.starts_with(|ch: char| ch.is_ascii_lowercase()) {
                property.insert_str(0, "field_");
            }
            (column.name.clone(), unique(&property, "_", &mut used))
        })
        .collect()
}

fn infer_links(tables: &mut [Table]) {
    let keys: Vec<_> = tables
        .iter()
        .filter(|table| table.primary_key.len() == 1)
        .map(|table| {
            (
                table.name.clone(),
                snake(&table.name),
                table.primary_key.clone(),
            )
        })
        .collect();
    for table in tables.iter_mut().filter(|table| table.sampled_schema) {
        for column in &table.columns {
            if table.primary_key.contains(&column.name) {
                continue;
            }
            let normalized = snake(&column.name);
            let Some(prefix) = normalized.strip_suffix("_id") else {
                continue;
            };
            let mut candidates = keys.iter().filter(|(native, key, _)| {
                native != &table.name && (key == prefix || singular(key) == prefix)
            });
            if let Some((native, _, target_columns)) = candidates.next()
                && candidates.next().is_none()
            {
                table.references.push(Reference {
                    columns: vec![column.name.clone()],
                    target: native.clone(),
                    target_columns: target_columns.clone(),
                    declared: false,
                });
            }
        }
    }
}

fn literal(value: &impl Serialize) -> Result<String, String> {
    serde_json::to_string(value).map_err(|error| error.to_string())
}

/// Produce a deterministic TypeScript draft and per-table mapping proposals.
///
/// # Errors
/// Returns an error for an invalid namespace, absent datasets or ambiguous native names.
pub(in crate::source) fn draft(
    namespace: &str,
    mut tables: Vec<Table>,
) -> Result<IntrospectReport, String> {
    if !namespace.split('.').all(|segment| {
        segment.starts_with(|ch: char| ch.is_ascii_lowercase())
            && segment
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
    }) {
        return Err("namespace must contain dot-separated lowercase identifier segments".into());
    }
    if tables.is_empty() || tables.len() > 128 {
        return Err("introspection requires between 1 and 128 datasets".into());
    }
    tables.sort_by(|left, right| left.name.cmp(&right.name));
    let mut used = BTreeSet::new();
    let entities: BTreeMap<_, _> = tables
        .iter()
        .map(|table| {
            (
                table.name.clone(),
                unique(&entity_name(&table.name), "", &mut used),
            )
        })
        .collect();
    if entities.len() != tables.len() {
        return Err("duplicate native dataset name".into());
    }
    infer_links(&mut tables);
    let has_decimal = tables.iter().any(|table| {
        table
            .columns
            .iter()
            .any(|column| column.literals.is_empty() && column.scalar == Scalar::Number)
    });
    let mut warnings = vec![
        "Review inferred keys, enums and link targets before using the mapping drafts.".into(),
        "Drafted types implement core.Observation; check with --base std (or --foundation) and --strict-anchoring.".into(),
    ];
    if has_decimal {
        warnings.push(
            "Decimal columns default to Norn.decimal(6) unless scale is declared. Review precision, scale and units against the source.".into(),
        );
    }
    let mut report = IntrospectReport {
        typescript:
            "import { Schema } from \"effect\";\nimport { Norn } from \"@norn/authoring\";\n".into(),
        tables: Vec::new(),
        warnings,
    };
    for table in tables {
        let entity = entities.get(&table.name).ok_or("missing entity name")?;
        let entry = emit(namespace, entity, table, &entities, &mut report.typescript)?;
        report.tables.push(entry);
    }
    if report.typescript.len() > 4 * 1024 * 1024 {
        return Err("draft exceeds the 4 MiB authoring source limit".into());
    }
    report.typescript = norn_authoring::format_ts("/draft.ts", &report.typescript)
        .map_err(|error| error.to_string())?;
    Ok(report)
}

fn emit(
    namespace: &str,
    entity: &str,
    mut table: Table,
    entities: &BTreeMap<String, String>,
    ts: &mut String,
) -> Result<TableDraft, String> {
    let qualified = format!("{namespace}.{entity}");
    let properties = properties(&table);
    if table.columns.len() > 256 || properties.len() != table.columns.len() {
        return Err(format!(
            "{} has duplicate columns or exceeds 256 columns",
            table.name
        ));
    }
    let mut identity: Vec<_> = table
        .primary_key
        .iter()
        .filter_map(|key| {
            table
                .columns
                .iter()
                .find(|col| col.name.eq_ignore_ascii_case(key) && !col.nullable)
                .and_then(|col| properties.get(&col.name).cloned())
        })
        .collect();
    let synthesized_identity = if identity.is_empty() || identity.len() != table.primary_key.len() {
        let mut used: BTreeSet<String> = OBSERVATION_PROPERTIES
            .iter()
            .map(|(name, _)| (*name).to_owned())
            .chain(properties.values().cloned())
            .collect();
        let key = unique("id", "_", &mut used);
        identity = vec![key.clone()];
        table
            .notes
            .push("Populate the synthesized identity using a reviewed stable source key.".into());
        Some(key)
    } else {
        None
    };
    let title = literal(&if table.name.trim().is_empty() {
        entity
    } else {
        &table.name
    })?;
    let description = literal(&format!(
        "Observed source record drafted from dataset {}.",
        table.name
    ))?;
    let write = |error: std::fmt::Error| error.to_string();
    writeln!(ts, "\nexport const {entity} = Norn.type({{\n  name: \"{qualified}\",\n  role: \"happening\",\n  immutable: true,\n  title: {title},\n  version: \"0.1.0\",\n  description: {description},\n  implements: [\"core.Observation\"],\n  properties: Schema.Struct({{").map_err(write)?;
    for (name, ty) in OBSERVATION_PROPERTIES {
        writeln!(ts, "    {name}: {ty},").map_err(write)?;
    }
    for column in &table.columns {
        let property = properties
            .get(&column.name)
            .ok_or("missing property name")?;
        let scalar = if column.literals.is_empty() {
            column.expression().into_owned()
        } else {
            format!("Schema.Literals({})", literal(&column.literals)?)
        };
        if column.nullable {
            writeln!(ts, "    {property}: Schema.NullOr({scalar}),").map_err(write)?;
        } else {
            writeln!(ts, "    {property}: {scalar},").map_err(write)?;
        }
    }
    if let Some(key) = &synthesized_identity {
        writeln!(ts, "    {key}: Schema.String,").map_err(write)?;
    }
    writeln!(
        ts,
        "  }}),\n  identity: [{{ name: \"primary\", properties: {} }}],",
        literal(&identity)?
    )
    .map_err(write)?;
    let mut path_mapping = PathMapping {
        id: format!("{qualified}.source"),
        objects: BTreeMap::from([(qualified.clone(), table.name.clone())]),
        links: Vec::new(),
    };
    let used = OBSERVATION_PROPERTIES
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .chain(properties.values().cloned())
        .chain(synthesized_identity.iter().cloned())
        .collect();
    let links = emit_links(
        ts,
        &mut table,
        &qualified,
        entities,
        used,
        &mut path_mapping,
    )?;
    writeln!(ts, "}});").map_err(write)?;
    Ok(TableDraft {
        source_schema: table,
        entity: entity.to_owned(),
        properties,
        synthesized_identity,
        links,
        path_mapping,
    })
}

fn emit_links(
    ts: &mut String,
    table: &mut Table,
    qualified: &str,
    entities: &BTreeMap<String, String>,
    mut used: BTreeSet<String>,
    mapping: &mut PathMapping,
) -> Result<Vec<LinkDraft>, String> {
    let (namespace, _) = qualified
        .rsplit_once('.')
        .ok_or("missing entity namespace")?;
    let write = |error: std::fmt::Error| error.to_string();
    let mut links = Vec::new();
    for reference in &table.references {
        let Some((native_target, target)) =
            entities.get_key_value(&reference.target).or_else(|| {
                entities
                    .iter()
                    .find(|(native, _)| native.eq_ignore_ascii_case(&reference.target))
            })
        else {
            table.notes.push(format!(
                "Reference to {} is outside the discovered datasets.",
                reference.target
            ));
            continue;
        };
        let base = reference
            .columns
            .first()
            .map_or_else(|| snake(target), |col| snake(col));
        let base = base.strip_suffix("_id").unwrap_or(&base);
        let id = unique(&format!("ref_{base}"), "_", &mut used);
        let target = format!("{namespace}.{target}");
        let optional = reference.columns.is_empty()
            || reference.columns.iter().any(|name| {
                table
                    .columns
                    .iter()
                    .find(|column| column.name.eq_ignore_ascii_case(name))
                    .is_none_or(|column| column.nullable)
            });
        mapping
            .objects
            .insert(target.clone(), native_target.clone());
        mapping.links.push(LinkImage {
            concept: qualified.to_owned(),
            link: id.clone(),
            path: vec![id.clone()],
        });
        let (confidence, note) = if reference.declared {
            ("high", "Declared by the source.")
        } else {
            (
                "candidate",
                "Matched by column and table name. Verify against the source values.",
            )
        };
        if links.is_empty() {
            writeln!(ts, "  links: [").map_err(write)?;
        }
        let required = reference.declared && !optional;
        writeln!(ts, "    {{ id: \"{id}\", target: \"{target}\", cardinality: {{ to: \"one\", from: \"many\", required: {required} }} }},").map_err(write)?;
        links.push(LinkDraft {
            id,
            target,
            confidence,
            note,
        });
    }
    if !links.is_empty() {
        writeln!(ts, "  ],").map_err(write)?;
    }
    Ok(links)
}
