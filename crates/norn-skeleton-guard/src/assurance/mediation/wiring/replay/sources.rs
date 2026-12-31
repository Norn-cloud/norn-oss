use std::path::Path;

use syn::visit::Visit;
use syn::{Block, Expr, File, ImplItem, Item, Stmt, Type};

use super::super::{fail, parse};
use super::{
    only, required_imports, same_block, same_stmt, single_segment_ident, top_item_fn,
    ty_is_single_segment,
};
use crate::Violation;

const OBJECTS: &str = "crates/norn-cell/src/read/objects.rs";
const HOST: &str = "crates/norn-cell/src/host.rs";
const PUBLICATION: &str = "crates/norn-kernel/src/action_commit/v2_publication.rs";

const OBJECTS_IMPORTS: &[(&str, &[&str])] = &[
    ("HostReader", &["super", "HostReader"]),
    ("MAX_SAFE_INTEGER", &["crate", "engine", "MAX_SAFE_INTEGER"]),
    ("params", &["crate", "engine", "params"]),
    ("CellError", &["crate", "error", "CellError"]),
    ("VERSIONS", &["crate", "system", "VERSIONS"]),
];

const HOST_IMPORTS: &[(&str, &[&str])] = &[
    ("CommitView", &["norn_kernel", "CommitView"]),
    ("FactKey", &["norn_kernel", "FactKey"]),
    ("FactVersion", &["norn_kernel", "FactVersion"]),
    ("CellError", &["crate", "error", "CellError"]),
    ("HostReader", &["crate", "read", "HostReader"]),
    ("MAIN_WORLD", &["crate", "store", "MAIN_WORLD"]),
];

const PUB_IMPORTS: &[(&str, &[&str])] = &[
    ("BTreeMap", &["std", "collections", "BTreeMap"]),
    ("BTreeSet", &["std", "collections", "BTreeSet"]),
    ("ReadPath", &["norn_ir", "v2", "core", "ReadPath"]),
    ("SourceCheck", &["super", "replay_core", "SourceCheck"]),
    (
        "check_publication_sources",
        &["super", "replay_core", "check_publication_sources"],
    ),
    (
        "reusable_source_version",
        &["super", "replay_core", "reusable_source_version"],
    ),
    ("CellCommit", &["crate", "cell_host", "CellCommit"]),
    ("CommitError", &["crate", "cell_host", "CommitError"]),
    ("FactKey", &["crate", "cell_host", "FactKey"]),
    ("FactVersion", &["crate", "cell_host", "FactVersion"]),
    ("KeyScope", &["crate", "commit", "KeyScope"]),
];

fn ty_eq(ty: &Type, pattern: &str) -> bool {
    syn::parse_str::<Type>(pattern).is_ok_and(|wanted| wanted == *ty)
}

fn inputs_match(sig: &syn::Signature, parameters: &str) -> bool {
    syn::parse_str::<syn::ItemFn>(&format!("fn expected({parameters}) {{}}"))
        .is_ok_and(|wanted| wanted.sig.inputs.iter().eq(sig.inputs.iter()))
}

pub(super) fn method<'a>(
    file: &'a File,
    owner: &str,
    trait_name: Option<&str>,
    name: &str,
    parameters: &str,
) -> Option<&'a Block> {
    let implementations = file.items.iter().filter_map(|item| {
        let Item::Impl(i) = item else { return None };
        let matching = match (&i.trait_, trait_name) {
            (Some((None, path, _)), Some(required)) => single_segment_ident(path, required),
            (None, None) => true,
            _ => false,
        };
        (matching && ty_is_single_segment(&i.self_ty, owner)).then_some(i)
    });
    let candidate = only(
        implementations
            .flat_map(|implementation| &implementation.items)
            .filter_map(|member| {
                let ImplItem::Fn(f) = member else { return None };
                (f.sig.ident == name).then_some(f)
            }),
    )?;
    inputs_match(&candidate.sig, parameters).then_some(&candidate.block)
}

