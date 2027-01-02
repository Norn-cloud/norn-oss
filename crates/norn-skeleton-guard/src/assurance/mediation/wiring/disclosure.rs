use super::{body, fail, has_call, parse, same_body};
use crate::Violation;
use std::path::Path;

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
        "#[cfg_attr(verus_keep_ghost, verus_verify)] pub(crate) struct RowIdentity { pub(crate) object_type: String, pub(crate) id: String, pub(crate) scope: String, }",
        "RowIdentity",
    )
}

fn row_values(file: &syn::File) -> bool {
    same_item(
        file,
        "#[cfg_attr(verus_keep_ghost, verus_verify)] pub(crate) struct RowValues<V> { pub(crate) version: u64, pub(crate) values: V, }",
        "RowValues",
    )
}

fn observed_alias(file: &syn::File) -> bool {
    same_item(
        file,
        "pub(crate) type ObservedRow = Disclosure<RowIdentity, RowValues, ReadMarkings>;",
        "ObservedRow",
    )
}

fn disclosure_collector(file: &syn::File) -> bool {
    [
        "disclose_reversed_rows",
        "disclose_matching_rows",
        "bind_row",
    ]
    .into_iter()
    .all(|name| body(file, name).is_some())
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
        r"{
        reader
            .run_question_sources_batch(MAIN_WORLD, rows.map_err(Refusal::host)?)
            .map_err(Refusal::host)
    }",
    )
}

fn held_rows(file: &syn::File) -> bool {
    same_body(
        file,
        "held_marked_disclosed",
        r#"{
        locked_store(host, access, start, |store, reader| {
            let records = seen.iter().map(|(_, row)| row).collect::<Vec<_>>();
            let catalog = host.marking_catalog(reader)?;
            let evidence = disclosed_batch(host, store, actor, &catalog, ceiling, &records)?;
            let pending = seen
                .into_iter()
                .map(|(values, row)| {
                    let identity = RowIdentity {
                        object_type: row.object_type,
                        id: row.id,
                        scope: row.scope,
                    };
                    let payload = RowValues {
                        version: row.version,
                        values: row.values,
                    };
                    (values, identity, payload)
                })
                .collect();
            let rows = disclose_matching_rows(pending, evidence).ok_or_else(|| {
                Refusal::host(norn_cell::CellError::OutOfRange("grid metadata batch"))
            })?;
            Ok(RowDisclosures { rows, catalog })
        })
    }"#,
    )
}

pub(super) fn keyed_occurrences(file: &syn::File) -> bool {
    same_body(
        file,
        "disclosed_batch",
        r"{
    let scope_key = host.scope().key();
    if actor.trim().is_empty() || scope_key.trim().is_empty() {
        return Err(crate::authz::read_denied());
    }
    if records.is_empty() {
        return Ok(Vec::new());
    }
    let (clearance, reveals) = actor_clearance(host, actor, catalog, ceiling);
    let authority = issue_authority(
        store,
        &scope_key,
        actor,
        DisclosureRole::Read,
        clearance,
        reveals,
    );
    let checks = store
        .classified_for_read(&authority, authority.reveals(), records)
        .map_err(disclosure_refusal)?;
        Ok(checks.into_iter().map(|check| {
            let record = check.record;
            let occurrence = record.scope == scope_key && check.markings.is_some();
            super::row_visibility::RowEvidence {
                object_type: record.object_type.clone(),
                id: record.id.clone(),
                scope: record.scope.clone(),
                version: record.version,
                held: check.held,
                occurrence,
                markings: check.markings,
            }
        }).collect())
    }",
    )
}

fn cell_read_sealed(file: &syn::File) -> bool {
    let mut found = None;
    for item in &file.items {
        let syn::Item::Impl(item) = item else {
            continue;
        };
        if item.trait_.is_some()
            || !matches!(
                item.self_ty.as_ref(),
                syn::Type::Path(ty)
                    if ty.qself.is_none()
                        && ty.path.segments.last().is_some_and(|seg| seg.ident == "CellStore")
            )
        {
            continue;
        }
        for member in &item.items {
            if let syn::ImplItem::Fn(method) = member
                && method.sig.ident == "read"
            {
                if found.is_some() {
                    return false;
                }
                found = Some(method);
            }
        }
    }
    let Some(method) = found else {
        return false;
    };
    let mut inputs = method.sig.inputs.iter();
    let receiver_ok = matches!(
        inputs.next(),
        Some(syn::FnArg::Receiver(r)) if r.reference.is_some() && r.mutability.is_none()
    );
    let authority_ok = matches!(
        inputs.next(),
        Some(syn::FnArg::Typed(arg))
            if matches!(arg.pat.as_ref(), syn::Pat::Ident(ident) if ident.ident == "authority")
    );
    receiver_ok
        && authority_ok
        && inputs.next().is_none()
        && same_body(
            file,
            "read",
            "{ GovernedReadView { store: self.0, authority, } }",
        )
}

