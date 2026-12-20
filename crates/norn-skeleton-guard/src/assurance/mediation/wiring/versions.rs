use std::path::Path;

use syn::{Block, Expr, File, FnArg, Item, Pat, Stmt};

use super::{body, fail, parse, same_body};
use crate::Violation;

const SRC: &str = "crates/norn-kernel/src/commit/mod.rs";
const FACT_VER: &str = "{ if let Some((key, expected, actual)) = crate::commit_versions::compare_version(key, expected.0, observed.map(|version| version.0)).map_err(CommitError::Host)? { return Err(CommitError::Conflict { key: key.clone(), expected: FactVersion(expected), current: FactVersion(actual), }); } Ok(()) }";
const LINK_VER: &str = "if let Some((key, expected, actual)) = crate::commit_versions::compare_version(&link.key, link.expected.0, view.link_version(&canonical).map(|version| version.0),).map_err(CommitError::Host)? { return Err(CommitError::LinkConflict { key: Box::new(key.clone()), expected: FactVersion(expected), current: FactVersion(actual), }); }";
const WRITE_CHK: &str = "check_fact_version(&write.key, write.expected, Ok(current))?";

fn expr_eq(e: &Expr, s: &str) -> bool {
    syn::parse_str::<Expr>(s).is_ok_and(|w| *e == w)
}

fn plain(p: &Pat, n: &str) -> bool {
    matches!(p, Pat::Ident(id) if id.ident == n && id.mutability.is_none() && id.by_ref.is_none() && id.subpat.is_none())
}

fn pat_has(p: &Pat, names: &[&str]) -> bool {
    matches!(p, Pat::Ident(id) if names.iter().copied().any(|n| id.ident == n))
        || matches!(p, Pat::Type(t) if pat_has(&t.pat, names))
        || matches!(p, Pat::Tuple(t) if t.elems.iter().any(|e| pat_has(e, names)))
        || matches!(p, Pat::Reference(r) if pat_has(&r.pat, names))
}

fn only_stmt<'a, T>(b: &'a Block, mut f: impl FnMut(&'a Stmt) -> Option<T>) -> Option<(usize, T)> {
    use Expr::{Break, Continue, Return};
    let mut it = b
        .stmts
        .iter()
        .enumerate()
        .filter_map(|(i, s)| Some((i, f(s)?)));
    let (i, v) = it.next().filter(|_| it.next().is_none())?;
    let ok = |s: &Stmt| !matches!(s, Stmt::Expr(Continue(_) | Break(_) | Return(_), _));
    b.stmts.iter().take(i).all(ok).then_some((i, v))
}

fn shadows(b: &Block, names: &[&str]) -> bool {
    b.stmts.iter().any(|s| match s {
        Stmt::Local(l) => pat_has(&l.pat, names),
        Stmt::Item(_) => true,
        Stmt::Expr(_, _) | Stmt::Macro(_) => false,
    })
}

fn fn_params(f: &File, name: &str, ps: &[&str]) -> bool {
    let mut it = f.items.iter().filter_map(|i| {
        let Item::Fn(g) = i else { return None };
        (g.sig.ident == name).then_some(&g.sig.inputs)
    });
    let ok = |a: &FnArg, w: &str| matches!(a, FnArg::Typed(t) if plain(&t.pat, w));
    it.next()
        .filter(|_| it.next().is_none())
        .is_some_and(|xs| xs.len() == ps.len() && xs.iter().zip(ps).all(|(a, w)| ok(a, w)))
}

fn local_pos(b: &Block, name: &str, expr: &str) -> Option<usize> {
    let (i, l) = only_stmt(b, |s| {
        let Stmt::Local(l) = s else { return None };
        pat_has(&l.pat, &[name]).then_some(l)
    })?;
    let init = l.init.as_ref().filter(|v| v.diverge.is_none())?;
    (plain(&l.pat, name) && expr_eq(&init.expr, expr)).then_some(i)
}

fn stmt_pos(b: &Block, s: &str) -> Option<usize> {
    let w = syn::parse_str::<Expr>(s).ok()?;
    let ok = |t: &Stmt| matches!(t, Stmt::Expr(e, _) if *e == w).then_some(());
    Some(only_stmt(b, ok)?.0)
}

