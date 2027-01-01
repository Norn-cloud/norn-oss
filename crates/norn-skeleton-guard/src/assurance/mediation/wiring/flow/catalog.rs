use super::super::{block_calls, body, fail, file_calls, parse};
use crate::Violation;
use std::path::Path;

const REQUIRED_IMPORTS: &[(&str, &[&str])] = &[
    ("BTreeMap", &["std", "collections", "BTreeMap"]),
    (
        "integrity_flows_to",
        &["norn_ir", "v2", "integrity", "integrity_flows_to"],
    ),
    (
        "UNTRUSTED_MARKING",
        &["norn_ir", "v2", "label", "UNTRUSTED_MARKING"],
    ),
    (
        "ClassificationLabel",
        &["crate", "ifc", "ClassificationLabel"],
    ),
    ("flow_core", &["crate", "ifc", "flow_core"]),
];

const NEW_BODY: &str = "{
    let mut entries: BTreeMap<MarkingId, Entry> = markings
        .into_iter()
        .map(|marking| {
            let entry = Entry {
                level: severity_level(marking.severity),
                local_only: ClassificationLabel::from_marking(marking).local_only(),
                integrity: if flow_core::covers(UNTRUSTED_MARKING, marking.id.as_str())
                    || flow_core::covers(UNTRUSTED_MARKING, &marking.category)
                {
                    IntegrityLevel::Untrusted
                } else {
                    IntegrityLevel::Trusted
                },
                bit: None,
            };
            (marking.id.clone(), entry)
        })
        .collect();
    let by_bit: Vec<MarkingId> = entries
        .iter()
        .filter(|(_, entry)| matches!(entry.integrity, IntegrityLevel::Trusted))
        .map(|(id, _)| id)
        .take(usize::try_from(BIT_WIDTH).unwrap_or(usize::MAX))
        .cloned()
        .collect();
    for (bit, id) in (0..BIT_WIDTH).zip(&by_bit) {
        if let Some(entry) = entries.get_mut(id) {
            entry.bit = Some(bit);
        }
    }
    let bit_paths: Vec<&str> = by_bit.iter().map(MarkingId::as_str).collect();
    let closure = flow_core::closure_rows(&bit_paths);
    Self {
        entries,
        by_bit,
        closure,
    }
}";

const LABEL_BODY: &str = "{
    let mut label = LabelSet::default();
    for id in ids {
        let entry = self
            .entries
            .get(id)
            .ok_or_else(|| UnknownMarking(id.clone()))?;
        label.level = label.level.max(entry.level);
        label.local_only |= entry.local_only;
        match (entry.integrity, entry.bit) {
            (IntegrityLevel::Untrusted, _) => label.integrity = IntegrityLevel::Untrusted,
            (IntegrityLevel::Trusted, Some(bit)) => label.bits |= bit_mask(bit),
            (IntegrityLevel::Trusted, None) => {
                label.overflow.insert(id.clone());
            }
        }
    }
    Ok(self.normalize(&label))
}";

const READING_LABEL_BODY: &str = "{
    let ids: BTreeSet<&MarkingId> = ids.into_iter().collect();
    let mut label = self.label(ids.iter().copied())?;
    let untrusted = ids.into_iter().filter(|id| self.untrusted(id));
    label.overflow.extend(untrusted.cloned());
    Ok(self.normalize(&label))
}";

const CLEARANCE_LABEL_BODY: &str = "{
    Ok(LabelSet {
        integrity: IntegrityLevel::Untrusted,
        ..self.reading_label(ids)?
    })
}";

const WRITING_LABEL_BODY: &str = "{
    let mut written = label.clone();
    written.overflow.retain(|id| !self.untrusted(id));
    written
}";

const CLOSED_LABEL_BODY: &str = "{
    let (known, unknown): (Vec<_>, Vec<_>) = ids
        .into_iter()
        .partition(|id| self.entries.contains_key(*id));
    let mut label = self.reading_label(known).unwrap_or_default();
    label.overflow.extend(unknown.into_iter().cloned());
    label
}";

const UNTRUSTED_BODY: &str = "{
    self.entries
        .get(id)
        .is_some_and(|entry| matches!(entry.integrity, IntegrityLevel::Untrusted))
}";

const COVERS_BODY: &str = "{
    flow_core::covers(grant.as_str(), child.as_str())
        && (self.untrusted(child) || !self.untrusted(grant))
}";

const V2_LABELS: &str = "crates/norn-kernel/src/action_commit/v2_labels.rs";

