use super::{SomeBinding, body, call_name, fail, is_ident, parse};
use crate::Violation;
use std::path::Path;
use syn::visit::{self, Visit};

struct AdmissionReturns {
    admitted: bool,
    invalid: bool,
}

fn unwrap_expr(mut expr: &syn::Expr) -> &syn::Expr {
    loop {
        if let syn::Expr::Paren(paren) = expr {
            expr = &paren.expr;
        } else if let syn::Expr::Group(group) = expr {
            expr = &group.expr;
        } else {
            return expr;
        }
    }
}

fn is_result_ctor(call: &syn::ExprCall, variant: &str) -> bool {
    call.args.len() == 1
        && matches!(call.func.as_ref(), syn::Expr::Path(path)
            if path.qself.is_none()
                && path.path.leading_colon.is_none()
                && (path.path.segments.iter().map(|s| &s.ident).eq([variant])
                    || path
                        .path
                        .segments
                        .iter()
                        .map(|s| &s.ident)
                        .eq(["Result", variant])))
}

fn is_legacy_sparse_call(expr: &syn::Expr) -> bool {
    let syn::Expr::Call(call) = unwrap_expr(expr) else {
        return false;
    };
    let expected = [
        "commit_seq",
        "adopted_through",
        "current_seq",
        "has_marking_slots",
    ];
    matches!(call.func.as_ref(), syn::Expr::Path(path)
        if path.qself.is_none()
            && path.path.leading_colon.is_none()
            && path
                .path
                .segments
                .iter()
                .map(|s| &s.ident)
                .eq(["crate", "marking_evidence", "legacy_sparse_allowed"]))
        && call.args.len() == expected.len()
        && call
            .args
            .iter()
            .zip(expected)
            .all(|(value, name)| is_ident(unwrap_expr(value), name))
}

fn is_positive_admission(expr: &syn::Expr) -> bool {
    let syn::Expr::Binary(admission) = unwrap_expr(expr) else {
        return false;
    };
    if !matches!(admission.op, syn::BinOp::And(_)) {
        return false;
    }
    let identity = matches!(unwrap_expr(admission.left.as_ref()), syn::Expr::Binary(check)
        if matches!(check.op, syn::BinOp::Eq(_))
            && is_ident(unwrap_expr(check.left.as_ref()), "stored_type")
            && is_ident(unwrap_expr(check.right.as_ref()), "object_type"));
    identity && is_legacy_sparse_call(admission.right.as_ref())
}

fn is_false_lit(expr: &syn::Expr) -> bool {
    matches!(
        unwrap_expr(expr),
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Bool(flag),
            ..
        }) if !flag.value
    )
}

fn diverges_expr(expr: &syn::Expr) -> bool {
    let expr = unwrap_expr(expr);
    if let syn::Expr::Block(block) = expr {
        block.label.is_none() && diverges_block(&block.block)
    } else if let syn::Expr::If(branch) = expr {
        branch
            .else_branch
            .as_ref()
            .is_some_and(|(_, other)| diverges_block(&branch.then_branch) && diverges_expr(other))
    } else if let syn::Expr::Match(branch) = expr {
        branch.arms.iter().all(|arm| diverges_expr(&arm.body))
    } else {
        matches!(expr, syn::Expr::Return(_))
    }
}

fn diverges_block(block: &syn::Block) -> bool {
    matches!(
        block.stmts.last(),
        Some(syn::Stmt::Expr(expr, _)) if diverges_expr(expr)
    )
}

impl AdmissionReturns {
    fn check_exit_expr(&mut self, expr: &syn::Expr) {
        let expr = unwrap_expr(expr);
        if let syn::Expr::Call(call) = expr {
            if is_result_ctor(call, "Ok") {
                if call.args.first().is_some_and(is_positive_admission) {
                    self.admitted = true;
                } else if !call.args.first().is_some_and(is_false_lit) {
                    self.invalid = true;
                }
            } else if !is_result_ctor(call, "Err") {
                self.invalid = true;
            }
        } else if let syn::Expr::Block(block) = expr
            && block.label.is_none()
        {
            self.check_tail_block(&block.block);
        } else if let syn::Expr::If(branch) = expr
            && let Some((_, other)) = &branch.else_branch
        {
            self.check_tail_block(&branch.then_branch);
            self.check_exit_expr(other);
        } else if let syn::Expr::Match(branch) = expr {
            for arm in &branch.arms {
                self.check_exit_expr(&arm.body);
            }
        } else if !matches!(expr, syn::Expr::Return(_)) {
            self.invalid = true;
        }
    }