fn only_loop<'a>(b: &'a Block, pat: &str, iter: &str) -> Option<&'a Block> {
    let ok = |n: &syn::ExprForLoop| plain(&n.pat, pat) && expr_eq(&n.expr, iter);
    let (_, inner) = only_stmt(b, |s| match s {
        Stmt::Expr(Expr::ForLoop(n), _) if ok(n) => Some(&n.body),
        Stmt::Local(_) | Stmt::Item(_) | Stmt::Expr(_, _) | Stmt::Macro(_) => None,
    })?;
    Some(inner)
}

fn writes_ok(b: &Block) -> Option<()> {
    let lookup = "view.version(canonical.as_fact_key()).map_err(CommitError::Host)?";
    let is_put = "matches!(write.mutation, FactMutation::Put { .. })";
    let canon = (!shadows(b, &["model", "view", "write", "check_fact_version"]))
        .then(|| local_pos(b, "canonical", "model.canonical_key(&write.key)"))??;
    let curr = local_pos(b, "current", lookup)?;
    let (pos, br) = only_stmt(b, |s| match s {
        Stmt::Expr(Expr::If(n), _) if expr_eq(&n.cond, is_put) => Some(n),
        Stmt::Local(_) | Stmt::Item(_) | Stmt::Expr(_, _) | Stmt::Macro(_) => None,
    })?;
    let Expr::Block(eb) = br.else_branch.as_ref()?.1.as_ref() else {
        return None;
    };
    let arm = |x: &Block| {
        !shadows(x, &["write", "current", "check_fact_version"]) && stmt_pos(x, WRITE_CHK).is_some()
    };
    (canon < curr && curr < pos && arm(&br.then_branch) && arm(&eb.block)).then_some(())
}

fn loop_ok(c: &Block, pat: &str, field: &str, canon: &str, chk: &str) -> bool {
    only_loop(c, pat, &format!("&commit.{field}")).is_some_and(|b| {
        !shadows(b, &["model", "view", pat, "check_fact_version"])
            && local_pos(b, "canonical", &format!("model.{canon}(&{pat}.key)"))
                .zip(stmt_pos(b, chk))
                .is_some_and(|(k, p)| k < p)
    })
}

#[derive(Default)]
struct SeenFacts(usize);

impl<'ast> syn::visit::Visit<'ast> for SeenFacts {
    fn visit_ident(&mut self, ident: &'ast syn::Ident) {
        if ident == "seen_facts" {
            self.0 = self.0.saturating_add(1);
        }
    }
}

fn unique_facts(c: &Block) -> bool {
    let mut uses = SeenFacts::default();
    syn::visit::Visit::visit_block(&mut uses, c);
    if uses.0 != 3 {
        return false;
    }
    let Some((init, ())) = only_stmt(c, |s| {
        let Stmt::Local(l) = s else { return None };
        (pat_has(&l.pat, &["seen_facts"])
            && syn::parse_str::<Stmt>("let mut seen_facts = BTreeSet::new();")
                .is_ok_and(|wanted| *s == wanted))
        .then_some(())
    }) else {
        return false;
    };
    let mut previous = init;
    for (name, field) in [("read", "reads"), ("write", "writes")] {
        let Some((position, block)) = only_stmt(c, |s| {
            let Stmt::Expr(Expr::ForLoop(n), _) = s else {
                return None;
            };
            (plain(&n.pat, name) && expr_eq(&n.expr, &format!("&commit.{field}")))
                .then_some(&n.body)
        }) else {
            return false;
        };
        let refusal = format!(
            "if !seen_facts.insert(canonical.clone()) {{
             return Err(CommitError::DuplicateKey {{ key: {name}.key.clone(), }});
        }}"
        );
        if previous >= position
            || shadows(block, &["seen_facts"])
            || stmt_pos(block, &refusal) != Some(1)
        {
            return false;
        }
        previous = position;
    }
    true
}