const READERS: &[(&str, Option<&'static str>)] = &[
    ("crates/norn-api/src/view_routes/pages.rs", None),
    ("crates/norn-api/src/actions/confidential.rs", None),
    ("crates/norn-cell-wasm/src/query.rs", None),
    ("crates/norn-cell-wasm/src/authz.rs", None),
    ("crates/norn-cell-wasm/src/decide.rs", None),
    ("crates/norn-cell-wasm/src/defs.rs", None),
    (V2_LABELS, Some("known")),
    (V2_LABELS, Some("check_link_edge_visible")),
    (V2_LABELS, Some("released")),
    (
        "crates/norn-kernel/src/action_commit/v2_bind.rs",
        Some("resolve_clearance"),
    ),
    (
        "crates/norn-kernel/src/action_commit/v2_confidential.rs",
        Some("covers"),
    ),
    (
        "crates/norn-kernel/src/action_commit/v2_rules.rs",
        Some("stored_label"),
    ),
    ("crates/norn-kernel/src/action_commit/review.rs", None),
];

const IDS_BODY: &str = "{
    set_bits(label.bits)
        .filter_map(move |bit| self.by_bit.get(usize::try_from(bit).ok()?))
        .chain(&label.overflow)
}";

const FLOW_TERMS: &[&str] = &[
    "from.level <= to.level",
    "!from.local_only || to.local_only",
    "integrity_flows_to(from.integrity, to.integrity)",
    "super::coverage_core::covers_bits(from.bits, to.bits, &self.closure)",
    "from.overflow.iter().all(|child| self.ids(to).any(|grant| self.covers(grant, child)))",
];

fn only<T>(mut iter: impl Iterator<Item = T>) -> Option<T> {
    let first = iter.next()?;
    iter.next().is_none().then_some(first)
}

fn same_block(block: &syn::Block, expected: &str) -> bool {
    syn::parse_str::<syn::Block>(expected).is_ok_and(|wanted| *block == wanted)
}

fn same_expr(expr: &syn::Expr, expected: &str) -> bool {
    syn::parse_str::<syn::Expr>(expected).is_ok_and(|wanted| *expr == wanted)
}

fn params_match(sig: &syn::Signature, has_receiver: bool, names: &[&str]) -> bool {
    let mut inputs = sig.inputs.iter();
    if has_receiver {
        let Some(syn::FnArg::Receiver(receiver)) = inputs.next() else {
            return false;
        };
        if receiver.reference.is_none() || receiver.mutability.is_some() {
            return false;
        }
    }
    inputs.len() == names.len()
        && inputs.zip(names).all(|(arg, expected)| {
            matches!(
                arg,
                syn::FnArg::Typed(pat_type)
                    if matches!(
                        pat_type.pat.as_ref(),
                        syn::Pat::Ident(ident)
                            if ident.ident == *expected
                                && ident.mutability.is_none()
                                && ident.by_ref.is_none()
                                && ident.subpat.is_none()
                    )
            )
        })
}

fn catalog_method<'a>(
    file: &'a syn::File,
    name: &str,
    has_receiver: bool,
    params: &[&str],
) -> Option<&'a syn::Block> {
    let mut found = None;
    for item in &file.items {
        let syn::Item::Impl(item) = item else {
            continue;
        };
        if item.trait_.is_some()
            || !matches!(
                item.self_ty.as_ref(),
                syn::Type::Path(ty) if ty.qself.is_none() && ty.path.is_ident("LabelCatalog")
            )
        {
            continue;
        }
        for member in &item.items {
            if let syn::ImplItem::Fn(method) = member
                && method.sig.ident == name
            {
                if found.is_some() {
                    return None;
                }
                found = Some(method);
            }
        }
    }
    found
        .filter(|method| params_match(&method.sig, has_receiver, params))
        .map(|method| &method.block)
}

fn top_fn<'a>(file: &'a syn::File, name: &str, params: &[&str]) -> Option<&'a syn::Block> {
    let function = only(file.items.iter().filter_map(|item| {
        let syn::Item::Fn(function) = item else {
            return None;
        };
        (function.sig.ident == name).then_some(function)
    }))?;
    params_match(&function.sig, false, params).then_some(&function.block)
}

