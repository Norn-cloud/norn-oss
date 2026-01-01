//! HOST-READ-7: `GET /v1/objects/{type}:facets`, the exact count of each value
//! of a concept's categorical properties over the caller's authorized
//! snapshot, narrowed by the same filter a grid query takes.
//!
//! The rows counted are the rows a grid query with that filter would list: the
//! collection gate first, then each row on its own (D67). A row whose values
//! are withheld is never counted, and quarantined rows are left out, as on a
//! page. Counts are exact over the rows read; past the visible-row scan bound
//! the facets cover the rows read and say `lowerBound`: each count is then
//! exactly what the scanned rows hold, so never more than the true count, and
//! never an estimate or an extrapolation.

use std::{
    collections::HashMap,
    fmt::{self, Write as _},
};

use norn_cell::engine::SqlEngine;
use norn_ir::RuntimeValue;
use serde::Serialize;
use utoipa::ToSchema;
use utoipa::openapi::schema::{Object, Schema, SchemaType};

use crate::{
    host::DevHost,
    object_profile::kind_of,
    object_query::{self, ObjectQueryParams},
    object_routes::{MAX_QUERY_SCAN, ObjectAccess, collection, not_found, scan_listed},
    refusal::Refusal,
    scope::ScopeQuery,
};

/// Most values one facet names; the rows holding the others are counted together.
pub const MAX_FACET_VALUES: usize = 20;

/// A text value longer than this is prose (a message, a note), not a category.
pub const MAX_CATEGORY_CHARS: usize = 64;

/// The raw query string fields of `GET /v1/objects/{type}:facets`.
#[derive(Debug, Default, Clone, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ObjectFacetParams {
    /// The properties to count, comma separated: each a text, choice or
    /// yes/no property of the type. Every such property when absent.
    #[param(nullable = false, example = "status,unit")]
    pub properties: Option<String>,
    /// The grid query's filter (`{"all":[clause, ...]}`), with its rules: the
    /// facets count the rows a page with this filter lists.
    #[param(nullable = false)]
    pub filter: Option<String>,
}

/// The exact value counts of a concept's categorical properties.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornObjectFacets {
    /// The concept counted; rows may be of its subtypes.
    pub object_type: String,
    /// Rows counted: readable, not held back, and matching the filter.
    pub rows: u64,
    /// Rows the caller may know exist but whose values are withheld; none is
    /// counted, and none matches a filter.
    pub withheld_rows: u64,
    /// Rows held back by source disputes or open quarantining findings.
    pub quarantined_rows: u64,
    /// True when the scan bound was reached: every count (`rows`, each value,
    /// `otherRows`, `nulls`) is exact over the rows scanned, and so at most the
    /// true count.
    pub lower_bound: bool,
    /// The visible-row scan bound.
    pub scan_limit: u64,
    /// One facet per property asked for, in the order asked (the order the
    /// cell's model lists the type's properties when none was named).
    pub facets: Vec<NornFacet>,
}

/// One property's values and how many counted rows hold each.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornFacet {
    /// The property id.
    pub property: String,
    /// Its values, most rows first (ties in value order), at most
    /// [`MAX_FACET_VALUES`].
    pub values: Vec<NornFacetValue>,
    /// Counted rows holding a value not listed.
    pub other_rows: u64,
    /// Counted rows without a value.
    pub nulls: u64,
}

/// One value and the counted rows that hold it.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornFacetValue {
    #[schema(schema_with = value_schema)]
    /// The value as stored: text or a yes/no.
    pub value: RuntimeValue,
    /// Counted rows holding it.
    pub count: u64,
}

fn value_schema() -> Schema {
    let mut schema = Object::with_type(SchemaType::AnyValue);
    schema.description = Some("A stored value: text or a boolean.".to_owned());
    Schema::Object(schema)
}

fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// Group borrowed values from the disclosed projection without formatting or
/// cloning each row's value. The same counts identify default free-text facets.
#[derive(Default)]
struct FacetCounts<'a> {
    values: HashMap<&'a RuntimeValue, u64>,
    nulls: u64,
    present: usize,
    long_text: bool,
}

impl<'a> FacetCounts<'a> {
    fn add(&mut self, value: Option<&'a RuntimeValue>, by_name: bool) {
        if !by_name
            && let Some(RuntimeValue::String(text)) = value
            && text
                .chars()
                .take(MAX_CATEGORY_CHARS.saturating_add(1))
                .count()
                > MAX_CATEGORY_CHARS
        {
            self.long_text = true;
        }
        if self.long_text {
            return;
        }
        match value {
            None | Some(RuntimeValue::Null) => self.nulls = self.nulls.saturating_add(1),
            Some(value) => {
                self.present = self.present.saturating_add(1);
                let count = self.values.entry(value).or_default();
                *count = count.saturating_add(1);
            }
        }
    }

