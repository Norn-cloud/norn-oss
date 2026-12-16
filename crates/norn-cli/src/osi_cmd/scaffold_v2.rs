#![doc = " Self-contained `@norn/authoring/v2` TypeScript draft emitter for `norn osi scaffold`."]

use std::collections::{BTreeMap, BTreeSet};

use super::reader::{OsiScalar, OsiTable, snake};

const MAX_SOURCE_BYTES: usize = 4 * 1024 * 1024;
const MAX_DATASETS: usize = 128;
const MAX_COLUMNS: usize = 256;
const MAX_INT_DIGITS: usize = 15;
const INT_TYPE: &str = "T.int({ lo: -9007199254740991, hi: 9007199254740991 })";
const VIEW_LIMIT: &str = "limit: { default: 50, max: 500 }";

fn literal(value: &impl serde::Serialize) -> Result<String, String> {
    serde_json::to_string(value).map_err(|error| error.to_string())
}

fn is_member_segment(segment: &str) -> bool {
    segment
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_lowercase)
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn valid_namespace(namespace: &str) -> bool {
    !namespace.is_empty() && namespace.split('.').all(is_member_segment)
}

fn singular(value: &str) -> String {
    if let Some(stem) = value.strip_suffix("ies").filter(|stem| !stem.is_empty()) {
        return format!("{stem}y");
    }
    let stripped = if value.ends_with("sses") || value.ends_with("ches") || value.ends_with("shes")
    {
        value.strip_suffix("es")
    } else {
        value.strip_suffix('s').filter(|stem| !stem.ends_with('s'))
    };
    stripped
        .filter(|stem| !stem.is_empty())
        .unwrap_or(value)
        .to_owned()
}

fn member_id(raw: &str, fallback: &str) -> String {
    let base = snake(raw);
    if base.is_empty() {
        fallback.to_owned()
    } else if !base.starts_with(|ch: char| ch.is_ascii_lowercase()) {
        format!("f_{base}")
    } else {
        base
    }
}

fn pascal_entity(raw: &str) -> String {
    let normalized = singular(&snake(raw));
    let mut out = String::new();
    for part in normalized.split('_').filter(|part| !part.is_empty()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    if !out.starts_with(|ch: char| ch.is_ascii_uppercase()) {
        out.insert_str(0, "Entity");
    }
    out
}

fn camel(id: &str) -> String {
    let mut out = String::new();
    for (index, word) in id.split('_').filter(|w| !w.is_empty()).enumerate() {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.push(if index == 0 {
                first
            } else {
                first.to_ascii_uppercase()
            });
            out.extend(chars);
        }
    }
    out
}