fn item_name(item: &syn::Item) -> Option<&syn::Ident> {
    if let syn::Item::Const(item) = item {
        Some(&item.ident)
    } else if let syn::Item::Enum(item) = item {
        Some(&item.ident)
    } else if let syn::Item::ExternCrate(item) = item {
        Some(item.rename.as_ref().map_or(&item.ident, |(_, name)| name))
    } else if let syn::Item::Fn(item) = item {
        Some(&item.sig.ident)
    } else if let syn::Item::Mod(item) = item {
        Some(&item.ident)
    } else if let syn::Item::Static(item) = item {
        Some(&item.ident)
    } else if let syn::Item::Struct(item) = item {
        Some(&item.ident)
    } else if let syn::Item::Trait(item) = item {
        Some(&item.ident)
    } else if let syn::Item::TraitAlias(item) = item {
        Some(&item.ident)
    } else if let syn::Item::Type(item) = item {
        Some(&item.ident)
    } else if let syn::Item::Union(item) = item {
        Some(&item.ident)
    } else {
        None
    }
}

fn required_imports(file: &syn::File) -> bool {
    let mut bindings: Vec<(String, Vec<String>)> = Vec::new();
    for item in &file.items {
        if let syn::Item::Use(use_item) = item {
            crate::production_ast::imports(&use_item.tree, &mut Vec::new(), &mut |path, alias| {
                bindings.push((alias.to_owned(), path.to_vec()));
            });
        } else if let Some(ident) = item_name(item)
            && REQUIRED_IMPORTS.iter().any(|&(alias, _)| ident == alias)
        {
            return false;
        }
    }
    REQUIRED_IMPORTS.iter().all(|&(alias, expected)| {
        let mut matched = 0usize;
        for (bound, path) in &bindings {
            if bound.as_str() == alias {
                if !path.iter().map(String::as_str).eq(expected.iter().copied()) {
                    return false;
                }
                matched = matched.saturating_add(1);
            }
        }
        matched == 1
    })
}

fn bit_width_is_64(file: &syn::File) -> bool {
    only(file.items.iter().filter_map(|item| {
        let syn::Item::Const(item) = item else {
            return None;
        };
        (item.ident == "BIT_WIDTH").then_some(item)
    }))
    .is_some_and(|item| {
        matches!(
            item.ty.as_ref(),
            syn::Type::Path(ty) if ty.qself.is_none() && ty.path.is_ident("u32")
        ) && matches!(
            item.expr.as_ref(),
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Int(lit),
                ..
            }) if lit.base10_parse::<u32>().ok() == Some(64)
        )
    })
}

fn bit_helpers(file: &syn::File) -> bool {
    bit_width_is_64(file)
        && top_fn(file, "bit_mask", &["bit"])
            .is_some_and(|block| same_block(block, "{ 1_u64.checked_shl(bit).unwrap_or(0) }"))
        && top_fn(file, "set_bits", &["mask"]).is_some_and(|block| {
            same_block(
                block,
                "{ (0..BIT_WIDTH).filter(move |bit| mask & bit_mask(*bit) != 0) }",
            )
        })
        && top_fn(file, "severity_level", &["severity"]).is_some_and(|block| {
            same_block(
                block,
                "{
                    match severity {
                        MarkingSeverity::Low => 1,
                        MarkingSeverity::Moderate => 2,
                        MarkingSeverity::High => 3,
                        MarkingSeverity::Critical => 4,
                    }
                }",
            )
        })
}

fn collect_and<'a>(mut expr: &'a syn::Expr, out: &mut Vec<&'a syn::Expr>) {
    while let syn::Expr::Paren(inner) = expr {
        expr = &inner.expr;
    }
    if let syn::Expr::Binary(binary) = expr
        && matches!(binary.op, syn::BinOp::And(_))
    {
        collect_and(&binary.left, out);
        collect_and(&binary.right, out);
    } else {
        out.push(expr);
    }
}

fn catalog_flows_to(file: &syn::File) -> bool {
    let Some(block) = catalog_method(file, "flows_to", true, &["from", "to"]) else {
        return false;
    };
    let [syn::Stmt::Expr(tail, None)] = block.stmts.as_slice() else {
        return false;
    };
    let mut terms = Vec::new();
    collect_and(tail, &mut terms);
    terms.len() == FLOW_TERMS.len()
        && FLOW_TERMS
            .iter()
            .all(|&expected| terms.iter().any(|term| same_expr(term, expected)))
}

fn coverage_module(file: &syn::File) -> bool {
    only(file.items.iter().filter_map(|item| {
        let syn::Item::Mod(module) = item else {
            return None;
        };
        (module.ident == "coverage_core").then_some(module)
    }))
    .is_some_and(|module| module.content.is_none() && module.attrs.is_empty())
}

