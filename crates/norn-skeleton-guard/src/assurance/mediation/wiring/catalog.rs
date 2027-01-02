use super::{body, fail, is_ident, parse};
use crate::Violation;
use std::path::Path;
use syn::visit::{self, Visit};

mod counters;

fn path_is(expr: &syn::Expr, expected: &[&str]) -> bool {
    matches!(expr, syn::Expr::Path(path)
        if path.path.segments.iter().map(|segment| segment.ident.to_string()).eq(expected.iter().copied()))
}

fn method<'a>(expr: &'a syn::Expr, name: &str) -> Option<&'a syn::ExprMethodCall> {
    let syn::Expr::MethodCall(call) = expr else {
        return None;
    };
    (call.method == name).then_some(call)
}

fn tail(block: &syn::Block) -> Option<&syn::Expr> {
    let syn::Stmt::Expr(expr, None) = block.stmts.last()? else {
        return None;
    };
    Some(expr)
}

fn argument_field(call: &syn::ExprMethodCall, index: usize, head: &str, fields: &[&str]) -> bool {
    call.args.iter().nth(index).is_some_and(|expr| {
        matches!(expr, syn::Expr::Reference(reference)
            if field_chain(&reference.expr, head, fields))
    })
}

fn argument_self_method(call: &syn::ExprMethodCall, index: usize, name: &str) -> bool {
    call.args.iter().nth(index).is_some_and(|expr| {
        method(expr, name).is_some_and(|nested| {
            is_ident(nested.receiver.as_ref(), "self") && nested.args.is_empty()
        })
    })
}

fn type_catalog_tail(expr: &syn::Expr) -> bool {
    let Some(work) = method(expr, "with_definition_work") else {
        return false;
    };
    let Some(reversals) = method(&work.receiver, "with_reversals") else {
        return false;
    };
    let Some(aggregates) = method(&reversals.receiver, "with_derived_aggregates") else {
        return false;
    };
    let Some(settings) = method(&aggregates.receiver, "with_settings") else {
        return false;
    };
    let Some(properties) = method(&settings.receiver, "with_property_types") else {
        return false;
    };
    let Some(stated) = method(&properties.receiver, "with_stated_interfaces") else {
        return false;
    };
    let Some(interfaces) = method(&stated.receiver, "with_interfaces") else {
        return false;
    };
    let syn::Expr::Call(indexed) = interfaces.receiver.as_ref() else {
        return false;
    };
    path_is(&indexed.func, &["norn_kernel", "TypeCatalog", "from_indexed_types"])
        && indexed.args.len() == 1
        && argument_field(settings, 0, "self", &["inner", "setting_artifacts"])
        && argument_field(
            aggregates,
            0,
            "self",
            &["inner", "stated_markings", "derived_aggregates"],
        )
        && argument_field(
            reversals,
            0,
            "self",
            &["inner", "stated_markings", "reversals"],
        )
        && argument_self_method(properties, 0, "property_types")
        && argument_self_method(interfaces, 0, "interfaces")
        && argument_field(stated, 0, "self", &["inner", "stated_markings", "interfaces"])
        && indexed.args.first().is_some_and(|arg| matches!(arg, syn::Expr::Reference(reference)
            if field_chain(&reference.expr, "self", &["inner", "types"])))
        && work.args.len() == 1
        && work.args.first().is_some_and(|expr| matches!(expr, syn::Expr::Call(clone)
            if path_is(&clone.func, &["Arc", "clone"])
                && clone.args.len() == 1
                && clone.args.first().is_some_and(|arg| matches!(arg, syn::Expr::Reference(reference)
                    if field_chain(&reference.expr, "self", &["inner", "definition_work"])))))
}

fn catalog_constructor(block: &syn::Block) -> bool {
    tail(block).is_some_and(|expr| {
        method(expr, "with_governing_laws").is_some_and(|laws| {
            laws.args.len() == 1
                && argument_self_method(laws, 0, "law_artifacts")
                && method(&laws.receiver, "type_catalog").is_some_and(|catalog| {
                    is_ident(catalog.receiver.as_ref(), "self") && catalog.args.is_empty()
                })
        })
    })
}

fn field_chain(expr: &syn::Expr, head: &str, fields: &[&str]) -> bool {
    let mut current = expr;
    for name in fields.iter().rev() {
        let syn::Expr::Field(field) = current else {
            return false;
        };
        if !matches!(&field.member, syn::Member::Named(member) if member == name) {
            return false;
        }
        current = &field.base;
    }
    is_ident(current, head)
}