fn kept_total_projection(file: &syn::File) -> bool {
    same_body(
        file,
        "kept_total",
        r#"{
        authority
            .check(self, DisclosureRole::Read)
            .map_err(|DisclosureError::Unavailable| {
                CellError::ComputeRefused("disclosure.unavailable")
            })?;
        self.conn.read_snapshot(|| {
            let groups = match self.kept_groups(object_type)? {
                KeptGroups::Ready(groups) => groups,
                KeptGroups::Counting => return Ok(TotalState::Counting),
                KeptGroups::NotKept => return Ok(TotalState::NotKept),
            };
            let reader = self.read();
            let held = reader.quarantined_object_types(object_type)?;
            let catalog = catalog(self, &reader)?;
            let projection = Projection {
                reader,
                catalog,
                authority,
                reveals,
                role: DisclosureRole::Read,
            };
            let mut decided = Vec::with_capacity(groups.len());
            let mut marked = false;
            for (group, records) in groups {
                let (counted, values) = reads(&group.object_type, &group.scope);
                let known = projection.permits_group(&group)?;
                let held = held.contains(&group.object_type);
                let (listed, held) = (known && counted && !held, known && values && held);
                marked |= (listed || held) && !group.markings.is_empty();
                decided.push((records, listed, held));
            }
            let total = |permitted: fn(&(u64, bool, bool)) -> bool| {
                crate::kept_count::permitted_records(
                    decided.iter().map(|group| (group.0, permitted(group))),
                )
            };
            let totals = total(|group| group.1).zip(total(|group| group.2));
            let Some((listed, held)) = totals else {
                return Ok(TotalState::NotKept);
            };
            Ok(TotalState::Counted(KeptTotal {
                listed,
                held,
                marked,
            }))
        })
    }"#,
    ) && same_body(
        file,
        "permits_group",
        r"{
        let record = ObjectRecord {
            object_type: group.object_type.clone(),
            id: String::new(),
            scope: group.scope.clone(),
            version: 0,
            values: BTreeMap::new(),
        };
        let markings = self
            .reader
            .identity_properties(&group.object_type)?
            .into_iter()
            .map(|property| (property, Vec::new()))
            .collect();
        self.permits_identity(&ClassifiedRecord {
            record: &record,
            held: false,
            markings: Some(markings),
            occurrence: group.markings.clone(),
        })
    }",
    )
}

fn governed_view_projection(file: &syn::File) -> bool {
    cell_read_sealed(file)
        && same_body(file, "reveals", "{ &self.grants.reveals }")
        && same_body(
            file,
            "object",
            r"{
        self.authority.check(self.store, DisclosureRole::Read)?;
        Ok(self.store.conn.read_snapshot(|| {
            let reader = self.store.read();
            let Some(row) = reader.object(MAIN_WORLD, object_type, id)? else {
                return Ok(None);
            };
            let cat = catalog(self.store, &reader)?;
            let projection = Projection {
                reader,
                catalog: cat,
                authority: self.authority,
                role: DisclosureRole::Read,
                reveals: &self.authority.grants.reveals,
            };
            let checks = projection.reader.classified_records(MAIN_WORLD, &[&row])?;
            let [check] = checks.as_slice() else {
                return Ok(None);
            };
            Ok(projection
                .project_classified(check, &BTreeMap::new())?
                .map(DisclosedObject))
        })?)
    }",
        )
        && same_body(
            file,
            "may_count",
            r"{
        self.authority.check(self.store, DisclosureRole::Read)?;
        Ok(self.store.conn.read_snapshot(|| {
            let reader = self.store.read();
            let Some(row) = reader.object(MAIN_WORLD, object_type, id)? else {
                return Ok(false);
            };
            if row.version != version { return Ok(false); }
            let cat = catalog(self.store, &reader)?;
            let projection = Projection {
                reader, catalog: cat, authority: self.authority, role: DisclosureRole::Read, reveals: &self.authority.grants.reveals,
            };
            let checks = projection.reader.classified_records(MAIN_WORLD, &[&row])?;
            let [check] = checks.as_slice() else { return Ok(false); };
            Ok(!check.held && projection.permits_identity(check)?)
        })?)
    }",
        )
        && same_body(
            file,
            "select",
            r"{
        self.authority.check(self.store, role)?;
        Ok(self.store.conn.read_snapshot(|| {
            let reader = self.store.read();
            let cat = catalog(self.store, &reader)?;
            Projection {
                reader,
                catalog: cat,
                authority: self.authority,
                role,
                reveals: &self.authority.grants.reveals,
            }
            .project_page(object_type, filter, after, limit)
        })?)
    }",
        )
}