fn valid_catalog(file: &syn::File) -> bool {
    required_imports(file)
        && bit_helpers(file)
        && catalog_method(file, "new", false, &["markings"])
            .is_some_and(|block| same_block(block, NEW_BODY))
        && catalog_flows_to(file)
        && catalog_method(file, "label", true, &["ids"])
            .is_some_and(|block| same_block(block, LABEL_BODY))
        && catalog_method(file, "reading_label", true, &["ids"])
            .is_some_and(|block| same_block(block, READING_LABEL_BODY))
        && catalog_method(file, "clearance_label", true, &["ids"])
            .is_some_and(|block| same_block(block, CLEARANCE_LABEL_BODY))
        && catalog_method(file, "writing_label", true, &["label"])
            .is_some_and(|block| same_block(block, WRITING_LABEL_BODY))
        && catalog_method(file, "closed_label", true, &["ids"])
            .is_some_and(|block| same_block(block, CLOSED_LABEL_BODY))
        && catalog_method(file, "untrusted", true, &["id"])
            .is_some_and(|block| same_block(block, UNTRUSTED_BODY))
        && catalog_method(file, "covers", true, &["grant", "child"])
            .is_some_and(|block| same_block(block, COVERS_BODY))
        && catalog_method(file, "ids", true, &["label"])
            .is_some_and(|block| same_block(block, IDS_BODY))
}