    fn check_tail_block(&mut self, block: &syn::Block) {
        match block.stmts.last() {
            Some(syn::Stmt::Expr(expr, None)) => self.check_exit_expr(expr),
            Some(syn::Stmt::Expr(expr, Some(_))) if diverges_expr(expr) => {}
            _ => self.invalid = true,
        }
    }
}

impl<'ast> Visit<'ast> for AdmissionReturns {
    fn visit_item(&mut self, _: &'ast syn::Item) {}

    fn visit_expr_closure(&mut self, _: &'ast syn::ExprClosure) {}

    fn visit_expr_async(&mut self, _: &'ast syn::ExprAsync) {}

    fn visit_expr_return(&mut self, node: &'ast syn::ExprReturn) {
        match node.expr.as_deref() {
            Some(expr) => self.check_exit_expr(expr),
            None => self.invalid = true,
        }
        visit::visit_expr_return(self, node);
    }
}

fn admits_only_checked_legacy_sparse(block: &syn::Block) -> bool {
    let mut returns = AdmissionReturns {
        admitted: false,
        invalid: false,
    };
    returns.visit_block(block);
    returns.check_tail_block(block);
    returns.admitted && !returns.invalid
}

fn contains_steps(block: &syn::Block, steps: &str) -> bool {
    syn::parse_str::<syn::Block>(steps).is_ok_and(|expected| {
        !expected.stmts.is_empty()
            && block
                .stmts
                .windows(expected.stmts.len())
                .any(|statements| statements == expected.stmts)
    })
}

fn fallback_checks_scope(block: &syn::Block) -> bool {
    contains_steps(
        block,
        "{
        if !same_live_record(requested, stored, &record.scope, &scope)
            || !self.point_commitment_matches(world, record)? {
            return Ok(None);
        }
        self.effective_and_occurrence_markings(world, &record.object_type, &record.id, None)
    }",
    )
}

fn binds_occurrence_from_evidence(block: &syn::Block) -> bool {
    let contract = "{
        let (markings, occurrence) = evidence.map_or_else(
            || (None, std::collections::BTreeSet::new()),
            |(markings, occurrence)| (Some(markings), occurrence),
        );
        ClassifiedRecord { record, held, markings, occurrence, }
    }";
    syn::parse_str::<syn::Block>(contract).is_ok_and(|expected| *block == expected)
}

fn classified_from_same_record(block: &syn::Block, method: &str) -> bool {
    let contract = match method {
        "effective_markings_for_record" => {
            "{
            Ok(classified_record(
                record,
                self.observation_is_quarantined_for(subjects, record),
                self.effective_markings_for_record(world, record)?,
            ))
        }"
        }
        "decode_current_marking_group" => {
            "{
            answered_prefix(grouped, records.len())?
                .into_iter().zip(records).map(|(rows, record)| {
                    Ok(classified_record(
                        record,
                        self.observation_is_quarantined_for(subjects, record),
                        self.decode_current_marking_group(record, rows)?,
                    ))
                }).collect::<Result<Vec<_>, CellError>>().map(Some)
        }"
        }
        _ => return false,
    };
    syn::parse_str::<syn::Block>(contract).is_ok_and(|steps| block.stmts.ends_with(&steps.stmts))
}

fn point_checks_commitment(block: &syn::Block) -> bool {
    let contract = "{
        let [row] = rows.as_slice() else { return Ok(false); };
        let [key @ .., SqlValue::Text(commitment)] = row.as_slice() else { return Ok(false); };
        let Some(stored) = evidence_key(key) else { return Ok(false); };
        Ok(crate::marking_evidence::same_fact(requested, stored)
            && self.current_record_matches(world, record, commitment)?)
    }";
    syn::parse_str::<syn::Block>(contract).is_ok_and(|steps| block.stmts.ends_with(&steps.stmts))
}