fn tallied_projection(file: &syn::File) -> bool {
    same_body(
        file,
        "permitted_tally",
        r#"{
        authority
            .check(self, DisclosureRole::Read)
            .map_err(|DisclosureError::Unavailable| {
                CellError::ComputeRefused("disclosure.unavailable")
            })?;
        self.conn.read_snapshot(|| {
            let Some(kept) = self.kept_tally(plan)? else {
                return Ok(None);
            };
            let reader = self.read();
            let held = reader.quarantined_object_types(&plan.object_type)?;
            let catalog = catalog(self, &reader)?;
            let projection = Projection {
                reader,
                catalog,
                authority,
                reveals,
                role: DisclosureRole::Read,
            };
            let (mut rows, mut lists) = (Vec::new(), Lists::new(plan));
            for (group, buckets) in kept.groups() {
                if reads(&group.object_type, &group.scope) != (true, true)
                    || held.contains(&group.object_type)
                    || !projection.permits_group(group)?
                {
                    continue;
                }
                let Some(buckets) = buckets else {
                    return Ok(None);
                };
                let Some(shown) = buckets.copied_to(&mut lists)? else {
                    return Ok(None);
                };
                rows.extend(shown.into_iter().map(|bucket| {
                    let markings = ReadMarkings {
                        fields: bucket.markings.clone(),
                        deciding: group.markings.clone(),
                    };
                    (bucket.values.clone(), markings)
                }));
            }
            Ok(Some(PermittedTally {
                rows,
                lists,
                examined: kept.examined,
            }))
        })
    }"#,
    )
}

fn classified_projection(file: &syn::File) -> bool {
    same_body(
        file,
        "classified_for_read",
        r#"{
        authority.check(self, DisclosureRole::Read)
            .map_err(|DisclosureError::Unavailable| { CellError::ComputeRefused("disclosure.unavailable") })?;
        self.conn.read_snapshot(|| {
            let reader = self.read();
            let catalog = catalog(self, &reader)?;
            let projection = Projection {
                reader, catalog, authority, reveals, role: DisclosureRole::Read,
            };
            let checks = projection.reader.classified_records(MAIN_WORLD, records)?;
            checks.into_iter().map(|check| {
                let deciding = projection.permitted_markings(&check)?;
                let markings = check.markings.zip(deciding)
                    .map(|(fields, deciding)| ReadMarkings { fields, deciding });
                Ok(ClassifiedRecord {
                    record: check.record,
                    held: check.held && markings.is_some(),
                    occurrence: BTreeSet::new(),
                    markings,
                })
            }).collect::<Result<Vec<_>, CellError>>()
        })
    }"#,
    ) && kept_total_projection(file)
        && same_body(
            file,
            "deciding_markings",
            r"{
        let rec = check.record;
        let Some(markings) = check.markings.as_ref() else { return Ok(None); };
        let mut deciding = check.occurrence.clone();
        if rec.object_type == norn_kernel::ACTION_CALL_TYPE {
            deciding.extend(markings.values().flatten().cloned());
        }
        for property in self.reader.identity_properties(&rec.object_type)? {
            let Some(ids) = markings.get(&property) else { return Ok(None); };
            deciding.extend(ids.iter().cloned());
        }
        Ok(Some(deciding))
    }",
        )
        && same_body(
            file,
            "permitted_markings",
            r"{
        if !self.authority.permits_scope(self.role, &check.record.scope) { return Ok(None); }
        Ok(self.deciding_markings(check)?
            .filter(|deciding| self.permits(deciding.iter().map(String::as_str))))
    }",
        )
        && same_body(
            file,
            "permits_identity",
            "{ Ok(self.permitted_markings(check)?.is_some()) }",
        )
        && same_body(file, "by_field", "{ &self.fields }")
        && same_body(file, "deciding", "{ &self.deciding }")
        && governed_view_projection(file)
        && projected_row(file)
}

