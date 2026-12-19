use super::{body, fail, parse};
use crate::Violation;
use std::path::Path;
use syn::visit::{self, Visit};

fn same_body(file: &syn::File, name: &'static str, expected: &str) -> bool {
    let Some(actual) = body(file, name) else {
        return false;
    };
    syn::parse_str::<syn::Block>(expected).is_ok_and(|wanted| wanted == *actual)
}

fn same_item(file: &syn::File, expected: &str, name: &str) -> bool {
    let Ok(expected) = syn::parse_file(expected) else {
        return false;
    };
    let Some(wanted) = expected.items.first() else {
        return false;
    };
    let mut actual = file.items.iter().filter(|item| {
        matches!(item, syn::Item::Struct(item) if item.ident == name)
            || matches!(item, syn::Item::Type(item) if item.ident == name)
    });
    matches!((actual.next(), actual.next()), (Some(actual), None) if actual == wanted)
}

fn row_identity(file: &syn::File) -> bool {
    same_item(
        file,
        "pub(crate) struct RowIdentity { pub(crate) object_type: String, pub(crate) id: String, pub(crate) scope: String, }",
        "RowIdentity",
    )
}

fn row_values(file: &syn::File) -> bool {
    same_item(
        file,
        "pub(crate) struct RowValues { pub(crate) version: u64, pub(crate) values: BTreeMap<String, norn_ir::RuntimeValue>, }",
        "RowValues",
    )
}

fn observed_alias(file: &syn::File) -> bool {
    same_item(
        file,
        "pub(crate) type ObservedRow = Disclosure<RowIdentity, RowValues, BTreeMap<String, Vec<String>>>;",
        "ObservedRow",
    )
}

fn disclosure_collector(file: &syn::File) -> bool {
    body(file, "disclose_reversed_rows").is_some()
}

fn with_values(file: &syn::File) -> bool {
    same_body(
        file,
        "with_values",
        "{ ObjectRecord { object_type: self.object_type, id: self.id, scope: self.scope, version: data.version, values: data.values, } }",
    )
}

fn sources_for_every_row(file: &syn::File) -> bool {
    same_body(
        file,
        "rows_with_sources",
        r#"{
        let rows = rows.map_err(Refusal::host)?;
        let sources = reader
            .run_question_sources_batch(MAIN_WORLD, &rows.iter().collect::<Vec<_>>())
            .map_err(Refusal::host)?;
        if sources.len() != rows.len() {
            return Err(Refusal::host(norn_cell::CellError::OutOfRange(
                "grid source batch",
            )));
        }
        Ok(rows.into_iter().zip(sources).collect())
    }"#,
    )
}

fn held_rows(file: &syn::File) -> bool {
    same_body(
        file,
        "held_marked_disclosed",
        r#"{
        locked_store(host, access, start, |store, reader| {
            let records = seen.iter().map(|(_, row)| row).collect::<Vec<_>>();
            let held = reader
                .observations_quarantined_batch(MAIN_WORLD, &records)
                .map_err(Refusal::host)?;
            let catalog = host.marking_catalog(reader)?;
            let markings = reader
                .effective_markings_batch(MAIN_WORLD, &records)
                .map_err(Refusal::host)?;
            let disclosed = disclosed_batch(host, store, actor, &catalog, &records);
            if [held.len(), markings.len(), disclosed.len()]
                .into_iter()
                .any(|n| n != seen.len())
            {
                return Err(Refusal::host(norn_cell::CellError::OutOfRange(
                    "grid metadata batch",
                )));
            }
            let candidates = seen
                .into_iter()
                .rev()
                .zip(held.into_iter().rev())
                .zip(markings.into_iter().rev())
                .zip(disclosed.into_iter().rev())
                .map(|((((values, row), held), marks), occurrence)| {
                    let norn_cell::ObjectRecord {
                        object_type,
                        id,
                        scope,
                        version,
                        values: row_values,
                    } = row;
                    let identity = RowIdentity {
                        object_type,
                        id,
                        scope,
                    };
                    let row_values = RowValues {
                        version,
                        values: row_values,
                    };
                    (grant(occurrence, values), held, identity, row_values, marks)
                })
                .collect();
            let rows = disclose_reversed_rows(candidates);
            Ok(RowDisclosures { rows, catalog })
        })
    }"#,
    )
}

fn queried_withheld(file: &syn::File) -> bool {
    same_body(
        file,
        "to_queried",
        r"{
        let inner = match self {
            Self::Withheld(identity) => NornQueriedRecord {
                object_type: identity.object_type.clone(),
                id: identity.id.clone(),
                scope: identity.scope.clone(),
                version: None,
                values: None,
                withheld: true,
                withheld_properties: Vec::new(),
                masked: BTreeMap::new(),
            },
            Self::Projected { row, projected } => NornQueriedRecord {
                object_type: row.object_type.clone(),
                id: row.id.clone(),
                scope: row.scope.clone(),
                version: Some(row.version),
                values: Some(row.values.clone()),
                withheld: false,
                withheld_properties: projected.withheld.clone(),
                masked: projected.masked.clone(),
            },
        };
        DisclosedQueriedObject { inner }
    }",
    )
}