fn valid_objects(file: &File) -> bool {
    let reader = |name| {
        method(
            file,
            "HostReader",
            None,
            name,
            "&self, world: &str, object_type: &str, id: &str",
        )
    };
    let query = r#"{
        self.check_live()?;
        let version: Option<i64> = self.conn.query_optional(
            &format!("SELECT \"version\" FROM \"{VERSIONS}\" WHERE \"world\" = ?1 AND \"root_type\" = ?2 AND \"id\" = ?3"),
            params![world, self.root_type(object_type)?, id],
            |row| row.get(0),
        )?;
        crate::history_selection::decode_high_water(version, MAX_SAFE_INTEGER)
            .ok_or(CellError::OutOfRange("version"))
    }"#;
    let lookup = "{ self.high_water(world, object_type, id) }";
    let root = "{
        self.check_live()?;
        crate::history_selection::storage_root(object_type, self.model.chain(object_type)?)
            .ok_or_else(|| CellError::UnknownObjectType(object_type.to_owned()))
    }";
    required_imports(file, OBJECTS_IMPORTS)
        && reader("version").is_some_and(|b| same_block(b, lookup))
        && reader("high_water").is_some_and(|b| same_block(b, query))
        && method(
            file,
            "HostReader",
            None,
            "root_type",
            "&self, object_type: &str",
        )
        .is_some_and(|b| same_block(b, root))
}

fn valid_guard_view(file: &File) -> bool {
    let reader = file.items.iter().any(|item| {
        let Item::Struct(view) = item else {
            return false;
        };
        view.ident == "GuardView"
            && only(view.fields.iter()).is_some_and(|f| ty_eq(&f.ty, "&'r HostReader<'c, S>"))
    });
    let propagates = file.items.iter().any(|item| {
        let Item::Impl(view) = item else { return false };
        ty_is_single_segment(&view.self_ty, "GuardView")
            && view.trait_.as_ref().is_some_and(|(_, path, _)| single_segment_ident(path, "CommitView"))
            && view.items.iter().any(|member| {
                matches!(member, ImplItem::Type(t) if t.ident == "Error" && ty_eq(&t.ty, "CellError"))
            })
    });
    let adapter = method(
        file,
        "GuardView",
        Some("CommitView"),
        "version",
        "&self, key: &FactKey",
    );
    reader && propagates && adapter.is_some_and(|b| same_block(b, "{version_of(self.0, key)}"))
}

fn valid_host(file: &File) -> bool {
    let read = "{reader.version(MAIN_WORLD, key.object_type.as_str(), &key.key).map(FactVersion)}";
    required_imports(file, HOST_IMPORTS)
        && valid_guard_view(file)
        && top_item_fn(file, "version_of", &["reader", "key"]).is_some_and(|f| {
            inputs_match(&f.sig, "reader: &HostReader<'_, S>, key: &FactKey")
                && same_block(&f.block, read)
        })
}

fn captured_sources(block: &Block) -> bool {
    let [held, init, claims, Stmt::Expr(Expr::Call(some), None)] = block.stmts.as_slice() else {
        return false;
    };
    let Some(Expr::Call(boxed)) = some.args.first() else {
        return false;
    };
    let Some(Expr::Struct(fields)) = boxed.args.first() else {
        return false;
    };
    let mut exits = super::StageProbe::new();
    block.stmts.iter().skip(1).for_each(|s| exits.visit_stmt(s));
    let collect = "let sources = rows.values().collect::<BTreeSet<_>>().into_iter()
        .map(|(key, version)| (key.clone(), version.0)).collect();";
    let claim_collect = "let claims = delta.consume.iter()
        .map(|claim| Some(claim_key(&types.try_canonical_claim(claim)?).key))
        .collect::<Option<BTreeSet<String>>>()?;";
    let make_some = syn::parse_str::<Expr>("Some").is_ok_and(|wanted| wanted == *some.func);
    let make_box = syn::parse_str::<Expr>("Box::new").is_ok_and(|wanted| wanted == *boxed.func);
    let field = |name: &str| {
        only(
            fields
                .fields
                .iter()
                .filter(|f| matches!(&f.member, syn::Member::Named(n) if n == name)),
        )
    };
    exits.returns == 0
        && same_stmt(held, "if !slot.holds(record) { return None; }")
        && same_stmt(init, collect)
        && same_stmt(claims, claim_collect)
        && some.args.len() == 1
        && make_some
        && boxed.args.len() == 1
        && make_box
        && fields.path.is_ident("Self")
        && fields.rest.is_none()
        && field("slot").is_some_and(|f| {
            syn::parse_str::<Expr>("slot.key().key.clone()").is_ok_and(|wanted| wanted == f.expr)
        })
        && field("sources")
            .is_some_and(|f| matches!(&f.expr, Expr::Path(p) if p.path.is_ident("sources")))
}