fn bound_once(block: &syn::Block, name: &str, expression: &str) -> bool {
    struct Bindings<'a> {
        name: &'a str,
        expected: syn::Expr,
        count: usize,
        valid: bool,
    }

    impl<'ast> Visit<'ast> for Bindings<'_> {
        fn visit_pat_ident(&mut self, node: &'ast syn::PatIdent) {
            if node.ident == self.name {
                self.count = self.count.saturating_add(1);
            }
            visit::visit_pat_ident(self, node);
        }

        fn visit_local(&mut self, node: &'ast syn::Local) {
            if let syn::Pat::Ident(pattern) = &node.pat
                && pattern.ident == self.name
                && pattern.mutability.is_none()
                && pattern.by_ref.is_none()
                && pattern.subpat.is_none()
                && node
                    .init
                    .as_ref()
                    .is_some_and(|init| *init.expr == self.expected)
            {
                self.valid = true;
            }
            visit::visit_local(self, node);
        }
    }

    let Ok(expected) = syn::parse_str(expression) else {
        return false;
    };
    let mut bindings = Bindings {
        name,
        expected,
        count: 0,
        valid: false,
    };
    bindings.visit_block(block);
    bindings.count == 1 && bindings.valid
}

fn native_catalog(block: &syn::Block) -> bool {
    bound_once(block, "model", "cell.owner().model().clone()")
        && bound_once(block, "catalog", "model.action_catalog()")
}

fn valid_native(block: &syn::Block) -> bool {
    let contract = "cell.with_definitions_version(retained.version, |cell| match mode {
        Execution::Preview => {
            norn_kernel::action_commit::preflight_action(cell, &catalog, &call, &authority)
                .map(|()| None)
        }
        Execution::Replay => norn_kernel::action_commit::v2_exec::replay_action(
            cell, &catalog, &call, &authority,
        ).map(Some),
        Execution::Commit => commit_action(cell, &catalog, &call, &authority).map(Some),
    })";
    native_catalog(block)
        && block.stmts.iter().any(|statement| {
            let syn::Stmt::Local(local) = statement else {
                return false;
            };
            let Some(initializer) = &local.init else {
                return false;
            };
            let syn::Expr::Try(outer) = &*initializer.expr else {
                return false;
            };
            let Some(error) = method(&outer.expr, "map_err") else {
                return false;
            };
            let syn::Expr::Try(inner) = &*error.receiver else {
                return false;
            };
            let Some(host) = method(&inner.expr, "map_err") else {
                return false;
            };
            matches!(&local.pat, syn::Pat::Ident(name) if name.ident == "result")
                && syn::parse_str::<syn::Expr>(contract).is_ok_and(|expr| expr == *host.receiver)
        })
}

fn valid_review(block: &syn::Block) -> bool {
    native_catalog(block) && has_sink(block, "propose_stored", 1)
}

fn valid_timer(block: &syn::Block) -> bool {
    native_catalog(block) && has_sink(block, "commit_action", 1)
}

fn never_commits(file: &syn::File) -> bool {
    struct Commits(bool);
    impl Commits {
        fn name(&mut self, name: &syn::Ident) {
            let name = name.to_string();
            let name = name.strip_prefix("r#").unwrap_or(&name);
            self.0 |= name.starts_with("commit") || name.starts_with("decide");
        }

        fn tokens(&mut self, stream: proc_macro2::TokenStream) {
            for tree in stream {
                match tree {
                    proc_macro2::TokenTree::Ident(name) => self.name(&name),
                    proc_macro2::TokenTree::Group(group) => self.tokens(group.stream()),
                    proc_macro2::TokenTree::Literal(_) | proc_macro2::TokenTree::Punct(_) => {}
                }
            }
        }
    }
    impl<'ast> Visit<'ast> for Commits {
        fn visit_ident(&mut self, node: &'ast syn::Ident) {
            self.name(node);
        }
        fn visit_use_glob(&mut self, _: &'ast syn::UseGlob) {
            self.0 = true;
        }
        fn visit_macro(&mut self, node: &'ast syn::Macro) {
            self.0 |= !["format", "json", "matches"]
                .iter()
                .any(|known| node.path.is_ident(known));
            self.tokens(node.tokens.clone());
            visit::visit_macro(self, node);
        }
    }
    let mut commits = Commits(false);
    commits.visit_file(file);
    !commits.0
}

