//! Pure sparse vendor-pack and tenant discovery admission. These checks do not
//! authenticate discovery: the server must obtain it from its own perform edge.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use norn_ir::mapping::{EntitlementConditionMap, EntitlementMap, MappingIr, VendorMappingContract};
use norn_ir::source_schema::{ConstraintKind, SourceConstraint, SourceSchemaIr};

use crate::{Diagnostic, Span};

/// Explicit generic registry qualification, with no vendor parity claim.
pub const GENERIC_MAPPING_SLOT: &str = "norn.mapping.generic/1.0.0";

/// Reserved typed extension for exact vendor qualification.
pub const VENDOR_MAPPING_SLOT: &str = "norn.mapping.vendor/1.0.0";

static API_REVISION: LazyLock<Option<regex_lite::Regex>> = LazyLock::new(|| {
    regex_lite::Regex::new(r"^([0-9]{4}-(0[1-9]|1[0-2])|v[1-9][0-9]*\.[0-9]+)$").ok()
});

/// Decode qualification without treating absent generic qualification as parity.
///
/// # Errors
/// A reserved extension is malformed or names an unsupported contract version.
pub fn vendor_contract(mapping: &MappingIr) -> Result<Option<VendorMappingContract>, String> {
    let Some(ext) = &mapping.extensions else {
        return Ok(None);
    };
    if ext.keys().any(|k| {
        (k.starts_with("norn.mapping.vendor/") && k != VENDOR_MAPPING_SLOT)
            || (k.starts_with("norn.mapping.generic/") && k != GENERIC_MAPPING_SLOT)
    }) {
        return Err("unsupported vendor mapping contract version".into());
    }
    if ext.contains_key(VENDOR_MAPPING_SLOT) && ext.contains_key(GENERIC_MAPPING_SLOT) {
        return Err("mapping cannot be both generic and vendor-qualified".into());
    }
    if let Some(v) = ext.get(GENERIC_MAPPING_SLOT) {
        serde_json::to_value(v)
            .and_then(serde_json::from_value::<norn_ir::mapping::GenericMappingContract>)
            .map_err(|e| e.to_string())?;
    }
    ext.get(VENDOR_MAPPING_SLOT)
        .map(|v| {
            let val = serde_json::to_value(v).map_err(|e| e.to_string())?;
            serde_json::from_value(val).map_err(|e| format!("invalid vendor mapping contract: {e}"))
        })
        .transpose()
}