fn publication_check(block: &Block) -> bool {
    let [
        authorize,
        compared,
        observed,
        each,
        Stmt::Expr(result, None),
    ] = block.stmts.as_slice()
    else {
        return false;
    };
    let slot = "if !self.matches_slot(&commit.writes) {
        return Err(CommitError::ObservationAuthorization);
    }";
    let staged =
        "let compared: BTreeMap<_, _> = commit.reads.iter().map(|read| (&read.key, read.expected))
        .chain(commit.writes.iter().map(|write| (&write.key, write.expected)),).collect();";
    let loop_body = "for (key, expected) in &self.sources {
        let staged = compared.get(key).map(|version| version.0);
        let current = match reusable_source_version(*expected, staged) {
            Some(held) => held,
            None => version(key)?.0,
        };
        observed.push(current);
    }";
    let decide = "match check_publication_sources(&self.sources, &observed) {
        SourceCheck::Current => Ok(()),
        SourceCheck::Incomplete => Err(CommitError::ObservationAuthorization),
        SourceCheck::Changed(index, expected, actual) => {
            let (key, _) = self.sources.get(index).ok_or(CommitError::ObservationAuthorization)?;
            Err(CommitError::Conflict {
                key: key.clone(),
                expected: FactVersion(expected),
                current: FactVersion(actual),
            })
        }
    }";
    let allocate = "let mut observed = Vec::with_capacity(self.sources.len());";
    same_stmt(authorize, slot)
        && same_stmt(compared, staged)
        && (same_stmt(observed, allocate) || same_stmt(observed, "let mut observed = Vec::new();"))
        && same_stmt(each, loop_body)
        && syn::parse_str::<Expr>(decide).is_ok_and(|wanted| *result == wanted)
}

fn valid_publication(file: &File) -> bool {
    let capture = "record: &ActionCallRecord, slot: &VacantSlot<'_>, delta: &ClaimDelta,
        rows: &BTreeMap<ReadPath, (FactKey, FactVersion)>, types: KeyScope<'_>";
    let check = "&self, commit: &CellCommit<E,C,T>,
        mut version: impl FnMut(&FactKey) -> Result<FactVersion, CommitError<X>>";
    required_imports(file, PUB_IMPORTS)
        && method(file, "Publication", None, "capture", capture).is_some_and(captured_sources)
        && method(file, "Publication", None, "check", check).is_some_and(publication_check)
}