fn ref_binding(expr: &syn::Expr, variable: &str) -> bool {
    matches!(expr, syn::Expr::Reference(reference) if is_ident(&reference.expr, variable))
}

struct Sink<'a> {
    function: &'a str,
    position: usize,
    calls: usize,
    catalog_calls: usize,
}

impl<'ast> Visit<'ast> for Sink<'_> {
    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if path_is_last(&node.func, self.function) {
            self.calls = self.calls.saturating_add(1);
            if node
                .args
                .iter()
                .nth(self.position)
                .is_some_and(|arg| ref_binding(arg, "catalog"))
            {
                self.catalog_calls = self.catalog_calls.saturating_add(1);
            }
        }
        visit::visit_expr_call(self, node);
    }
}

fn path_is_last(expr: &syn::Expr, expected: &str) -> bool {
    matches!(expr, syn::Expr::Path(path)
        if path.path.segments.last().is_some_and(|segment| segment.ident == expected))
}

fn has_sink(block: &syn::Block, function: &str, position: usize) -> bool {
    let mut sink = Sink {
        function,
        position,
        calls: 0,
        catalog_calls: 0,
    };
    sink.visit_block(block);
    sink.calls == 1 && sink.catalog_calls == 1
}

fn valid_final_check(block: &syn::Block) -> bool {
    struct FinalCheck {
        expected: syn::ExprMethodCall,
        calls: usize,
        valid: bool,
    }
    impl<'ast> Visit<'ast> for FinalCheck {
        fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
            if node.method == "check" {
                self.calls = self.calls.saturating_add(1);
                self.valid = *node == self.expected;
            }
            visit::visit_expr_method_call(self, node);
        }
    }
    let Ok(syn::Expr::MethodCall(expected)) = syn::parse_str(
        "Proposed::new(&commit).authorize(owned_rows, stamp)?.check(&CommitModel::new(&catalog), &GuardView(reader))",
    ) else {
        return false;
    };
    let mut check = FinalCheck {
        expected,
        calls: 0,
        valid: false,
    };
    check.visit_block(block);
    bound_once(block, "model", "reader.model()")
        && bound_once(block, "catalog", "model.action_catalog()")
        && check.calls == 1
        && check.valid
}

fn server_routes(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let native = parse(root, "crates/norn-api/src/actions/v2/native.rs")?;
    let execute = body(&native, "execute");
    if !execute.is_some_and(valid_native) {
        fail(
            findings,
            "action catalog",
            "native preview, replay, and commit must pass the model action catalog",
        );
    }

    let review = parse(root, "crates/norn-api/src/actions/v2/native/review.rs")?;
    if !body(&review, "review").is_some_and(valid_review) {
        fail(
            findings,
            "review catalog",
            "stored review proposals must pass the model action catalog",
        );
    }

    let hosted = parse(root, "crates/norn-api/src/actions/v2.rs")?;
    if !never_commits(&hosted) {
        fail(
            findings,
            "hosted action commit",
            "the action routes must leave every decision and commit to the native path",
        );
    }

    let timers = parse(root, "crates/norn-api/src/actions/timers.rs")?;
    let delivery = body(&timers, "commit_timer_delivery");
    if !delivery.is_some_and(valid_timer) {
        fail(
            findings,
            "timer catalog",
            "timer delivery commits must pass the model action catalog",
        );
    }
    Ok(())
}

fn final_commit_check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let host = parse(root, "crates/norn-cell/src/host.rs")?;
    let admitted = body(&host, "commit_admitted");
    let Some(block) = admitted else {
        fail(
            findings,
            "final commit catalog",
            "commit admission must construct and pass its action catalog",
        );
        return Ok(());
    };
    if !valid_final_check(block) {
        fail(
            findings,
            "final commit catalog",
            "the final commit guard must validate with its model action catalog",
        );
    }
    Ok(())
}

fn valid_model(model: &syn::File) -> bool {
    body(model, "action_catalog").is_some_and(catalog_constructor)
        && body(model, "type_catalog")
            .and_then(tail)
            .is_some_and(type_catalog_tail)
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let model = parse(root, "crates/norn-cell/src/model.rs")?;
    counters::check(root, &model, findings)?;
    if !valid_model(&model) {
        fail(
            findings,
            "action catalog definition",
            "action catalog must retain indexed types, settings, and governing laws",
        );
    }
    server_routes(root, findings)?;
    final_commit_check(root, findings)
}