fn projected_row(file: &syn::File) -> bool {
    same_body(
        file,
        "project_classified",
        r"{
        if check.held || !self.permits_identity(check)? {
            return Ok(None);
        }
        let rec = check.record;
        let Some(markings) = check.markings.as_ref() else {
            return Ok(None);
        };
        let fields: Vec<_> = rec
            .values
            .iter()
            .map(|(name, value)| RowField {
                key: name.as_str(),
                value,
                markings: markings
                    .get(name)
                    .map(|ids| ids.iter().map(String::as_str).collect()),
            })
            .collect();
        let shown = project_row(&fields, |id: &&str| self.permits([*id]));
        let matched = matches_filter(filter, |name| {
            shown
                .iter()
                .find_map(|(key, value)| (*key == name).then_some(*value))
        });
        Ok(matched.then(|| DisclosedRow {
            object_type: rec.object_type.clone(),
            id: rec.id.clone(),
            fields: shown
                .into_iter()
                .map(|(name, value)| (name.to_owned(), DisclosedField(value.clone())))
                .collect(),
        }))
    }",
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

fn projected_scan(file: &syn::File) -> bool {
    let Some(block) = body(file, "scan_view_rows") else {
        return false;
    };
    if !projected_reader(
        file,
        "scan_view_rows",
        "let max = if lookup.is_some() { 1 } else { MAX_QUERY_SCAN };",
    ) || !projected_reader(
        file,
        "scan_view_rows",
        "let mut visibility_cache = RowVisibilityCache::new(host, access, actor);",
    ) || !projected_reader(
        file,
        "run_datafusion_view",
        "let ceiling = selected.map(|policy| &policy.reveal);",
    ) || !projected_reader(
        file,
        "run_datafusion_view",
        "let scan = scan_view_rows(host, access, actor, ceiling, source, lookup, &mut reduce)?;",
    ) || !has_call(block, "governed_objects_by_text_key")
        || !has_call(block, "governed_objects_after")
        || !has_call(block, "rows_with_sources")
    {
        return false;
    }
    let Some(syn::Stmt::Expr(syn::Expr::Loop(scan), _)) = block.stmts.last() else {
        return false;
    };
    let expected = r"{
        let examined = batch.len();
        let seen = grid_visibility_cached(&mut visibility_cache, batch);
        let checked = held_marked_disclosed(host, access, actor, ceiling, seen, &mut start)?;
        for observed in checked.rows {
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
                    version: start.map_or(0, |version| version.commit),
                    revision: revision.flatten(),
                });
            }
        }
        if lookup.is_none() && reduce(&rows, examined, start.map_or(0, |version| version.commit))? {
            rows.clear();
            row_keys.clear();
        }
    }";
    syn::parse_str::<syn::Block>(expected).is_ok_and(|wanted| {
        scan.body
            .stmts
            .windows(wanted.stmts.len())
            .any(|part| part == wanted.stmts)
    })
}

fn point_read_closes_snapshot(file: &syn::File) -> bool {
    same_body(
        file,
        "observed_object",
        r"{
    let mut start = None;
    let candidate = locked(host, access, &mut start, |reader| {
        if !reader.model().has_type(object_type) {
            return Ok(None);
        }
        let Some(row) = reader
            .object(MAIN_WORLD, object_type, id)
            .map_err(Refusal::host)?
        else {
            return Ok(None);
        };
        let sources = reader
            .run_question_source_types(MAIN_WORLD, &row.object_type, &row.id)
            .map_err(Refusal::host)?;
        Ok(Some((row, sources)))
    })?;
    let mut visibility_cache = RowVisibilityCache::new(host, access, actor);
    let seen = grid_visibility_cached(&mut visibility_cache, candidate.into_iter().collect());
    let mut checked = held_marked_disclosed(host, access, actor, None, seen, &mut start)?;
    Ok((checked.rows.pop().ok_or_else(not_found)?, checked.catalog))
    }",
    )
}