fn projected_reader(file: &syn::File, name: &'static str, expected: &str) -> bool {
    let Ok(wanted) = syn::parse_str::<syn::Stmt>(expected) else {
        return false;
    };
    body(file, name).is_some_and(|block| block.stmts.contains(&wanted))
}

struct ProjectedScan {
    found: bool,
}

impl<'ast> Visit<'ast> for ProjectedScan {
    fn visit_expr_for_loop(&mut self, node: &'ast syn::ExprForLoop) {
        let expected = r"for observed in checked.rows {
            let ObservedRow::Projected(identity, values, markings) = observed else {
                continue;
            };
            row_keys.push((identity.id, values.version));
            rows.push((values.values, Some(markings)));
            if rows.len() > max {
                return Ok(ViewScan {
                    rows,
                    row_keys,
                    exhausted: false,
                    version: start.map_or(0, |(version, _)| version),
                    revision: revision.flatten(),
                });
            }
        }";
        self.found |=
            syn::parse_str::<syn::ExprForLoop>(expected).is_ok_and(|wanted| wanted == *node);
        visit::visit_expr_for_loop(self, node);
    }
}

fn projected_scan(file: &syn::File) -> bool {
    let Some(block) = body(file, "scan_view_rows") else {
        return false;
    };
    let mut scan = ProjectedScan { found: false };
    scan.visit_block(block);
    scan.found
}

fn queried_reader(file: &syn::File) -> bool {
    same_body(
        file,
        "get_queried_object",
        r"{
        let (_epoch, actor) = collection(host, scope, actor, object_type, access)?;
        let (observed, catalog) = observed_object(host, access, &actor, object_type, id)?;
        project_listed_row(host, &actor, &catalog, observed)
            .map(|listed| listed.to_queried())
            .ok_or_else(not_found)
    }",
    )
}