pub(super) fn forwarded(file: &File) -> bool {
    let args = "&self, commit: &crate::CellCommit<E,C,T>,
        version: impl FnMut(&FactKey) -> Result<crate::FactVersion,crate::CommitError<X>>";
    method(file, "V2Admitted", None, "check_publication", args)
        .is_some_and(|b| same_block(b, "{ self.publication.check(commit, version) }"))
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    if !valid_objects(&parse(root, OBJECTS)?) {
        fail(
            findings,
            "high-water version read",
            "HostReader::version and HostReader::high_water must query VERSIONS by world, root_type, and id and decode through history_selection::decode_high_water",
        );
    }
    if !valid_host(&parse(root, HOST)?) {
        fail(
            findings,
            "host version view",
            "version_of and GuardView::version must delegate typed HostReader versions in MAIN_WORLD to FactVersion",
        );
    }
    if !valid_publication(&parse(root, PUBLICATION)?) {
        fail(
            findings,
            "v2 publication source versions",
            "Publication::capture and Publication::check must preserve captured source versions, authorize slot writes, reuse only reusable_source_version matches, and report SourceCheck conflicts",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::super::parsed;
    use super::{valid_host, valid_objects, valid_publication};

    fn rejects(source: &str, cases: &[(&str, &str)], check: fn(&syn::File) -> bool) {
        for &(old, new) in cases {
            let mutant = source.replacen(old, new, 1);
            assert!(mutant != source && !check(&parsed(&mutant)), "{old}");
        }
    }

    #[test]
    fn objects_high_water_query_and_decode_are_guarded() {
        let src = include_str!("../../../../../../../crates/norn-cell/src/read/objects.rs");
        assert!(valid_objects(&parsed(src)));
        let ok = format!("{src}\nfn unrelated_helper() {{}}\n#[cfg(test)] fn high_water() {{}}");
        assert!(valid_objects(&parsed(&ok)));
        assert!(!valid_objects(&parsed(&format!(
            "{src}\nconst VERSIONS: &str = \"\";"
        ))));
        rejects(
            src,
            &[
                (
                    "self.check_live()?;\n        let version: Option<i64>",
                    "let version: Option<i64>",
                ),
                (
                    "storage_root(object_type, self.model.chain(object_type)?)",
                    "storage_root(object_type, self.model.chain(other)?)",
                ),
                ("let version: Option<i64> =", "let version: Option<u64> ="),
                (r#"FROM \"{VERSIONS}\""#, r#"FROM \"{FACT_VALUES}\""#),
                (r#" AND \"root_type\" = ?2"#, ""),
                (
                    "params![world, self.root_type(object_type)?, id]",
                    "params![world, object_type, id]",
                ),
                (
                    "params![world, self.root_type(object_type)?, id]",
                    "params![id, self.root_type(object_type)?, world]",
                ),
                ("|row| row.get(0)", "|row| row.get(1)"),
                (
                    "decode_high_water(version, MAX_SAFE_INTEGER)",
                    "decode_high_water(version, i64::MAX)",
                ),
                (
                    r#".ok_or(CellError::OutOfRange("version"))"#,
                    ".unwrap_or(0)",
                ),
                ("self.high_water(world, object_type, id)", "Ok(0)"),
            ],
            valid_objects,
        );
    }

    #[test]
    fn host_typed_version_of_and_guard_view_are_guarded() {
        let src = include_str!("../../../../../../../crates/norn-cell/src/host.rs");
        assert!(valid_host(&parsed(src)));
        let ok = format!("{src}\nfn unrelated_helper() {{}}\n#[cfg(test)] fn version_of() {{}}");
        assert!(valid_host(&parsed(&ok)));
        assert!(!valid_host(&parsed(&format!(
            "{src}\nconst MAIN_WORLD: &str = \"\";"
        ))));
        rejects(
            src,
            &[
                (
                    "reader: &HostReader<'_, S>,",
                    "reader: &OtherReader<'_, S>,",
                ),
                (
                    ".version(MAIN_WORLD, key.object_type.as_str(), &key.key)",
                    ".version(\"other\", key.object_type.as_str(), &key.key)",
                ),
                (
                    ".version(MAIN_WORLD, key.object_type.as_str(), &key.key)",
                    ".version(MAIN_WORLD, &key.key, key.object_type.as_str())",
                ),
                (
                    ".version(MAIN_WORLD, key.object_type.as_str(), &key.key)\n        .map(FactVersion)",
                    ".version(MAIN_WORLD, key.object_type.as_str(), &key.key)\n        .map(|_| FactVersion::ABSENT)",
                ),
                (
                    "struct GuardView<'r, 'c, S: SqlEngine>(pub(crate) &'r HostReader<'c, S>);",
                    "struct GuardView<'r, 'c, S: SqlEngine>(pub(crate) &'r OtherReader<'c, S>);",
                ),
                ("type Error = CellError;", "type Error = ();"),
                ("version_of(self.0, key)", "Ok(FactVersion::ABSENT)"),
            ],
            valid_host,
        );
    }

    #[test]
    fn publication_capture_and_source_check_propagation_are_guarded() {
        let src = include_str!(
            "../../../../../../../crates/norn-kernel/src/action_commit/v2_publication.rs"
        );
        assert!(valid_publication(&parsed(src)));
        let ok = src.replacen("Vec::with_capacity(self.sources.len())", "Vec::new()", 1);
        assert!(ok != src && valid_publication(&parsed(&ok)));
        assert!(!valid_publication(&parsed(&format!(
            "{src}\nfn reusable_source_version() {{}}"
        ))));
        rejects(
            src,
            &[
                ("(key.clone(), version.0)", "(key.clone(), 0)"),
                ("!slot.holds(record)", "false"),
                (
                    "slot: slot.key().key.clone(),",
                    "slot: record.turn.clone(),",
                ),
                (
                    "            sources,\n        }))",
                    "            sources: Vec::new(),\n        }))",
                ),
                ("!self.matches_slot(&commit.writes)", "false"),
                ("let compared:", "return Ok(());\n        let compared:"),
                (
                    "(&read.key, read.expected)",
                    "(&read.key, FactVersion::ABSENT)",
                ),
                (
                    "(&write.key, write.expected)",
                    "(&write.key, FactVersion::ABSENT)",
                ),
                (
                    "compared.get(key).map(|version| version.0)",
                    "Some(*expected)",
                ),
                (
                    "reusable_source_version(*expected, staged)",
                    "Some(*expected)",
                ),
                ("Some(held) => held", "Some(_) => 0"),
                ("None => version(key)?.0", "None => *expected"),
                ("observed.push(current);", "observed.push(*expected);"),
                (
                    "let mut observed = Vec::with_capacity(self.sources.len());",
                    "let mut observed = Vec::with_capacity(self.sources.len());\n        observed.push(0);",
                ),
                (
                    "check_publication_sources(&self.sources, &observed)",
                    "SourceCheck::Current",
                ),
                (
                    "SourceCheck::Incomplete => Err(CommitError::ObservationAuthorization),",
                    "SourceCheck::Incomplete => Ok(()),",
                ),
                (
                    "expected: FactVersion(expected),\n                    current: FactVersion(actual),",
                    "expected: FactVersion(actual),\n                    current: FactVersion(expected),",
                ),
            ],
            valid_publication,
        );
    }
}