fn queried_reader(file: &syn::File) -> bool {
    same_body(
        file,
        "get_queried_object",
        r"{
        let actor = collection(host, scope, actor, object_type, access)?;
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
                let (pop, vals) = cache.decide(&row);
                if !pop { return None; }
                let source_pop = question_sources_permitted(cache.host, cache.access, cache.actor, &sources, Population,);
                if !source_pop { return None; }
                let source_values =
                    vals && question_sources_permitted(cache.host, cache.access, cache.actor, &sources, Values,);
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
    let collector = parse(root, "crates/norn-api/src/privacy/row_visibility.rs")?;
    if !row_identity(&collector)
        || !row_values(&collector)
        || !same_item(
            &routes,
            "pub(crate) type RowValues = privacy::row_visibility::RowValues<BTreeMap<String, norn_ir::RuntimeValue>>;",
            "RowValues",
        )
        || !observed_alias(&routes)
        || !disclosure_collector(&collector)
        || !keyed_occurrences(&parse(
            root,
            "crates/norn-api/src/privacy/cell_disclosure.rs",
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
    if !classified_projection(&parse(root, "crates/norn-cell/src/disclosure/mod.rs")?)
        || !tallied_projection(&parse(root, "crates/norn-cell/src/disclosure/tally.rs")?)
    {
        fail(
            findings,
            "classified cell projection",
            "scope, occurrence, identity, quarantine and field checks must use the classified record from the same snapshot",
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
    if !point_read_closes_snapshot(&routes) {
        fail(
            findings,
            "point read snapshot",
            "absent, hidden and visible point reads must all close the same snapshot before returning",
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
                && super::point_read_closes_snapshot(&code)
                && body(&code, "grid_visibility_cached").is_some_and(authorized_sources)
        };
        assert!(matches(source));
        for (old, new) in [
            (
                "MAIN_WORLD, rows.map_err(Refusal::host)?",
                "MAIN_WORLD, stale_rows",
            ),
            (
                "run_question_sources_batch(MAIN_WORLD,",
                "run_question_sources_batch(other_world,",
            ),
            (
                "candidate.into_iter().collect()",
                "vec![candidate.ok_or_else(not_found)?]",
            ),
            ("cache.decide(&row)", "cache.decide(&another_row)"),
            ("cache.actor,", "other_actor,"),
            ("&sources,", "&[],"),
            (
                "cache.actor,\n                &sources,\n                Population,",
                "cache.actor, &sources, Values,",
            ),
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
            let mutant = source.replace(old, new);
            assert_ne!(source, mutant, "{old}");
            assert!(!matches(&mutant), "{old}");
        }
    }

    #[test]
    fn typed_handoff_binds_the_actual_batch_and_result() {
        let source = include_str!("../../../../../../crates/norn-api/src/object_routes.rs");
        let routes = parsed(source);
        assert!(observed_alias(&routes));
        assert!(with_values(&routes));
        assert!(held_rows(&routes));
        let core = include_str!("../../../../../../crates/norn-api/src/privacy/row_visibility.rs");
        let collector = parsed(core);
        assert!(row_identity(&collector));
        assert!(row_values(&collector));
        assert!(disclosure_collector(&collector));
        for (old, new) in [
            (
                "actor, &catalog, ceiling, &records",
                "actor, &catalog, ceiling, &other",
            ),
            (
                "actor, &catalog, ceiling, &records",
                "other, &catalog, ceiling, &records",
            ),
            ("&catalog, ceiling, &records", "&catalog, None, &records"),
            ("id: row.id,", "id: alternate.id,"),
            ("scope: row.scope,", "scope: alternate.scope,"),
            ("version: row.version,", "version: alternate.version,"),
            ("values: row.values,", "values: alternate.values,"),
            ("(values, identity, payload)", "(true, identity, payload)"),
            (
                "disclose_matching_rows(pending, evidence)",
                "disclose_matching_rows(pending, prior)",
            ),
            (
                "Ok(RowDisclosures { rows, catalog })",
                "Ok(RowDisclosures { rows: Vec::new(), catalog })",
            ),
        ] {
            assert_eq!(source.matches(old).count(), 1, "{old}");
            let mutant = source.replace(old, new);
            assert!(!held_rows(&parsed(&mutant)), "{old}");
        }
        let occurrence =
            include_str!("../../../../../../crates/norn-api/src/privacy/cell_disclosure.rs");
        assert!(super::keyed_occurrences(&parsed(occurrence)));
        for (old, new) in [
            ("record.scope == scope_key", "true"),
            ("check.markings.is_some()", "true"),
            (
                "actor_clearance(host, actor, catalog, ceiling)",
                "actor_clearance(host, other, catalog, ceiling)",
            ),
            ("actor, catalog, ceiling)", "actor, catalog, None)"),
            (
                "classified_for_read(&authority, authority.reveals(), records)",
                "classified_for_read(&prior, authority.reveals(), records)",
            ),
            (
                "classified_for_read(&authority, authority.reveals(), records)",
                "classified_for_read(&authority, &[], records)",
            ),
            (
                "        clearance,\n        reveals,\n    );\n    let checks",
                "        clearance,\n        Vec::new(),\n    );\n    let checks",
            ),
            ("version: record.version", "version: prior.version"),
            ("held: check.held", "held: false"),
            ("markings: check.markings", "markings: other.markings"),
        ] {
            assert_eq!(occurrence.matches(old).count(), 1, "{old}");
            let mutant = occurrence.replace(old, new);
            assert!(!super::keyed_occurrences(&parsed(&mutant)), "{old}");
        }
        assert!(!disclosure_collector(&parsed("fn disclose_rows() {}")));
        assert!(!row_identity(&parsed(
            &core.replace("pub(crate) id: String", "id: String")
        )));
        assert!(!row_values(&parsed(
            &core.replace("version: u64", "version: u32")
        )));
        assert!(!observed_alias(&parsed(
            &source.replace("Disclosure<RowIdentity", "Disclosure<RowValues")
        )));
    }

    #[test]
    fn projection_keeps_occurrence_and_field_checks_on_the_classified_record() {
        let source = include_str!("../../../../../../crates/norn-cell/src/disclosure/mod.rs");
        let matches = |s: &str| super::classified_projection(&parsed(s));
        assert!(matches(source));
        for (old, new) in [
            (
                "check(self, DisclosureRole::Read)",
                "check(self, DisclosureRole::Declassify)",
            ),
            (
                "authority,
                reveals,",
                "authority,
                reveals: &[],",
            ),
            (
                "classified_records(MAIN_WORLD, records)",
                "classified_records(MAIN_WORLD, old)",
            ),
            (
                "projection.permitted_markings(&check)?",
                "projection.deciding_markings(&check)?",
            ),
            ("check.held && markings.is_some()", "check.held"),
            (".zip(deciding)", ".zip(prior)"),
            (
                "ReadMarkings { fields, deciding }",
                "ReadMarkings { fields, deciding: BTreeSet::new() }",
            ),
            ("&check.record.scope", "&other.scope"),
            ("check.occurrence.clone()", "prior.occurrence.clone()"),
            (
                ".filter(|deciding| self.permits(deciding.iter().map(String::as_str)))",
                "",
            ),
            ("markings.get(&property)", "prior.get(&property)"),
            ("deciding.extend(ids.iter().cloned());", ""),
            ("self.permitted_markings(check)?.is_some()", "true"),
            ("&self.deciding\n", "&self.other\n"),
            ("markings.values().flatten()", "prior.values().flatten()"),
            (
                "identity_properties(&rec.object_type)",
                "identity_properties(&other.object_type)",
            ),
            ("check.held ||", "false ||"),
            ("!check.held &&", "true &&"),
            ("row.version != version", "false"),
            (".get(name)\n", ".get(another)\n"),
            (
                ".map(|ids| ids.iter().map(String::as_str).collect())",
                ".map(|_| Vec::new())",
            ),
            ("self.permits([*id])", "true"),
            (
                "matches_filter(filter, |name|",
                "matches_filter(other, |name|",
            ),
            ("matched.then(||", "true.then(||"),
            ("fields: shown", "fields: fields"),
        ] {
            let mutant = source.replace(old, new);
            assert_ne!(source, mutant, "{old}");
            assert!(!matches(&mutant), "{old}");
        }
    }

    #[test]
    fn governed_cell_read_paths_seal_authority_and_reveals() {
        let source = include_str!("../../../../../../crates/norn-cell/src/disclosure/mod.rs");
        let matches = |s: &str| super::classified_projection(&parsed(s));
        assert!(matches(source));
        let mutate_fn = |marker: &str, old: &str, new: &str| {
            let start = source.find(marker).unwrap();
            let (function, _) = source
                .get(start..)
                .unwrap()
                .split_once("\n    }\n")
                .unwrap();
            let mutant = function.replacen(old, new, 1);
            assert_ne!(function, mutant, "{marker}: {old}");
            source.replacen(function, &mutant, 1)
        };
        for (marker, old, new) in [
            (
                "pub fn kept_total(",
                "check(self, DisclosureRole::Read)",
                "check(self, DisclosureRole::Declassify)",
            ),
            (
                "pub fn kept_total(",
                "authority,\n                reveals,",
                "authority,\n                reveals: &[],",
            ),
            (
                "pub fn kept_total(",
                "projection.permits_group(&group)?",
                "true",
            ),
            (
                "pub fn classified_for_read<'r>(",
                "authority,\n                reveals,",
                "authority,\n                reveals: &[],",
            ),
            (
                "pub fn reveals(&self) -> &[String]",
                "&self.grants.reveals",
                "&[]",
            ),
            (
                "pub const fn read<'a>(&self, authority: &'a CallerAuthority)",
                "authority: &'a CallerAuthority",
                "authority: &'a CallerAuthority, _reveals: &'a [String]",
            ),
            (
                "pub fn object(",
                "self.authority.check(self.store, DisclosureRole::Read)?;",
                "",
            ),
            (
                "pub fn object(",
                "reveals: &self.authority.grants.reveals,",
                "reveals: &[],",
            ),
            (
                "pub fn may_count(",
                "reveals: &self.authority.grants.reveals,",
                "reveals: &[],",
            ),
            ("fn select(", "self.authority.check(self.store, role)?;", ""),
            (
                "fn select(",
                "reveals: &self.authority.grants.reveals,",
                "reveals: &[],",
            ),
            (
                "fn permits_group(",
                "occurrence: group.markings.clone(),",
                "occurrence: BTreeSet::new(),",
            ),
        ] {
            let mutant = mutate_fn(marker, old, new);
            assert_ne!(source, mutant, "{marker}: {old}");
            assert!(!matches(&mutant), "{marker}: {old}");
        }
    }

    #[test]
    fn tallied_projection_forwards_authority_and_reveals() {
        let source = include_str!("../../../../../../crates/norn-cell/src/disclosure/tally.rs");
        assert!(super::tallied_projection(&parsed(source)));
        for (old, new) in [
            (
                "check(self, DisclosureRole::Read)",
                "check(self, DisclosureRole::Declassify)",
            ),
            (
                "authority,\n                reveals,",
                "authority,\n                reveals: &[],",
            ),
            ("!projection.permits_group(group)?", "false"),
            ("held.contains(&group.object_type)", "false"),
        ] {
            let mutant = source.replace(old, new);
            assert_ne!(source, mutant, "{old}");
            assert!(!super::tallied_projection(&parsed(&mutant)), "{old}");
        }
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
    fn keyed_and_paged_scans_share_the_actor_and_disclosure() {
        let view = include_str!("../../../../../../crates/norn-api/src/view_routes.rs");
        for (original, changed) in [
            ("governed_objects_by_text_key(", "objects_by_text_key("),
            ("if lookup.is_some() { 1 }", "if lookup.is_some() { 2 }"),
            ("governed_objects_after(", "objects_after("),
            (
                "RowVisibilityCache::new(host, access, actor)",
                "RowVisibilityCache::new(host, access, other)",
            ),
            (
                "actor, ceiling, source, lookup,",
                "actor, ceiling, source, None,",
            ),
            ("selected.map(|policy| &policy.reveal)", "None"),
            ("actor, ceiling, source,", "actor, None, source,"),
            ("reduce(&rows, examined,", "reduce(&raw_rows, examined,"),
            ("let examined = batch.len();", "let examined = rows.len();"),
            (
                "held_marked_disclosed(host, access, actor, ceiling, seen",
                "held_marked_disclosed(host, access, other, ceiling, seen",
            ),
            ("actor, ceiling, seen,", "actor, None, seen,"),
            (
                "ObservedRow::Projected(identity, values, markings)",
                "ObservedRow::Withheld(identity)",
            ),
        ] {
            assert_eq!(view.matches(original).count(), 1);
            assert!(!projected_scan(&parsed(&view.replace(original, changed))));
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