fn is_lower_hex(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn exact_version(v: &str) -> bool {
    super::set::SEMVER.as_ref().is_some_and(|p| p.is_match(v))
        || API_REVISION.as_ref().is_some_and(|p| p.is_match(v))
        || ([40, 64].contains(&v.len()) && is_lower_hex(v))
}

fn contract_valid(c: &VendorMappingContract) -> bool {
    !c.system.trim().is_empty()
        && !c.versions.is_empty()
        && c.versions.iter().all(|v| exact_version(v))
        && c.versions.iter().collect::<BTreeSet<_>>().len() == c.versions.len()
        && c.api_terms.uri.starts_with("https://")
        && c.api_terms.sha256.len() == 64
        && is_lower_hex(&c.api_terms.sha256)
}

type Fields = BTreeSet<(String, String)>;

fn reads(
    fields: &mut Fields,
    dataset: &str,
    program: &norn_ir::v2::core::CoreProgram,
) -> Result<(), String> {
    let read = crate::core_expr::program_reads(program, "input");
    if read.whole_root {
        return Err("vendor mappings must name source fields explicitly".into());
    }
    fields.extend(read.fields.into_iter().map(|f| (dataset.to_owned(), f)));
    Ok(())
}

fn relationship_fields(
    fields: &mut Fields,
    schema: &SourceSchemaIr,
    child: &str,
    parent: &str,
    collection: &str,
) {
    for c in &schema.constraints {
        if c.kind == ConstraintKind::ParentChild
            && c.dataset == child
            && c.collection.as_deref() == Some(collection)
            && c.target.as_ref().is_some_and(|t| t.dataset == parent)
        {
            fields.extend(c.fields.iter().map(|f| (child.to_owned(), f.clone())));
            if let Some(t) = &c.target {
                fields.extend(t.fields.iter().map(|f| (parent.to_owned(), f.clone())));
            }
        }
    }
}

fn used_fields(mapping: &MappingIr, schema: &SourceSchemaIr) -> Result<Fields, String> {
    let mut fields = Fields::new();
    for map in &mapping.maps {
        let ds = map.source.dataset.as_str();
        for expr in std::iter::once(&map.subject)
            .chain(std::iter::once(&map.source_record))
            .chain(map.when.iter())
            .chain(map.links.iter().map(|l| &l.key))
            .chain(
                map.lifecycles
                    .iter()
                    .flat_map(|l| l.state.iter().chain(l.transition.iter())),
            )
        {
            reads(&mut fields, ds, expr)?;
        }
        if let Some(p) = &map.source.nested_in {
            fields.insert((p.dataset.clone(), p.field.clone()));
            relationship_fields(&mut fields, schema, ds, &p.dataset, &p.field);
        }
        for prop in &map.properties {
            if let Some(n) = &prop.nested {
                fields.insert((ds.to_owned(), n.field.clone()));
                relationship_fields(&mut fields, schema, &n.dataset, ds, &n.field);
                reads(&mut fields, &n.dataset, &prop.value)?;
                reads(&mut fields, &n.dataset, &n.predicate)?;
            } else {
                reads(&mut fields, ds, &prop.value)?;
            }
        }
    }
    for (index, map) in mapping.entitlements.iter().enumerate() {
        entitlement_fields(&mut fields, map, index)?;
    }
    Ok(fields)
}

fn entitlement_fields(
    fields: &mut Fields,
    map: &EntitlementMap,
    index: usize,
) -> Result<(), String> {
    let aliases: BTreeMap<&str, &str> =
        std::iter::once((map.source_alias.as_str(), map.source.dataset.as_str()))
            .chain(
                map.joins
                    .iter()
                    .map(|j| (j.alias.as_str(), j.dataset.as_str())),
            )
            .collect();
    let mut path = |alias: &str, field: &str| -> Result<(), String> {
        let ds = aliases
            .get(alias)
            .ok_or("unknown entitlement source alias")?;
        fields.insert(((*ds).to_owned(), field.to_owned()));
        Ok(())
    };
    path(&map.source_alias, &map.source_record)?;
    path(&map.source_alias, &map.source_version)?;
    path(&map.grantee.key.alias, &map.grantee.key.field)?;
    if let EntitlementConditionMap::LinkedRecord { target_key, .. } = &map.condition {
        path(&target_key.alias, &target_key.field)?;
    }
    for join in &map.joins {
        for key in &join.on {
            path(&key.left.alias, &key.left.field)?;
            path(&join.alias, &key.right)?;
        }
        for f in join.record_id.iter().chain(&join.version) {
            path(&join.alias, f)?;
        }
    }
    for (program, output, _) in super::entitlement::expressions(map, index) {
        let admitted = super::entitlement::admit_core(program, output, None)?;
        for read in admitted.read_types().keys() {
            let field = read.property.as_str();
            let mut matched = None;
            for (&alias, &ds) in &aliases {
                if let Some(name) = field.strip_prefix(alias).and_then(|r| r.strip_prefix('_'))
                    && matched.replace((ds, name)).is_some()
                {
                    return Err("ambiguous entitlement source field".into());
                }
            }
            let (ds, name) = matched.ok_or("ambiguous entitlement source field")?;
            fields.insert((ds.to_owned(), name.to_owned()));
        }
    }
    Ok(())
}

fn sparse(mapping: &MappingIr, schema: &SourceSchemaIr) -> Result<(), String> {
    if mapping.extensions.as_ref().is_some_and(|ext| {
        ext.keys()
            .any(|k| k != VENDOR_MAPPING_SLOT && k != norn_ir::mapping_evidence::EVIDENCE_SLOT)
    }) {
        return Err("vendor mapping packs cannot carry untyped extension payloads".into());
    }
    let used = used_fields(mapping, schema)?;
    let declared: Fields = schema
        .fields
        .iter()
        .map(|f| (f.dataset.clone(), f.name.clone()))
        .collect();
    if used != declared {
        return Err(
            "vendor source requirements must contain exactly the explicitly mapped fields".into(),
        );
    }
    let datasets: BTreeSet<&str> = used.iter().map(|(d, _)| d.as_str()).collect();
    let schema_ds: BTreeSet<&str> = schema.datasets.iter().map(|d| d.id.as_str()).collect();
    let has_extra = schema_ds != datasets
        || !schema.profiles.is_empty()
        || !schema.code_sets.is_empty()
        || !schema.lineage.is_empty()
        || schema.extensions.is_some()
        || schema.datasets.iter().any(|d| d.description.is_some())
        || schema.fields.iter().any(|f| f.description.is_some())
        || mapping.maps.iter().any(|m| !m.ignored_fields.is_empty())
        || schema
            .constraints
            .iter()
            .any(|c| c.kind == ConstraintKind::Check || c.expression.is_some());
    if has_extra {
        return Err("vendor mapping requirements cannot carry full schema metadata, profiles, code sets or ignored fields".into());
    }
    Ok(())
}

/// Validate the authored sparse requirements at ordinary checker admission.
#[must_use]
pub fn check_vendor_mapping(mapping: &MappingIr, schema: &SourceSchemaIr) -> Vec<Diagnostic> {
    let result = (|| {
        let Some(contract) = vendor_contract(mapping)? else {
            return Ok(());
        };
        if !contract_valid(&contract)
            || contract.system != schema.source.system
            || schema
                .source
                .version
                .as_ref()
                .is_some_and(|v| !contract.versions.contains(v))
        {
            return Err("invalid exact vendor versions, system or API-terms evidence".into());
        }
        sparse(mapping, schema)
    })();
    result
        .err()
        .into_iter()
        .map(|reason| {
            super::error(
                "mapping.vendor.invalid_contract",
                reason,
                Span::pointer("/extensions"),
            )
        })
        .collect()
}

fn same_constraint(a: &SourceConstraint, b: &SourceConstraint) -> bool {
    a.kind == b.kind
        && a.dataset == b.dataset
        && a.fields == b.fields
        && a.target == b.target
        && a.collection == b.collection
        && a.origin == b.origin
}

fn has_matching_constraint(
    by_ds: &BTreeMap<&str, Vec<&SourceConstraint>>,
    target: &SourceConstraint,
) -> bool {
    by_ds
        .get(target.dataset.as_str())
        .is_some_and(|list| list.iter().any(|c| same_constraint(c, target)))
}

fn all_fields_mapped(mapped: &BTreeSet<(&str, &str)>, dataset: &str, fields: &[String]) -> bool {
    fields
        .iter()
        .all(|f| mapped.contains(&(dataset, f.as_str())))
}

fn dataset_matches(
    disc: &BTreeMap<&str, Vec<&norn_ir::source_schema::SourceDataset>>,
    d: &norn_ir::source_schema::SourceDataset,
) -> bool {
    disc.get(d.id.as_str()).is_some_and(|list| {
        list.iter().any(|a| {
            a.native_name == d.native_name && a.namespace == d.namespace && a.kind == d.kind
        })
    })
}

fn field_matches(
    disc: &BTreeMap<(&str, &str), Vec<&norn_ir::source_schema::SourceField>>,
    f: &norn_ir::source_schema::SourceField,
) -> bool {
    disc.get(&(f.dataset.as_str(), f.name.as_str()))
        .is_some_and(|list| {
            list.iter().any(|a| {
                a.native_type == f.native_type
                    && a.type_candidate == f.type_candidate
                    && a.required == f.required
                    && a.markings == f.markings
            })
        })
}

/// Check trusted tenant discovery against every authored sparse requirement.
/// Extra fields remain in the tenant discovery and never enter the pack.
///
/// # Errors
/// Version, identity, type, nullability, cardinality or source identity differs.
pub fn validate_discovered_schema(
    mapping: &MappingIr,
    expected: &SourceSchemaIr,
    discovered: &SourceSchemaIr,
) -> Result<(), String> {
    let Some(contract) = vendor_contract(mapping)? else {
        return Ok(());
    };
    if !check_vendor_mapping(mapping, expected).is_empty() {
        return Err("invalid sparse vendor mapping contract".into());
    }
    if !crate::source_schema::check_source_schema(discovered).is_empty() {
        return Err("tenant discovery schema is malformed".into());
    }
    if discovered.source.system != expected.source.system
        || discovered.source.instance != expected.source.instance
    {
        return Err("tenant discovery belongs to another source".into());
    }
    if !discovered
        .source
        .version
        .as_ref()
        .is_some_and(|v| contract.versions.contains(v))
    {
        return Err("missing or unsupported exact vendor version".into());
    }
    let mut disc_ds: BTreeMap<&str, Vec<_>> = BTreeMap::new();
    for d in &discovered.datasets {
        disc_ds.entry(d.id.as_str()).or_default().push(d);
    }
    for d in &expected.datasets {
        if !dataset_matches(&disc_ds, d) {
            return Err(format!(
                "mapped dataset {} changed identity or cardinality",
                d.id
            ));
        }
    }
    let mut disc_fields: BTreeMap<(&str, &str), Vec<_>> = BTreeMap::new();
    for f in &discovered.fields {
        disc_fields
            .entry((f.dataset.as_str(), f.name.as_str()))
            .or_default()
            .push(f);
    }
    for f in &expected.fields {
        if !field_matches(&disc_fields, f) {
            return Err(format!(
                "mapped field {}.{} is missing or incompatible",
                f.dataset, f.name
            ));
        }
    }
    let mut disc_c: BTreeMap<&str, Vec<&SourceConstraint>> = BTreeMap::new();
    for c in &discovered.constraints {
        disc_c.entry(c.dataset.as_str()).or_default().push(c);
    }
    let mut exp_c: BTreeMap<&str, Vec<&SourceConstraint>> = BTreeMap::new();
    for c in &expected.constraints {
        exp_c.entry(c.dataset.as_str()).or_default().push(c);
        if !has_matching_constraint(&disc_c, c) {
            return Err(format!("mapped identity or relationship {} changed", c.id));
        }
    }
    let mapped: BTreeSet<(&str, &str)> = expected
        .fields
        .iter()
        .map(|f| (f.dataset.as_str(), f.name.as_str()))
        .collect();
    for actual in &discovered.constraints {
        if all_fields_mapped(&mapped, &actual.dataset, &actual.fields)
            && !has_matching_constraint(&exp_c, actual)
        {
            return Err("mapped field identity or relationship constraints changed".into());
        }
    }
    Ok(())
}