#[cfg(test)]
mod tests {
    use super::{
        check, never_commits, type_catalog_tail, valid_model, valid_native, valid_review,
        valid_timer,
    };
    use crate::Violation;
    use crate::assurance::mediation::wiring::parsed;

    #[test]
    fn model_action_catalog_keeps_type_setting_and_law_inputs() {
        let source = include_str!("../../../../../../crates/norn-cell/src/model.rs");
        let file = parsed(source);
        assert!(valid_model(&file));
        let type_body = super::body(&file, "type_catalog").unwrap();
        assert!(type_catalog_tail(super::tail(type_body).unwrap()));
        for (old, new) in [
            (
                ".with_settings(&self.inner.setting_artifacts)",
                ".with_settings(&[])",
            ),
            (
                ".with_stated_interfaces(&self.inner.stated_markings.interfaces)",
                "",
            ),
            (
                ".with_derived_aggregates(&self.inner.stated_markings.derived_aggregates)",
                "",
            ),
            (".with_reversals(&self.inner.stated_markings.reversals)", ""),
            (
                "from_indexed_types(&self.inner.types)",
                "from_indexed_types(&BTreeMap::new())",
            ),
            (
                ".with_governing_laws(self.law_artifacts())",
                ".with_governing_laws(&[])",
            ),
        ] {
            let mutant = source.replace(old, new);
            assert_ne!(source, mutant);
            let file = parsed(&mutant);
            assert!(!valid_model(&file));
        }
    }

    #[test]
    fn server_and_final_commit_sites_keep_the_action_catalog() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let mut findings: Vec<Violation> = Vec::new();
        check(root, &mut findings).unwrap();
        assert!(findings.is_empty(), "{findings:?}");

        let native: fn(&syn::Block) -> bool = valid_native;
        for (path, function, valid) in [
            (
                "crates/norn-api/src/actions/v2/native.rs",
                "execute",
                native,
            ),
            (
                "crates/norn-api/src/actions/v2/native/review.rs",
                "review",
                valid_review,
            ),
            (
                "crates/norn-api/src/actions/timers.rs",
                "commit_timer_delivery",
                valid_timer,
            ),
        ] {
            let source = std::fs::read_to_string(root.join(path)).unwrap();
            let from = "let catalog = model.action_catalog();";
            for to in [
                "let catalog = model.type_catalog();",
                "let mut catalog = model.action_catalog(); catalog = model.type_catalog();",
                "let catalog = model.action_catalog(); let catalog = model.type_catalog();",
            ] {
                let mutant = source.replace(from, to);
                assert_ne!(source, mutant);
                let file = parsed(&mutant);
                assert!(!valid(super::body(&file, function).unwrap()), "{path}");
            }
        }

        let hosted_path = root.join("crates/norn-api/src/actions/v2.rs");
        let hosted_source = std::fs::read_to_string(&hosted_path).unwrap();
        assert!(never_commits(&parsed(&hosted_source)));
        for call in [
            "cell.commit(writes)",
            "cell.commit_v2(writes, &admitted, None, None, None)",
            "norn_kernel::commit_action(cell, &catalog, &call, &authority)",
            "decide_with_catalog(&ctx, msg, None)",
        ] {
            let mutant = format!("{hosted_source}\nfn second_path() {{ let _done = {call}; }}");
            assert!(!never_commits(&parsed(&mutant)), "{call}");
        }
        for item in [
            "use norn_kernel::commit_action as run;",
            "use norn_kernel::{FactKey as Key, action_commit::{commit_action as run}};",
            "use norn_kernel::action_commit::*;",
            "fn second_path() { let _done = json!({ \"done\": cell.commit(writes) }); }",
            "fn second_path() { let _done = cell.r#commit(writes); }",
            "macro_rules! run { ($cell:expr) => { $cell.commit(writes) }; }",
            "fn second_path() { run!(cell); }",
        ] {
            let mutant = format!("{hosted_source}\n{item}");
            assert!(!never_commits(&parsed(&mutant)), "{item}");
        }

        let path = root.join("crates/norn-cell/src/host.rs");
        let source = std::fs::read_to_string(path).unwrap();
        let mutant = source.replace(
            "let catalog = model.action_catalog();",
            "let catalog = model.type_catalog();",
        );
        assert_ne!(source, mutant);
        let file = parsed(&mutant);
        let block = super::body(&file, "commit_admitted").unwrap();
        assert!(!super::valid_final_check(block));
    }
}
