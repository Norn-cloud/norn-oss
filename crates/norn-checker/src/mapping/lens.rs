//! Finite write-back lenses over existing mapping property projections.
//!
//! Exhaustiveness is relative to the declared closed source domain. This
//! evidence grants no cell/connector write authority and proves no concurrency law.
use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{Type, Value};
use norn_ir::mapping::{FiniteWriteBackLens, MappingIr};
use norn_ir::source_schema::SourceSchemaIr;
use norn_ir::v2::core::CoreProgram;

/// The extracted, proved lookups and lens-law decision.
pub mod decision;

/// Reserved mapping extension for finite Boolean write-back projections.
pub const LENS_SLOT: &str = "norn.write-back/0.1.0";

/// A live-checked lens, exhaustive only over its retained finite domain.
/// Construction is private: deserialized assertions never confer admission.
#[derive(Debug)]
pub struct AdmittedLens {
    sources: Vec<BTreeMap<String, bool>>,
    get: Vec<bool>,
    put: Vec<[usize; 2]>,
}

impl AdmittedLens {
    /// Number of source states covered by exhaustive-finite evidence.
    #[must_use]
    pub fn source_states(&self) -> usize {
        self.sources.len()
    }

    /// Apply the checked put-back, refusing source states outside the domain.
    ///
    /// # Errors
    /// Returns unknown for a source outside the admitted domain.
    pub fn put(
        &self,
        source: &BTreeMap<String, bool>,
        view: bool,
    ) -> Result<&BTreeMap<String, bool>, String> {
        decision::put(&self.sources, &self.put, source, view).map_err(refusal)
    }

    /// Read the checked view, refusing source states outside the domain.
    ///
    /// # Errors
    /// Returns unknown for a source outside the admitted domain.
    pub fn get(&self, source: &BTreeMap<String, bool>) -> Result<bool, String> {
        decision::get(&self.sources, &self.get, source).map_err(refusal)
    }
}

fn refusal(refusal: decision::Refusal) -> String {
    match refusal {
        decision::Refusal::UnknownSource => "unknown source state".into(),
        decision::Refusal::UnknownPutBack => "unknown put-back".into(),
        decision::Refusal::GetPut(row) => format!("refuted GetPut at source {row}"),
        decision::Refusal::PutGet(row, v) => format!("refuted PutGet at source {row}, view {v}"),
        decision::Refusal::PutPut(row, v, last) => {
            format!("refuted PutPut at source {row}, views {v}, {last}")
        }
    }
}

/// Check a declared lens using the mapping's actual Get expression.
///
/// # Errors
/// Malformed, unsupported, unknown or refuted declarations refuse admission.
pub fn admit(mapping: &MappingIr, source: &SourceSchemaIr) -> Result<Option<AdmittedLens>, String> {
    check_declaration(mapping, Some(source))
}

pub(super) fn check_local(mapping: &MappingIr) -> Result<(), String> {
    check_declaration(mapping, None).map(|_| ())
}