fn decoder_uses_snapshot(expr: &syn::Expr) -> bool {
    matches!(expr, syn::Expr::MethodCall(call)
        if call.method == "decode_marking_slots_with_occurrence"
            && is_ident(call.receiver.as_ref(), "self")
            && call.args.len() == 3
            && call.args.first().is_some_and(|arg| is_ident(arg, "requested"))
            && call.args.iter().nth(1).is_some_and(|arg| is_ident(arg, "snapshot")))
}

fn direct_read_returns_snapshot_decoder(block: &syn::Block) -> bool {
    let Some(syn::Stmt::Expr(syn::Expr::MethodCall(read), None)) = block.stmts.last() else {
        return false;
    };
    if read.method != "read_snapshot" || read.args.len() != 1 {
        return false;
    }
    let Some(syn::Expr::Closure(closure)) = read.args.first() else {
        return false;
    };
    let syn::Expr::Block(closure_block) = closure.body.as_ref() else {
        return false;
    };
    contains_steps(&closure_block.block, "{
        let [header] = headers.as_slice() else { return Ok(None); };
        let Some((fact, marked, expected_slots)) = marking_header(header) else { return Ok(None); };
        let Some(snapshot) = Snapshot::bind_snapshot(requested, fact, marked, expected_slots) else { return Ok(None); };
    }") && matches!(closure_block.block.stmts.last(), Some(syn::Stmt::Expr(expr, None))
        if decoder_uses_snapshot(expr))
}

fn batch_returns_snapshot_decoder(block: &syn::Block) -> bool {
    let expected = "{
        let Some(live) = evidence_key(live_columns) else { return Ok(None); };
        if !same_live_record(requested, live, &record.scope, scope) { return Ok(None); }
        let Some((fact, marked, expected_slots)) = marking_header(header) else {
            return self.effective_markings_for_record(crate::MAIN_WORLD, record);
        };
        let Some(snapshot) = Snapshot::bind_snapshot(requested, fact, marked, expected_slots) else { return Ok(None); };
        if !self.current_record_matches(crate::MAIN_WORLD, record, commitment)? { return Ok(None); }
        let has_slots = row.get::<Option<String>>(0)?.is_some();
        if !has_slots && rows.len() != 1 { return Ok(None); }
        self.decode_marking_slots_with_occurrence(
            requested, snapshot, rows.into_iter().take(if has_slots { usize::MAX } else { 0 }),
        )
    }";
    syn::parse_str::<syn::Block>(expected).is_ok_and(|steps| block.stmts.ends_with(&steps.stmts))
}

fn returns_none(block: &syn::Block) -> bool {
    matches!(block.stmts.as_slice(), [syn::Stmt::Expr(syn::Expr::Return(result), Some(_))]
        if result.expr.as_deref().is_some_and(|value| matches!(value, syn::Expr::Call(ok)
            if call_name(ok).as_deref() == Some("Ok") && ok.args.len() == 1
                && ok.args.first().is_some_and(|arg| is_ident(arg, "None")))))
}

fn is_literal(expr: &syn::Expr, value: &str) -> bool {
    matches!(expr, syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Int(literal), .. })
        if literal.base10_digits() == value)
}

fn reads_row_version(expr: &syn::Expr) -> bool {
    let syn::Expr::Try(try_expr) = expr else {
        return false;
    };
    let syn::Expr::MethodCall(call) = try_expr.expr.as_ref() else {
        return false;
    };
    let turbofish = call.turbofish.as_ref().is_some_and(|args| {
        args.args.len() == 1
            && matches!(args.args.first(), Some(syn::GenericArgument::Type(syn::Type::Path(ty)))
                if ty.path.is_ident("i64"))
    });
    call.method == "get"
        && is_ident(call.receiver.as_ref(), "row")
        && turbofish
        && call.args.len() == 1
        && call.args.first().is_some_and(|arg| is_literal(arg, "1"))
}