    /// Omit default facets that would only enumerate unique values or prose.
    fn free_text(&self) -> bool {
        self.long_text || (self.present >= 3 && self.values.len() == self.present)
    }

    fn finish(self, property: String) -> Result<NornFacet, fmt::Error> {
        // Preserve the historical Debug order for equal counts, including
        // escaped strings. One buffer holds the keys for all distinct values.
        let mut keys = String::new();
        let mut ordered = Vec::with_capacity(self.values.len());
        for (value, count) in self.values {
            let start = keys.len();
            write!(keys, "{value:?}")?;
            ordered.push((value, count, start..keys.len()));
        }
        ordered.sort_unstable_by(|(_, a, left), (_, b, right)| {
            b.cmp(a)
                .then_with(|| keys.get(left.clone()).cmp(&keys.get(right.clone())))
        });
        let other_rows = ordered
            .iter()
            .skip(MAX_FACET_VALUES)
            .fold(0_u64, |sum, (_, n, _)| sum.saturating_add(*n));
        Ok(NornFacet {
            property,
            values: ordered
                .into_iter()
                .take(MAX_FACET_VALUES)
                .map(|(value, count, _)| NornFacetValue {
                    value: value.clone(),
                    count,
                })
                .collect(),
            other_rows,
            nulls: self.nulls,
        })
    }
}

/// HOST-READ-7: the exact value counts of `object_type`'s categorical
/// properties over the caller's authorized snapshot, narrowed by a filter.
///
/// # Errors
/// A denied gate (the opaque 403), an undeclared type (404), an invalid filter
/// or a property that is not a declared text, choice or yes/no property (400
/// `query.invalid`, every violation at its pointer), a commit while the
/// snapshot was read (409 `object.snapshot_moved`, retryable), or a host failure.
#[utoipa::path(get, path = "/v1/objects/{type}:facets", tag = "crate::object_routes", params(ScopeQuery, ObjectFacetParams, ("type" = String, Path, description = "The concept to count.")), responses((status = 200, description = "The value counts over the caller's authorized snapshot.", body = NornObjectFacets), (status = 400, description = "The request was refused as invalid (`query.invalid`): the filter does not hold, or a property is not a declared text, choice or yes/no property, with every violation as a diagnostic.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 404, description = "The request was refused: not found.", body = Refusal), (status = 409, description = "The snapshot moved while it was read; retry.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn get_object_facets<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    object_type: &str,
    params: &ObjectFacetParams,
    access: &dyn ObjectAccess,
) -> Result<NornObjectFacets, Refusal> {
    get_object_facets_within(
        host,
        (scope, actor),
        object_type,
        params,
        access,
        MAX_QUERY_SCAN,
    )
}