fn selects_root(file: &File) -> bool {
    same_body(
        file,
        "try_canonical_key",
        "{
        let path = self.catalog.checked_counter_path(&key.object_type)?;
        let (root, id) = crate::counter_identity::canonical_fact(key.object_type.as_str(), &key.key, &path);
        Some(CanonicalKey::from_canonical(FactKey::new(root, id)))
    }",
    ) && same_body(
        file,
        "try_canonical_claim",
        "{
        let path = self.catalog.checked_counter_path(&claim.object_type)?;
        let (root, id) = crate::counter_identity::canonical_fact(claim.object_type.as_str(), &claim.object_id, &path,);
        Some(CanonicalKey::from_canonical(FactKey::new(root, id)))
    }",
    ) && same_body(
        file,
        "canonical_key",
        "{
        let path = self.catalog.counter_path(&key.object_type);
        let (root, id) = crate::counter_identity::canonical_fact(key.object_type.as_str(), &key.key, &path);
        CanonicalKey::from_canonical(FactKey::new(root, id))
    }",
    ) && same_body(
        file,
        "canonical_claim",
        "{
        let path = self.catalog.counter_path(&claim.object_type);
        let (root, id) = crate::counter_identity::canonical_fact(claim.object_type.as_str(), &claim.object_id, &path,);
        CanonicalKey::from_canonical(FactKey::new(root, id))
    }",
    ) && same_body(
        file,
        "canonical",
        "{
        let path = self.catalog.counter_path(&key.object_type);
        let (root, id) = crate::counter_identity::canonical_fact(key.object_type.as_str(), &key.key, &path);
        FactKey::new(root, id)
    }",
    )
}

fn valid(file: &File) -> bool {
    let sigs = selects_root(file)
        && fn_params(file, "check_fact_version", &["key", "expected", "observed"])
        && same_body(file, "check_fact_version", FACT_VER)
        && fn_params(file, "check_commit", &["commit", "model", "view"]);
    let read =
        "check_fact_version(&read.key, read.expected, view.version(canonical.as_fact_key()),)?";
    sigs && body(file, "check_commit").is_some_and(|c| {
        let writes = only_loop(c, "write", "&commit.writes").and_then(writes_ok);
        !shadows(c, &["commit", "model", "view", "check_fact_version"])
            && unique_facts(c)
            && loop_ok(c, "read", "reads", "canonical_key", read)
            && writes.is_some()
            && loop_ok(c, "link", "links", "canonical_link", LINK_VER)
    })
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let msg = "check_fact_version and check_commit must compare canonical view versions via commit_versions::compare_version for reads, puts, deletes and links and propagate every conflict or host error";
    if !valid(&parse(root, SRC)?) {
        fail(findings, "commit version checks", msg);
    }
    Ok(())
}

#[test]
fn commit_version_checks_cover_reads_writes_and_links() {
    let src = include_str!("../../../../../../crates/norn-kernel/src/commit/mod.rs");
    let ok = src.replacen("has_deletes = true;", "has_deletes = true; let _ = ();", 1);
    assert!(valid(&super::parsed(src)) && src != ok && valid(&super::parsed(&ok)));
    for (old, new) in [
        (
            "counter_path(&key.object_type)",
            "counter_path(&other.object_type)",
        ),
        ("&key.key, &path", "&key.key, &[]"),
        ("FactKey::new(root, id)", "FactKey::new(id, root)"),
        (
            "FactKey::new(root, id)
    }

    #[must_use]
    pub fn canonical_link",
            "key.clone()
    }

    #[must_use]
    pub fn canonical_link",
        ),
        ("observed.map(|version| version.0)", "Ok(expected.0)"),
        ("CommitError::Conflict", "CommitError::LinkConflict"),
        ("let mut seen_facts", "let view = view; let mut seen_facts"),
        (
            "view.version(canonical.as_fact_key()),\n        )?;",
            "view.version(&read.key),\n        )?;",
        ),
        (
            "view.version(canonical.as_fact_key()),\n        )?;",
            "view.version(canonical.as_fact_key()),\n        );",
        ),
        ("let live =", "let current = write.expected; let live ="),
        ("Ok(current))?;", "Ok(write.expected))?;"),
        (
            "} else {\n            check_fact_version(&write.key, write.expected, Ok(current))?;",
            "} else {",
        ),
        (
            "let mut written = Vec::with_capacity(commit.writes.len());",
            "seen_facts.clear(); let mut written = Vec::with_capacity(commit.writes.len());",
        ),
        ("if !seen_facts.insert(canonical.clone())", "if false"),
        (
            "key: write.key.clone(),\n            });\n        }\n        let current",
            "key: canonical.clone(),\n            });\n        }\n        let current",
        ),
        ("link_version(&canonical)", "link_version(&link.key)"),
        (
            ")\n        .map_err(CommitError::Host)?",
            ")\n        .ok().flatten()",
        ),
    ] {
        let mutant = src.replacen(old, new, 1);
        assert!(src != mutant && !valid(&super::parsed(&mutant)), "{old}");
    }
}