fn checks_nonempty_markings(expr: &syn::Expr) -> bool {
    let syn::Expr::Unary(unary) = expr else {
        return false;
    };
    let syn::Expr::MethodCall(call) = unary.expr.as_ref() else {
        return false;
    };
    matches!(unary.op, syn::UnOp::Not(_))
        && call.method == "is_empty"
        && is_ident(call.receiver.as_ref(), "markings")
        && call.args.is_empty()
}

fn binds_next_snapshot(local: &syn::Local) -> bool {
    let mut next = SomeBinding {
        wanted: "next",
        found: false,
    };
    next.visit_pat(&local.pat);
    let Some(init) = &local.init else {
        return false;
    };
    let syn::Expr::MethodCall(call) = init.expr.as_ref() else {
        return false;
    };
    let fail_closed = init.diverge.as_ref().is_some_and(|(_, expression)| {
        matches!(expression.as_ref(), syn::Expr::Block(block) if returns_none(&block.block))
    });
    next.found
        && call.method == "accept_slot"
        && is_ident(call.receiver.as_ref(), "snapshot")
        && call.args.len() == 2
        && call.args.first().is_some_and(reads_row_version)
        && call
            .args
            .iter()
            .nth(1)
            .is_some_and(checks_nonempty_markings)
        && fail_closed
}

fn assigns_next_snapshot(expr: &syn::Expr) -> bool {
    matches!(expr, syn::Expr::Assign(assign)
        if is_ident(assign.left.as_ref(), "snapshot")
            && is_ident(assign.right.as_ref(), "next"))
}

fn returns_complete_snapshot(function: &syn::Block) -> bool {
    let Some(syn::Stmt::Expr(expression, None)) = function.stmts.last() else {
        return false;
    };
    let syn::Expr::Call(ok) = expression else {
        return false;
    };
    if call_name(ok).as_deref() != Some("Ok") || ok.args.len() != 1 {
        return false;
    }
    let Some(syn::Expr::MethodCall(returned)) = ok.args.first() else {
        return false;
    };
    returned.method == "then_some"
        && returned.args.len() == 1
        && matches!(returned.args.first(), Some(syn::Expr::Tuple(pair))
            if pair.elems.len() == 2 && pair.elems.first().is_some_and(|v| is_ident(v, "result"))
                && pair.elems.last().is_some_and(|v| is_ident(v, "occ")))
        && matches!(returned.receiver.as_ref(), syn::Expr::MethodCall(check)
            if check.method == "is_complete" && check.args.is_empty() && is_ident(check.receiver.as_ref(), "snapshot"))
}

fn consumes_snapshot(block: &syn::Block) -> bool {
    returns_complete_snapshot(block)
        && block.stmts.iter().any(|statement| {
            let syn::Stmt::Expr(syn::Expr::ForLoop(iteration), _) = statement else {
                return false;
            };
            matches!(iteration.pat.as_ref(), syn::Pat::Ident(p) if p.ident == "row")
                && is_ident(&iteration.expr, "rows")
                && contains_steps(
                    &iteration.body,
                    "{
                    let stored = EvidenceKey { world, object_type, id, version: *version, };
                    if !same_slot(requested, stored, *subject, *slot_subject)
                        || !seen.insert(property.clone())
                        || (property != MARKING_OCCURRENCE && !declared.contains_key(&property))
                    {
                        return Ok(None);
                    }
                }",
                )
                && iteration.body.stmts.windows(2).any(|pair| {
                    matches!(pair, [syn::Stmt::Local(local), syn::Stmt::Expr(update, Some(_))]
                    if binds_next_snapshot(local) && assigns_next_snapshot(update))
                })
        })
}