/// [`get_object_facets`] under a visible-row bound of `max_scan` instead of
/// [`MAX_QUERY_SCAN`]: the seam lets a test cross the bound without a
/// collection of ten thousand rows.
///
/// # Errors
/// As [`get_object_facets`].
#[doc(hidden)]
pub fn get_object_facets_within<E: SqlEngine>(
    host: &DevHost<E>,
    (scope, actor): (&ScopeQuery, Option<&str>),
    object_type: &str,
    params: &ObjectFacetParams,
    access: &dyn ObjectAccess,
    max_scan: usize,
) -> Result<NornObjectFacets, Refusal> {
    let (_epoch, actor) = collection(host, scope, actor, object_type, access)?;
    let properties =
        crate::object_routes::effective_properties(host, object_type)?.ok_or_else(not_found)?;
    let query = object_query::parse(
        &ObjectQueryParams {
            filter: params.filter.clone(),
            ..ObjectQueryParams::default()
        },
        &properties,
    )?;
    let categorical = |id: &str| {
        properties
            .iter()
            .any(|(name, kind)| name == id && matches!(kind_of(kind.as_ref()), "text" | "boolean"))
    };
    let by_name = params.properties.is_some();
    let asked: Vec<String> = match params.properties.as_deref() {
        None => properties
            .iter()
            .filter(|(name, _)| categorical(name))
            .map(|(name, _)| name.clone())
            .collect(),
        Some(list) => {
            let names: Vec<String> = list.split(',').map(|name| name.trim().to_owned()).collect();
            let violations: Vec<(&str, String, String)> = names
                .iter()
                .filter(|name| !categorical(name))
                .map(|name| {
                    (
                        "query.property_unknown",
                        format!("{name} is not a text, choice or yes/no property of {object_type}"),
                        "/properties".to_owned(),
                    )
                })
                .collect();
            if !violations.is_empty() {
                return Err(object_query::refused(violations));
            }
            names
        }
    };
    let scan = scan_listed(
        host,
        access,
        &actor,
        object_type,
        (None, usize::MAX, max_scan),
    )?;
    // A property asked for more than once is counted once; each occurrence
    // gets its finished facet, in the order asked.
    let mut unique: Vec<String> = Vec::new();
    let mut slots: HashMap<&str, usize> = HashMap::new();
    let order: Vec<usize> = asked
        .iter()
        .map(|property| {
            *slots.entry(property.as_str()).or_insert_with(|| {
                let slot = unique.len();
                unique.push(property.clone());
                slot
            })
        })
        .collect();
    let mut facets: Vec<_> = unique
        .into_iter()
        .map(|property| (property, FacetCounts::default()))
        .collect();
    let mut counted = 0_u64;
    let mut withheld = 0_u64;
    for listed in &scan.listed {
        let Some(values) = listed.comparable_values() else {
            withheld = withheld.saturating_add(1);
            continue;
        };
        if object_query::matches(&query.filter, Some(values)) {
            counted = counted.saturating_add(1);
            for (property, facet) in &mut facets {
                facet.add(values.get(property), by_name);
            }
        }
    }
    Ok(NornObjectFacets {
        object_type: object_type.to_owned(),
        rows: counted,
        withheld_rows: withheld,
        quarantined_rows: scan.quarantined,
        lower_bound: !scan.exhausted,
        scan_limit: count(max_scan),
        facets: {
            let finished = facets
                .into_iter()
                .map(|(property, facet)| {
                    (by_name || !facet.free_text())
                        .then(|| facet.finish(property).map_err(Refusal::host))
                        .transpose()
                })
                .collect::<Result<Vec<_>, _>>()?;
            order
                .into_iter()
                .filter_map(|slot| finished.get(slot).cloned().flatten())
                .collect()
        },
    })
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "facet assertions"
)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn row(status: Option<&str>) -> BTreeMap<String, RuntimeValue> {
        status
            .map(|status| (String::from("status"), RuntimeValue::String(status.into())))
            .into_iter()
            .collect()
    }

    proptest::proptest! {
        /// A property is free text exactly when it has a long value, or when three or more
        /// counted rows each hold a different value; any shared short value keeps it a category.
        #[test]
        fn free_text_is_long_or_one_value_per_row(values in proptest::collection::vec(proptest::option::of("[a-c]{1,2}"), 0..9), long in proptest::bool::ANY) {
            let mut rows: Vec<BTreeMap<String, RuntimeValue>> = values.iter().map(|value| row(value.as_deref())).collect();
            if long { rows.push(row(Some(&"x".repeat(MAX_CATEGORY_CHARS + 1)))); }
            let mut facet = FacetCounts::default();
            for values in &rows {
                facet.add(values.get("status"), false);
            }
            let present: Vec<&String> = values.iter().flatten().collect();
            let distinct: BTreeSet<&String> = present.iter().copied().collect();
            let expected = long || (rows.len() >= 3 && present.len() >= 3 && distinct.len() == present.len());
            proptest::prop_assert_eq!(facet.free_text(), expected);
        }
    }

    #[test]
    fn values_come_most_rows_first_ties_in_value_order_and_the_tail_is_counted_together()
    -> Result<(), fmt::Error> {
        let mut rows: Vec<BTreeMap<String, RuntimeValue>> = Vec::new();
        for (status, n) in [("open", 3), ("closed", 5), ("held", 3)] {
            rows.extend((0..n).map(|_| row(Some(status))));
        }
        // The wire tie order compares escaped Debug values (a newline is
        // after a quote escape, even though its raw byte sorts first).
        rows.extend([row(Some("\n")), row(Some("\""))]);
        rows.push(row(None));
        let mut facet = FacetCounts::default();
        for values in &rows {
            facet.add(values.get("status"), true);
        }
        let found = facet.finish("status".to_owned())?;
        let names: Vec<(String, u64)> = found
            .values
            .iter()
            .map(|v| (format!("{:?}", v.value), v.count))
            .collect();
        assert_eq!(names[0].1, 5);
        assert!(names[1].0 < names[2].0, "ties keep value order: {names:?}");
        assert_eq!(found.values[3].value, RuntimeValue::String("\"".to_owned()));
        assert_eq!(found.values[4].value, RuntimeValue::String("\n".to_owned()));
        assert_eq!(found.nulls, 1);
        assert_eq!(found.other_rows, 0);

        let many: Vec<BTreeMap<String, RuntimeValue>> = (0..MAX_FACET_VALUES + 3)
            .map(|n| row(Some(&format!("v{n:03}"))))
            .collect();
        let mut facet = FacetCounts::default();
        for values in &many {
            facet.add(values.get("status"), true);
        }
        let found = facet.finish("status".to_owned())?;
        assert_eq!(found.values.len(), MAX_FACET_VALUES);
        assert_eq!(found.other_rows, 3);
        Ok(())
    }
}
