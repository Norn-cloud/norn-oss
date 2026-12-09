//! The shared exact closed-schema validator.

use std::collections::{BTreeMap, BTreeSet};

pub(crate) use crate::schema::Schema;
use norn_ir::{RuntimeObject, RuntimeValue};

pub(crate) fn project_slice_extensions(
    schema: &Schema,
    slice: &mut RuntimeObject,
    is_extension: impl Fn(&str, &str) -> bool,
) {
    let Some(bindings) = schema.properties() else {
        return;
    };
    for (binding, value) in slice {
        if let Some(schema) = bindings.get(binding) {
            project_record(schema, value, |name| is_extension(binding, name));
        }
    }
}

/// Project every declared slice binding record down to the exact closed set of
/// properties declared by `schema`, discarding any undeclared properties loaded
/// solely for action preconditions.
pub(crate) fn project_slice_to_schema(schema: &Schema, slice: &mut RuntimeObject) {
    let Some(bindings) = schema.properties() else {
        return;
    };
    for (binding, value) in slice {
        if let Some(entry_schema) = bindings.get(binding) {
            project_record(entry_schema, value, |_| true);
        }
    }
}

/// Return the declared property names for each binding in `schema`. A binding
/// whose schema is not a closed object struct maps to `None` (fails closed).
pub(crate) fn declared_slice_properties(
    schema: &Schema,
) -> Option<BTreeMap<String, Option<BTreeSet<String>>>> {
    let bindings = schema.properties()?;
    let mut out = BTreeMap::new();
    for (binding, entry_schema) in bindings {
        let inner = match entry_schema {
            Schema::Nullable(inner) => inner.as_ref(),
            other @ (Schema::Object { .. }
            | Schema::Array(_)
            | Schema::String(_)
            | Schema::Integer
            | Schema::Number
            | Schema::Decimal(_)
            | Schema::Boolean
            | Schema::Null
            | Schema::Json) => other,
        };
        let props = inner
            .properties()
            .map(|map| map.keys().cloned().collect::<BTreeSet<String>>());
        out.insert(binding.clone(), props);
    }
    Some(out)
}

fn project_record(schema: &Schema, value: &mut RuntimeValue, is_extension: impl Fn(&str) -> bool) {
    let schema = if let Schema::Nullable(inner) = schema {
        inner
    } else {
        schema
    };
    if let (Some(declared), RuntimeValue::Object(record)) = (schema.properties(), value) {
        record.retain(|name, _| declared.contains_key(name) || !is_extension(name));
    }
}

impl super::AdmittedDecision {
    /// Omit undeclared extension properties from captured slice records.
    /// The caller identifies extension properties from the admitted definitions.
    pub fn project_slice_extensions(
        &self,
        slice: &mut RuntimeObject,
        is_extension: impl Fn(&str, &str) -> bool,
    ) {
        project_slice_extensions(&self.slice_schema, slice, is_extension);
    }

    /// Project captured slice records down to the closed property set declared
    /// in this decision's `slice` schema.
    pub fn project_slice_to_schema(&self, slice: &mut RuntimeObject) {
        project_slice_to_schema(&self.slice_schema, slice);
    }

    /// Exact closed property sets declared for each slice binding in this
    /// decision's `slice` schema (`None` for non-object / opaque bindings).
    #[must_use]
    pub fn declared_slice_properties(&self) -> Option<BTreeMap<String, Option<BTreeSet<String>>>> {
        declared_slice_properties(&self.slice_schema)
    }
}