fn writes_checked_slot_count(block: &syn::Block) -> bool {
    let contract = r##"{
        let was_present = !labels.is_empty();
        let (recorded, count) = match (row.get::<Option<i64>>(0)?, row.get::<Option<i64>>(1)?) {
            (Some(version), Some(count)) => (version, count),
            (None, None) if !was_present => (t.version, 0),
            _ => return Err(invalid()),
        };
        let updated = edit.apply(&mut labels)?;
        let next = crate::marking_evidence::slot_count_after(
            t.version, recorded, count, was_present, !updated.is_empty(),
        ).ok_or_else(invalid)?;
        if updated.is_empty() {
            delete_current_slot(e, t, subject, property)?;
        } else {
            let encoded = serde_json::to_string(updated)?;
            upsert_marking_slot(e, current, &t.slot(subject, property), &encoded)?;
        }
        if next != count {
            e.execute_ref(
                &format!(
                    r#"INSERT INTO "{MARKING_SNAPSHOT}" (world, object_type, id, version, is_current, nonempty_slots)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                ON CONFLICT (world, object_type, id, version, is_current)
                DO UPDATE SET nonempty_slots = excluded.nonempty_slots"#
                ),
                params_ref![t.world, t.object_type, t.key, t.version, i64::from(current), next],
            )?;
        }
        Ok(())
    }"##;
    syn::parse_str::<syn::Block>(contract)
        .is_ok_and(|expected| block.stmts.ends_with(&expected.stmts))
}