fn unique_name(base: &str, sep: &str, used: &mut BTreeSet<String>) -> String {
    if used.insert(base.to_owned()) {
        return base.to_owned();
    }
    let mut suffix: usize = 2;
    loop {
        let candidate = format!("{base}{sep}{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}

fn decimal_type(scale: u32) -> String {
    let scale_usize = usize::try_from(scale).unwrap_or(0);
    let int_digits = 28_usize
        .saturating_sub(scale_usize)
        .clamp(1, MAX_INT_DIGITS);
    let mut bound = "9".repeat(int_digits);
    if scale > 0 {
        bound.push('.');
        bound.push_str(&"9".repeat(scale_usize));
    }
    format!("T.decimal({{ scale: {scale}, lo: \"-{bound}\", hi: \"{bound}\" }})")
}

fn column_type_expr(column: &PlannedColumn) -> String {
    let base = match column.scalar {
        OsiScalar::Boolean => "T.bool()".to_owned(),
        OsiScalar::Int => INT_TYPE.to_owned(),
        OsiScalar::Number => decimal_type(column.decimal_scale.unwrap_or(2)),
        OsiScalar::Date => "T.date()".to_owned(),
        OsiScalar::Timestamp => "T.instant()".to_owned(),
        OsiScalar::String => "T.text({ maxBytes: 256 })".to_owned(),
    };
    if column.nullable {
        format!("T.option({base})")
    } else {
        base
    }
}

struct PlannedColumn {
    raw_name: String,
    property: String,
    scalar: OsiScalar,
    decimal_scale: Option<u32>,
    nullable: bool,
}

struct PlannedLink {
    column_index: usize,
    member: String,
    target_entity: String,
    nullable: bool,
}

struct PlannedTable {
    entity: String,
    snake_entity: String,
    columns: Vec<PlannedColumn>,
    primary_key: Vec<String>,
    links: Vec<PlannedLink>,
}

fn plan_tables(tables: &[OsiTable]) -> Result<Vec<PlannedTable>, String> {
    if tables.is_empty() || tables.len() > MAX_DATASETS {
        return Err(format!(
            "scaffold requires between 1 and {MAX_DATASETS} datasets"
        ));
    }
    let mut sorted: Vec<&OsiTable> = tables.iter().collect();
    sorted.sort_by(|left, right| left.name.cmp(&right.name));
    let unique_names: BTreeSet<&str> = sorted.iter().map(|table| table.name.as_str()).collect();
    if unique_names.len() != sorted.len() {
        return Err("duplicate dataset name".into());
    }
    if let Some(wide) = sorted
        .iter()
        .find(|table| table.columns.len() > MAX_COLUMNS)
    {
        return Err(format!("{} exceeds {MAX_COLUMNS} columns", wide.name));
    }

    let mut used_entities: BTreeSet<String> = ["domain", "Norn", "T", "E", "Agg"]
        .map(str::to_owned)
        .into();
    let mut entity_by_dataset: BTreeMap<&str, String> = BTreeMap::new();
    let mut entity_names = Vec::with_capacity(sorted.len());
    for table in &sorted {
        let entity = unique_name(&pascal_entity(&table.name), "", &mut used_entities);
        entity_by_dataset.insert(table.name.as_str(), entity.clone());
        entity_names.push(entity);
    }

    let mut planned = Vec::with_capacity(sorted.len());
    for (table, entity) in sorted.into_iter().zip(entity_names) {
        let mut used_props = BTreeSet::new();
        let mut columns = Vec::with_capacity(table.columns.len());
        for col in &table.columns {
            let prop = unique_name(&member_id(&col.name, "field"), "_", &mut used_props);
            columns.push(PlannedColumn {
                raw_name: col.name.clone(),
                property: prop,
                scalar: col.scalar,
                decimal_scale: col.decimal_scale,
                nullable: col.nullable,
            });
        }
        let mut used_links = used_props;
        let mut linked_cols = BTreeSet::new();
        let mut links = Vec::new();
        for reference in &table.references {
            let [col_name] = reference.columns.as_slice() else {
                continue;
            };
            let Some(target_entity) = entity_by_dataset.get(reference.target.as_str()) else {
                continue;
            };
            let Some(column_index) = columns.iter().position(|col| col.raw_name == *col_name)
            else {
                continue;
            };
            if !linked_cols.insert(column_index) {
                continue;
            }
            let normalized = snake(col_name);
            let role_seed = normalized
                .strip_suffix("_id")
                .filter(|stem| !stem.is_empty())
                .map_or_else(|| singular(&snake(&reference.target)), str::to_owned);
            let member = unique_name(&member_id(&role_seed, "link"), "_", &mut used_links);
            let nullable = columns.get(column_index).is_some_and(|col| col.nullable);
            links.push(PlannedLink {
                column_index,
                member,
                target_entity: target_entity.clone(),
                nullable,
            });
        }
        planned.push(PlannedTable {
            snake_entity: member_id(&entity, "entity"),
            entity,
            columns,
            primary_key: table.primary_key.clone(),
            links,
        });
    }
    Ok(planned)
}

fn render_object(namespace: &str, table: &PlannedTable) -> String {
    let linked: BTreeSet<usize> = table.links.iter().map(|link| link.column_index).collect();
    let mut lines = vec![
        format!("export const {} = Norn.object(domain, {{", table.entity),
        format!("  name: \"{}\",", table.entity),
        "  implements: [\"source.Synced\"],".to_owned(),
        "  properties: {".to_owned(),
    ];
    let mut has_id = false;
    for (index, column) in table.columns.iter().enumerate() {
        if linked.contains(&index) {
            continue;
        }
        let ty = if column.property == "id" {
            has_id = true;
            "T.text({ maxBytes: 256 })".to_owned()
        } else {
            column_type_expr(column)
        };
        lines.push(format!("    {}: {ty},", column.property));
    }
    if !has_id {
        lines.push("    id: T.text({ maxBytes: 256 }),".to_owned());
    }
    lines.push("  },".to_owned());
    if !table.links.is_empty() {
        let entries: Vec<String> = table
            .links
            .iter()
            .map(|link| {
                let cardinality = if link.nullable { "optional" } else { "one" };
                format!(
                    "{}: T.link(\"{namespace}.{}\", \"{cardinality}\")",
                    link.member, link.target_entity
                )
            })
            .collect();
        lines.push(format!("  links: {{ {} }},", entries.join(", ")));
    }
    if let [pk_raw] = table.primary_key.as_slice()
        && let Some((pk_idx, pk_col)) = table
            .columns
            .iter()
            .enumerate()
            .find(|(_, col)| col.raw_name == *pk_raw)
        && !linked.contains(&pk_idx)
        && (!pk_col.nullable || pk_col.property == "id")
    {
        lines.push(format!("  unique: [[\"{}\"]],", pk_col.property));
    }
    lines.push("})".to_owned());
    lines.join("\n")
}

#[doc = " Emit a formatted `@norn/authoring/v2` `TypeScript` draft from normalized OSI/Ossie tables."]
pub(super) fn emit_v2_draft(namespace: &str, tables: &[OsiTable]) -> Result<String, String> {
    if !valid_namespace(namespace) {
        return Err("namespace must contain dot-separated lowercase identifier segments".into());
    }
    let planned = plan_tables(tables)?;
    let mut bindings: BTreeSet<String> = planned.iter().map(|t| t.entity.clone()).collect();
    bindings.extend(["domain", "Norn", "T", "Agg"].map(str::to_owned));
    let mut ids = BTreeSet::new();

    let mut sections = vec![
        "import { Agg, Norn, T } from \"@norn/authoring/v2\"".to_owned(),
        format!(
            "export const domain = Norn.domain({{ namespace: {}, version: \"1.0.0\", scope: [\"org\", \"environment\"], access: {} }})",
            literal(&namespace)?,
            literal(&format!("{namespace}.operator"))?
        ),
    ];

    for table in &planned {
        sections.push(render_object(namespace, table));
    }
    for table in &planned {
        let view_id = unique_name(&format!("{}_summary", table.snake_entity), "_", &mut ids);
        let binding = unique_name(&camel(&view_id), "", &mut bindings);
        sections.push(format!(
            "export const {binding} = Norn.view(domain, {{ id: \"{view_id}\", from: {}, select: {{ rows: Agg.count() }}, {VIEW_LIMIT} }})",
            table.entity
        ));
    }
    let access_binding = unique_name(&camel("operator_access"), "", &mut bindings);
    sections.push(format!(
        "export const {access_binding} = Norn.access(domain, {{ id: \"operator\", roles: [\"operator\"] }})"
    ));

    let mut source = sections.join("\n\n");
    source.push('\n');
    if source.len() > MAX_SOURCE_BYTES {
        return Err("draft exceeds the 4 MiB authoring source limit".into());
    }
    norn_authoring::format_ts("/draft.ts", &source).map_err(|error| error.to_string())
}