fn check_declaration(
    mapping: &MappingIr,
    source_schema: Option<&SourceSchemaIr>,
) -> Result<Option<AdmittedLens>, String> {
    if mapping.extensions.as_ref().is_some_and(|e| {
        e.keys()
            .any(|k| k.starts_with("norn.write-back/") && k != LENS_SLOT)
    }) {
        return Err("unknown: unsupported lens version".into());
    }
    let Some(raw) = mapping.extensions.as_ref().and_then(|e| e.get(LENS_SLOT)) else {
        return Ok(None);
    };
    norn_canonical::canonical_json_of(raw)
        .map_err(|_error| "unknown: lens declaration is not canonical JSON")?;
    let bytes = norn_canonical::serialize_json_verbatim(raw)
        .map_err(|_error| "unknown: lens declaration is not serializable")?;
    if bytes.len() > 65_536 {
        return Err("unknown: lens declaration exceeds byte bound".into());
    }
    let FiniteWriteBackLens {
        map,
        property,
        sources,
        put,
    } = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if sources.is_empty() || sources.len() > 32 || put.len() != sources.len() {
        return Err("unknown: invalid finite domain or put table size".into());
    }
    let put = parse_put(put, sources.len())?;
    let first = sources.first().ok_or("unknown: empty lens source domain")?;
    let mut unique = BTreeSet::new();
    for source in &sources {
        if source.is_empty()
            || source.len() > 16
            || source.keys().any(|k| k.len() > 128)
            || !unique.insert(source)
            || !first.keys().eq(source.keys())
        {
            return Err(
                "unknown: source domain must contain unique, same-shaped Boolean records".into(),
            );
        }
    }
    let map = mapping
        .maps
        .iter()
        .find(|m| m.id == map)
        .ok_or("unknown map")?;
    if map.when.is_some() || map.source.nested_in.is_some() {
        return Err("unknown: guarded or nested lens".into());
    }
    if let Some(schema) = source_schema {
        check_source_schema(schema, &map.source.dataset, first)?;
    }
    let rule = map
        .properties
        .iter()
        .find(|p| p.property.as_str() == property)
        .ok_or("unknown property projection")?;
    if rule.nested.is_some() {
        return Err("unknown: unsupported nested Get".into());
    }
    let admitted = crate::core_expr::admit_program_standalone(&rule.value, 1024)
        .map_err(|e| format!("unknown: Get outside bounded Core profile: {e}"))?;
    let get = sources
        .iter()
        .map(|source| {
            let input = Value::object(source.iter().map(|(k, &v)| (k.clone(), Value::Bool(v))));
            let (res, _) = crate::core_expr::eval_core_with_expr_context(
                &admitted,
                &Value::object([("input", input)]),
            )
            .map_err(|e| format!("unknown: {e}"))?;
            match res {
                Value::Bool(v) => Ok(v),
                Value::Null
                | Value::Number(_)
                | Value::String(_)
                | Value::Array(_)
                | Value::Object(_) => Err("unknown: Get must produce a Boolean".into()),
            }
        })
        .collect::<Result<Vec<_>, String>>()?;
    let lens = AdmittedLens { sources, get, put };
    decision::check_laws(&lens.sources, &lens.get, &lens.put).map_err(refusal)?;
    Ok(Some(lens))
}

fn parse_put(put: Vec<[String; 2]>, source_states: usize) -> Result<Vec<[usize; 2]>, String> {
    let parse_idx = |s: &str| s.parse::<usize>().map_err(|_error| "unknown: put index");
    let put = put
        .into_iter()
        .map(|[no, yes]| Ok([parse_idx(&no)?, parse_idx(&yes)?]))
        .collect::<Result<Vec<_>, String>>()?;
    if put.iter().flatten().any(|&i| i >= source_states) {
        return Err("unknown put-back".into());
    }
    Ok(put)
}

fn check_source_schema(
    schema: &SourceSchemaIr,
    dataset: &str,
    declared: &BTreeMap<String, bool>,
) -> Result<(), String> {
    let fields = super::input_fields(schema, dataset)
        .ok_or("unknown: lens source dataset is not declared")?;
    for (field, ty) in &fields {
        if !declared.contains_key(field) {
            return Err(format!("unknown: lens source field {field:?} is missing"));
        }
        if *ty != Type::Bool {
            return Err(format!(
                "unknown: lens source field {field:?} requires {ty:?}, declared required Boolean"
            ));
        }
    }
    if let Some(field) = declared.keys().find(|f| !fields.contains_key(*f)) {
        return Err(format!(
            "unknown: lens source field {field:?} is undeclared"
        ));
    }
    Ok(())
}

/// MAP-ENUM-TEXT-1: a property rule into an enum may produce free source text.
pub(super) fn enum_text_admitted(
    program: &CoreProgram,
    env: &norn_expr::ZenTypeEnv,
    ty: &Type,
) -> bool {
    let text = if let Type::Enum { .. } = ty {
        Type::text()
    } else if let Type::Optional(inner) = ty
        && let Type::Enum { .. } = **inner
    {
        Type::text().optional()
    } else {
        return false;
    };
    let Ok(admitted) = crate::core_expr::admit_program_against_env(
        program,
        env,
        &text,
        crate::core_expr::DEFAULT_CORE_BUDGET,
    ) else {
        return false;
    };
    if let norn_core::Abs::Opt { inner, .. } = admitted.range() {
        matches!(inner.as_ref(), norn_core::Abs::Text { .. })
    } else {
        matches!(admitted.range(), norn_core::Abs::Text { .. })
    }
}

/// MAP-ENUM-TEXT-1 at runtime: text reaches an enum only as one of its values.
pub(super) fn enum_member(text: &str, ty: &Type) -> Result<(), String> {
    if let Type::Enum { values } = ty
        && !values.iter().any(|v| v == text)
    {
        return Err(format!("{text:?} is not one of {}", values.join(", ")));
    }
    Ok(())
}