fn check_snapshot_flow(
    root: &Path,
    direct: &syn::File,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    let name = "effective_and_occurrence_markings";
    if !body(direct, name).is_some_and(direct_read_returns_snapshot_decoder) {
        fail(
            findings,
            name,
            "one persisted fact and marking header must match the requested key before decoding",
        );
    }
    let batch = parse(root, "crates/norn-cell/src/read/markings_batch.rs")?;
    if !body(&batch, "decode_current_marking_group").is_some_and(batch_returns_snapshot_decoder)
        || !body(&batch, "effective_markings_for_record").is_some_and(fallback_checks_scope)
        || !body(&batch, "point_commitment_matches").is_some_and(point_checks_commitment)
        || !body(&batch, "classified_record").is_some_and(binds_occurrence_from_evidence)
        || !body(&batch, "classify_record").is_some_and(|block| {
            classified_from_same_record(block, "effective_markings_for_record")
        })
        || !body(&batch, "current_marking_chunk")
            .is_some_and(|block| classified_from_same_record(block, "decode_current_marking_group"))
    {
        fail(
            findings,
            "batched marking read",
            "the live record, scope, fact and snapshot must agree in batch and fallback reads",
        );
    }
    if !body(direct, "decode_marking_slots_with_occurrence").is_some_and(consumes_snapshot) {
        fail(
            findings,
            "marking slot decoder",
            "every slot version must consume the snapshot budget and disclose only a complete result",
        );
    }
    Ok(())
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let system = parse(root, "crates/norn-cell/src/system.rs")?;
    if !body(&system, "edit_marking_slot").is_some_and(writes_checked_slot_count) {
        fail(
            findings,
            "marking slot update",
            "slot edits must persist the validated count for the same version and current or historical snapshot",
        );
    }
    let objects = parse(root, "crates/norn-cell/src/read/objects.rs")?;
    check_snapshot_flow(root, &objects, findings)?;
    if !body(&objects, "unmarked_fact_exists").is_some_and(admits_only_checked_legacy_sparse) {
        fail(
            findings,
            "stored marking evidence",
            "the persisted-row admission return must use the proved sparse evidence predicate",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::parsed;
    use super::{admits_only_checked_legacy_sparse, body, consumes_snapshot};

    #[test]
    fn edited_slot_and_persisted_count_have_one_version() {
        let source = include_str!("../../../../../../crates/norn-cell/src/system.rs");
        let matches = |s: &str| {
            body(&parsed(s), "edit_marking_slot").is_some_and(super::writes_checked_slot_count)
        };
        assert!(matches(source));
        for (old, new) in [
            (
                "let was_present = !labels.is_empty()",
                "let was_present = true",
            ),
            ("!updated.is_empty(),", "true,"),
            ("if next != count", "if false"),
            ("i64::from(current), next]", "i64::from(current), count]"),
            (
                "DO UPDATE SET nonempty_slots = excluded.nonempty_slots",
                "DO NOTHING",
            ),
        ] {
            let changed = source.replace(old, new);
            assert!(!matches(&changed), "{old}");
        }
    }

    #[test]
    fn persisted_evidence_must_flow_to_the_admission_return() {
        let admits = |body_text: &str| {
            let file = parsed(&format!("fn f() {{ {body_text} }}"));
            admits_only_checked_legacy_sparse(body(&file, "f").expect("fixture"))
        };
        let objects = include_str!("../../../../../../crates/norn-cell/src/read/objects.rs");
        let prod = |text: &str| {
            body(&parsed(text), "unmarked_fact_exists")
                .is_some_and(admits_only_checked_legacy_sparse)
        };
        assert!(prod(objects));
        let bad_tail = objects.replacen("        Ok(false)", "        Ok(true)", 1);
        assert_ne!(bad_tail, objects);
        assert!(!prod(&bad_tail));

        let check = "crate::marking_evidence::legacy_sparse_allowed(commit_seq, adopted_through, current_seq, has_marking_slots)";
        let positive = format!("stored_type == object_type && {check}");
        let accepted = format!("return Ok({positive});");
        assert!(admits(&accepted));
        assert!(admits(&format!("if found {{ {accepted} }} Ok(false)")));
        assert!(admits(&format!(
            "if missing {{ return Ok(false); }} Ok({positive})"
        )));
        assert!(admits(&format!(
            "if found {{ Ok({positive}) }} else {{ Ok(false) }}"
        )));
        assert!(!admits(&accepted.replace("&& crate", "&& !crate")));
        assert!(!admits(&format!("return Ok(!({positive}));")));
        assert!(!admits(&format!("Ok(!({positive}))")));
        assert!(!admits(&format!(
            "Ok(stored_type == object_type && !{check})"
        )));
        assert!(!admits(&accepted.replace("adopted_through", "current_seq")));
        assert!(!admits(&accepted.replace("has_marking_slots", "false")));
        assert!(!admits(&format!("return Ok({check});")));
        assert!(!admits(&format!("let _ = {check}; return Ok(true);")));
        assert!(!admits(&format!("if found {{ {accepted} }} Ok(true)")));
        assert!(!admits(&format!(
            "if found {{ {accepted} }} return Ok(true);"
        )));
        assert!(!admits(&format!("let _ = || {{ {accepted} }}; Ok(false)")));
        assert!(!admits(&format!("fn decoy() {{ {accepted} }} Ok(false)")));
        assert!(!admits("Ok(false)"));
    }

    #[test]
    fn direct_and_batch_reads_bind_snapshot_and_decode_through_it() {
        let objects = include_str!("../../../../../../crates/norn-cell/src/read/objects.rs");
        let batch = include_str!("../../../../../../crates/norn-cell/src/read/markings_batch.rs");
        let direct: fn(&syn::Block) -> bool = super::direct_read_returns_snapshot_decoder;
        for (text, name, accepts) in [
            (objects, "effective_and_occurrence_markings", direct),
            (
                batch,
                "decode_current_marking_group",
                super::batch_returns_snapshot_decoder,
            ),
        ] {
            let accepted = |s: &str| body(&parsed(s), name).is_some_and(accepts);
            assert!(accepted(text));
            for (from, to) in [
                (
                    "requested, fact, marked, expected_slots",
                    "requested, requested, marked, expected_slots",
                ),
                (
                    "requested, fact, marked, expected_slots",
                    "requested, fact, requested, expected_slots",
                ),
                ("marking_header(header)", "marking_header(unrelated)"),
                ("snapshot,", "other_snapshot,"),
                (".decode_marking_slots_with_occurrence(", ".other("),
            ] {
                let changed = text.replace(from, to);
                assert_ne!(changed, text, "{from}");
                assert!(!accepted(&changed), "{from}");
            }
        }
        let matches_point: fn(&syn::Block) -> bool = super::point_checks_commitment;
        let matches_payload: fn(&syn::Block) -> bool = super::batch_returns_snapshot_decoder;
        for (function, check, from) in [
            (
                "point_commitment_matches",
                matches_point,
                "crate::marking_evidence::same_fact(requested, stored)",
            ),
            (
                "decode_current_marking_group",
                matches_payload,
                "self.current_record_matches(crate::MAIN_WORLD, record, commitment)?",
            ),
            (
                "effective_markings_for_record",
                super::fallback_checks_scope,
                "self.point_commitment_matches(world, record)?",
            ),
        ] {
            assert!(
                body(&parsed(batch), function).is_some_and(check),
                "{function}"
            );
            let mutant = batch.replace(from, "true");
            assert_ne!(mutant, batch);
            assert!(!body(&parsed(&mutant), function).is_some_and(check));
        }
        let failure = parsed(&batch.replace("&record.scope,", "&wrong.scope,"));
        assert!(
            !body(&failure, "decode_current_marking_group")
                .is_some_and(super::batch_returns_snapshot_decoder)
        );
        assert!(
            body(&parsed(batch), "effective_markings_for_record")
                .is_some_and(super::fallback_checks_scope)
        );
        assert!(
            !body(&failure, "effective_markings_for_record")
                .is_some_and(super::fallback_checks_scope)
        );
    }

    #[test]
    fn classified_rows_keep_occurrence_evidence_from_the_same_record() {
        let source = include_str!("../../../../../../crates/norn-cell/src/read/markings_batch.rs");
        let accepts = |text: &str| {
            let file = parsed(text);
            body(&file, "classified_record").is_some_and(super::binds_occurrence_from_evidence)
                && body(&file, "classify_record").is_some_and(|block| {
                    super::classified_from_same_record(block, "effective_markings_for_record")
                })
                && body(&file, "effective_markings_for_record")
                    .is_some_and(super::fallback_checks_scope)
                && body(&file, "current_marking_chunk").is_some_and(|block| {
                    super::classified_from_same_record(block, "decode_current_marking_group")
                })
        };
        assert!(accepts(source));
        for (from, to) in [
            (
                "|(markings, occurrence)| (Some(markings), occurrence)",
                "|(markings, occurrence)| (Some(markings), BTreeSet::new())",
            ),
            (
                "        occurrence,
    }",
                "        occurrence: BTreeSet::new(),
    }",
            ),
            (
                "self.decode_current_marking_group(record, rows)?",
                "self.decode_current_marking_group(other, rows)?",
            ),
            (
                "self.observation_is_quarantined_for(subjects, record)",
                "self.observation_is_quarantined_for(subjects, other)",
            ),
            (
                "self.effective_and_occurrence_markings(world, &record.object_type, &record.id, None)",
                "self.effective_markings(world, &record.object_type, &record.id, None)",
            ),
        ] {
            let changed = source.replace(from, to);
            assert_ne!(changed, source, "{from}");
            assert!(!accepts(&changed), "{from}");
        }
    }

    #[test]
    fn decoder_must_advance_the_snapshot_with_each_real_row_and_return_its_result() {
        let source = include_str!("../../../../../../crates/norn-cell/src/read/objects.rs");
        let accepted = |text: &str| {
            let code = parsed(text);
            body(&code, "decode_marking_slots_with_occurrence").is_some_and(consumes_snapshot)
        };
        assert!(accepted(source));
        for (from, to) in [
            (
                "row.get::<i64>(1)?, !markings.is_empty()",
                "row.get::<i64>(0)?, !markings.is_empty()",
            ),
            ("!markings.is_empty()) else", "true) else"),
            (
                "same_slot(requested, stored,",
                "same_slot(requested, requested,",
            ),
            ("*subject, *slot_subject", "*subject, *subject"),
            ("!seen.insert(property.clone())", "false"),
            (
                "for row in rows {\n            let property",
                "for row in earlier {\n            let property",
            ),
            ("snapshot = next;", "let _ = next;"),
            (
                "snapshot.is_complete().then_some((result, occ))",
                "Some((result, occ))",
            ),
            ("then_some((result, occ))", "then_some((other, occ))"),
        ] {
            let fault = source.replace(from, to);
            assert_ne!(fault, source, "{from}");
            assert!(!accepted(&fault), "{from}");
        }
    }
}