fn authorized_sources(block: &syn::Block) -> bool {
    let contract = "{
        rows.into_iter()
            .filter_map(|(row, sources)| {
                let (pop, vals) = cache.decide(host, access, actor, &row);
                if !pop { return None; }
                let source_pop = question_sources_permitted(host, access, actor, &sources, Population);
                if !source_pop { return None; }
                let source_values =
                    vals && question_sources_permitted(host, access, actor, &sources, Values);
                match compose(grant(pop, vals), grant(source_pop, source_values)) {
                    Grant::Hidden => None,
                    Grant::Population => Some((false, row)),
                    Grant::Values => Some((true, row)),
                }
            })
            .collect()
    }";
    syn::parse_str::<syn::Block>(contract).is_ok_and(|expected| block == &expected)
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let routes = parse(root, "crates/norn-api/src/object_routes.rs")?;
    if !sources_for_every_row(&routes)
        || !body(&routes, "grid_visibility_cached").is_some_and(authorized_sources)
    {
        fail(
            findings,
            "grid source grant",
            "each returned row must intersect row and source population and value grants",
        );
    }
    if !row_identity(&routes)
        || !row_values(&routes)
        || !observed_alias(&routes)
        || !disclosure_collector(&parse(
            root,
            "crates/norn-api/src/privacy/row_visibility.rs",
        )?)
        || !with_values(&routes)
        || !held_rows(&routes)
    {
        fail(
            findings,
            "typed row disclosure",
            "withheld results must carry only identity while projected results bind identity, values and markings",
        );
    }
    let project = parse(root, "crates/norn-api/src/privacy/disclosure.rs")?;
    if !queried_withheld(&project) {
        fail(
            findings,
            "withheld row serialization",
            "withheld rows must serialize without version, values, masking or field marking data",
        );
    }
    let privacy = parse(root, "crates/norn-api/src/privacy.rs")?;
    let view = parse(root, "crates/norn-api/src/view_routes.rs")?;
    if !projected_reader(
        &routes,
        "get_object",
        "let ObservedRow::Projected(identity, values, markings) = observed else { return Err(not_found()); };",
    ) || !projected_reader(
        &privacy,
        "reveal",
        "let crate::object_routes::ObservedRow::Projected(identity, values, markings) = observed else { return Err(crate::object_routes::not_found()); };",
    ) || !projected_scan(&view)
    {
        fail(
            findings,
            "projected row consumers",
            "value reads, reveal and aggregate inputs must accept only projected rows",
        );
    }
    if !queried_reader(&routes) {
        fail(
            findings,
            "withheld row query",
            "query reads must carry the typed disclosure into the sealed serializer",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::parsed;
    use super::{
        authorized_sources, body, disclosure_collector, held_rows, observed_alias,
        projected_reader, projected_scan, queried_reader, queried_withheld, row_identity,
        row_values, with_values,
    };

    #[test]
    fn grid_permission_is_bound_to_the_actual_row_and_sources() {
        let source = include_str!("../../../../../../crates/norn-api/src/object_routes.rs");
        let matches = |s: &str| {
            let code = parsed(s);
            super::sources_for_every_row(&code)
                && body(&code, "grid_visibility_cached").is_some_and(authorized_sources)
        };
        assert!(matches(source));
        for (old, new) in [
            ("sources.len() != rows.len()", "false"),
            ("zip(sources)", "zip(sources.into_iter().rev())"),
            ("actor, &sources, Population", "actor, &sources, Values"),
            ("actor, &sources, Values", "actor, &[], Values"),
            (
                "compose(grant(pop, vals), grant(source_pop, source_values))",
                "compose(grant(pop, vals), grant(true, true))",
            ),
            (
                "Grant::Population => Some((false, row))",
                "Grant::Population => Some((true, row))",
            ),
            (
                "Grant::Hidden => None",
                "Grant::Hidden => Some((false, row))",
            ),
        ] {
            assert!(!matches(&source.replace(old, new)), "{old}");
        }
    }

    #[test]
    fn typed_handoff_binds_the_actual_batch_and_result() {
        let source = include_str!("../../../../../../crates/norn-api/src/object_routes.rs");
        let routes = parsed(source);
        assert!(row_identity(&routes));
        assert!(row_values(&routes));
        assert!(observed_alias(&routes));
        assert!(with_values(&routes));
        assert!(held_rows(&routes));
        let collector = parsed(include_str!(
            "../../../../../../crates/norn-api/src/privacy/row_visibility.rs"
        ));
        assert!(disclosure_collector(&collector));
        for (old, new) in [
            ("grant(occurrence, values)", "grant(values, occurrence)"),
            (
                "let row_values = RowValues {",
                "let row_values = OtherValues {",
            ),
            (
                ".zip(disclosed.into_iter().rev())",
                ".zip(markings.into_iter().rev())",
            ),
            (
                ".zip(held.into_iter().rev())",
                ".zip(markings.into_iter().rev())",
            ),
            (".zip(markings.into_iter().rev())", ".zip(markings)"),
            (
                "let rows = disclose_reversed_rows(candidates);",
                "let rows = candidates;",
            ),
            (
                "(grant(occurrence, values), held, identity, row_values, marks)",
                "(grant(occurrence, values), held, row_values, identity, marks)",
            ),
            (
                "if [held.len(), markings.len(), disclosed.len()]",
                "if [held.len(), markings.len()]",
            ),
            (
                "Ok(RowDisclosures { rows, catalog })",
                "Ok(RowDisclosures { rows: Vec::new(), catalog })",
            ),
        ] {
            assert!(!held_rows(&parsed(&source.replace(old, new))), "{old}");
        }
        assert!(!disclosure_collector(&parsed("fn disclose_rows() {}")));
        assert!(!row_identity(&parsed(
            &source.replace("pub(crate) id: String", "id: String")
        )));
        assert!(!row_values(&parsed(
            &source.replace("version: u64", "version: u32")
        )));
        assert!(!observed_alias(&parsed(
            &source.replace("Disclosure<RowIdentity", "Disclosure<RowValues")
        )));
    }

    #[test]
    fn withheld_rows_serialize_only_identity() {
        let source = include_str!("../../../../../../crates/norn-api/src/privacy/disclosure.rs");
        assert!(queried_withheld(&parsed(source)));
        for (old, new) in [
            ("version: None,", "version: Some(identity.version),"),
            ("values: None,", "values: Some(identity.values),"),
            ("withheld: true,", "withheld: false,"),
            ("masked: BTreeMap::new(),", "masked: identity.masked,"),
        ] {
            assert!(
                !queried_withheld(&parsed(&source.replace(old, new))),
                "{old}"
            );
        }
    }

    #[test]
    fn direct_value_consumers_require_projected_rows() {
        let routes = parsed(include_str!(
            "../../../../../../crates/norn-api/src/object_routes.rs"
        ));
        let privacy = parsed(include_str!(
            "../../../../../../crates/norn-api/src/privacy.rs"
        ));
        let view = parsed(include_str!(
            "../../../../../../crates/norn-api/src/view_routes.rs"
        ));
        assert!(projected_reader(
            &routes,
            "get_object",
            "let ObservedRow::Projected(identity, values, markings) = observed else { return Err(not_found()); };",
        ));
        assert!(projected_reader(
            &privacy,
            "reveal",
            "let crate::object_routes::ObservedRow::Projected(identity, values, markings) = observed else { return Err(crate::object_routes::not_found()); };",
        ));
        assert!(projected_scan(&view));
        assert!(queried_reader(&routes));
    }
}