fn reads_by_marking(file: &syn::File, function: Option<&'static str>) -> bool {
    let calls = |name| match function {
        None => file_calls(file, name),
        Some(function) => body(file, function).map_or(0, |block| block_calls(block, name)),
    };
    (calls("reading_label") > 0 || calls("clearance_label") > 0)
        && calls("label") == 0
        && calls("closed_label") == 0
        && calls("writing_label") == 0
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let lattice = parse(root, "crates/norn-checker/src/ifc/v2/lattice.rs")?;
    let v2 = parse(root, "crates/norn-checker/src/ifc/v2/mod.rs")?;
    let coverage = parse(root, "crates/norn-checker/src/ifc/v2/coverage_core.rs")?;
    let flow_core = parse(root, "crates/norn-checker/src/ifc/flow_core.rs")?;
    if !valid_catalog(&lattice)
        || !coverage_module(&v2)
        || body(&coverage, "covers_bits").is_none()
        || body(&flow_core, "closure_rows").is_none()
        || body(&flow_core, "covers").is_none()
    {
        fail(
            findings,
            "v2 label catalog flow",
            "LabelCatalog must build sorted trusted bits and closure rows in lockstep and preserve bit, metadata, and overflow flow checks",
        );
    }
    for &(path, function) in READERS {
        if !reads_by_marking(&parse(root, path)?, function) {
            fail(
                findings,
                "v2 reading label",
                &format!(
                    "{path} must compare what a caller may read with LabelCatalog::reading_label or LabelCatalog::clearance_label only"
                ),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{coverage_module, reads_by_marking, valid_catalog};
    use crate::assurance::mediation::wiring::parsed;

    const LATTICE: &str =
        include_str!("../../../../../../../crates/norn-checker/src/ifc/v2/lattice.rs");
    const V2_MOD: &str = include_str!("../../../../../../../crates/norn-checker/src/ifc/v2/mod.rs");

    fn rejects(source: &str, cases: &[(&str, &str, &str)], check: fn(&syn::File) -> bool) {
        for &(name, old, new) in cases {
            let mutant = source.replacen(old, new, 1);
            assert_ne!(source, mutant, "{name}");
            assert!(!check(&parsed(&mutant)), "{name}");
        }
    }

    #[test]
    fn catalog_new_guards_sorted_trusted_bits_and_closure_order() {
        assert!(valid_catalog(&parsed(LATTICE)));
        assert!(coverage_module(&parsed(V2_MOD)));
        let harmless = format!("{LATTICE}\nfn unrelated_helper() {{}}");
        assert!(valid_catalog(&parsed(&harmless)));
        rejects(
            LATTICE,
            &[
                (
                    "unsorted entries",
                    "let mut entries: BTreeMap<MarkingId, Entry> =",
                    "let mut entries: HashMap<MarkingId, Entry> =",
                ),
                (
                    "untrusted in by_bit",
                    "matches!(entry.integrity, IntegrityLevel::Trusted)",
                    "true",
                ),
                (
                    "reverse by_bit",
                    "entries\n            .iter()",
                    "entries\n            .iter()\n            .rev()",
                ),
                (
                    "drop bit cap",
                    ".take(usize::try_from(BIT_WIDTH).unwrap_or(usize::MAX))",
                    ".take(usize::MAX)",
                ),
                (
                    "swap bit assignment",
                    "entry.bit = Some(bit);",
                    "entry.bit = Some(0);",
                ),
                (
                    "reorder closure projection",
                    "by_bit.iter().map(MarkingId::as_str)",
                    "by_bit.iter().rev().map(MarkingId::as_str)",
                ),
                (
                    "drop closure_rows",
                    "flow_core::closure_rows(&bit_paths)",
                    "Vec::new()",
                ),
            ],
            valid_catalog,
        );
        rejects(
            V2_MOD,
            &[(
                "redirect coverage_core",
                "mod coverage_core;",
                "#[path = \"other.rs\"] mod coverage_core;",
            )],
            coverage_module,
        );
    }

    #[test]
    fn a_reader_uses_no_other_label() {
        let reader = "fn read() { catalog.reading_label(ids) } fn write() { catalog.label(ids) }";
        for (source, function, accepted) in [
            (reader, Some("read"), true),
            (reader, Some("write"), false),
            (reader, Some("absent"), false),
            (reader, None, false),
            ("fn read() { catalog.reading_label(ids) }", None, true),
            ("fn read() { catalog.clearance_label(ids) }", None, true),
            (
                "fn read() { LabelCatalog::label(&catalog, catalog.reading_label(ids)) }",
                None,
                false,
            ),
            ("fn read() { catalog.closed_label(ids) }", None, false),
            (
                "fn read() { catalog.writing_label(&catalog.reading_label(ids)) }",
                None,
                false,
            ),
            ("fn read() {}", None, false),
        ] {
            assert_eq!(
                reads_by_marking(&parsed(source), function),
                accepted,
                "{source}"
            );
        }
    }

    #[test]
    fn flows_to_and_plumbing_reject_swaps_and_omissions() {
        let reordered = LATTICE.replacen(
            "from.level <= to.level\n            && (!from.local_only || to.local_only)",
            "(!from.local_only || to.local_only)\n            && from.level <= to.level",
            1,
        );
        assert_ne!(LATTICE, reordered);
        assert!(valid_catalog(&parsed(&reordered)));
        rejects(
            LATTICE,
            &[
                (
                    "swap flows_to params",
                    "pub fn flows_to(&self, from: &LabelSet, to: &LabelSet)",
                    "pub fn flows_to(&self, to: &LabelSet, from: &LabelSet)",
                ),
                (
                    "swap covers_bits args",
                    "covers_bits(from.bits, to.bits, &self.closure)",
                    "covers_bits(to.bits, from.bits, &self.closure)",
                ),
                ("drop level check", "from.level <= to.level", "true"),
                (
                    "change a writing label",
                    "written.overflow.retain(|id| !self.untrusted(id));",
                    "",
                ),
                (
                    "change a closed label",
                    "self.reading_label(known)",
                    "self.label(known)",
                ),
                (
                    "change a clearance label",
                    "..self.reading_label(ids)?",
                    "..self.label(ids)?",
                ),
                (
                    "drop locality check",
                    "(!from.local_only || to.local_only)",
                    "true",
                ),
                (
                    "swap integrity args",
                    "integrity_flows_to(from.integrity, to.integrity)",
                    "integrity_flows_to(to.integrity, from.integrity)",
                ),
                (
                    "swap overflow covers args",
                    "flow_core::covers(grant.as_str(), child.as_str())",
                    "flow_core::covers(child.as_str(), grant.as_str())",
                ),
                (
                    "skip bit grants in overflow",
                    "self.ids(to)",
                    "to.overflow.iter()",
                ),
                (
                    "swap bit_mask index",
                    "1_u64.checked_shl(bit).unwrap_or(0)",
                    "1_u64.checked_shl(63 - bit).unwrap_or(0)",
                ),
                (
                    "overwrite label bits",
                    "label.bits |= bit_mask(bit)",
                    "label.bits = bit_mask(bit)",
                ),
                (
                    "drop label overflow",
                    "label.overflow.insert(id.clone());",
                    "",
                ),
                (
                    "swap ids bit index",
                    "usize::try_from(bit).ok()?",
                    "usize::try_from(bit + 1).ok()?",
                ),
                ("drop ids overflow", ".chain(&label.overflow)", ""),
                (
                    "let an untrusted parent cover a trusted child",
                    "&& (self.untrusted(child) || !self.untrusted(grant))",
                    "",
                ),
                (
                    "drop names from a reading label",
                    "label.overflow.extend(untrusted.cloned());",
                    "",
                ),
                (
                    "shadow flow_core",
                    "use crate::ifc::{ClassificationLabel, flow_core};",
                    "use crate::ifc::ClassificationLabel;\nmod flow_core {}",
                ),
            ],
            valid_catalog,
        );
    }
}
