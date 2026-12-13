//! Admission for typed invariant rules and law predicates.
use super::{Diagnostic, PredicateCheck, codes, finding};
use norn_expr::{Expression, Type, check_expression};

impl PredicateCheck<'_> {
    pub(super) fn pred(&self, source: &str, pointer: &str, out: &mut Vec<Diagnostic>) {
        self.guarded(source, None, pointer, out);
    }

    pub(super) fn core(
        &self,
        rule: &norn_ir::v2::core::RulePayloadV3,
        pointer: &str,
        out: &mut Vec<Diagnostic>,
    ) {
        let result = (|| {
            if !rule.params.is_empty()
                || !rule.program.params.is_empty()
                || rule.output != norn_ir::v2::ty::CoreType::Bool
            {
                return Err(
                    "invariant rule must have no parameters and a Boolean output".to_owned(),
                );
            }
            crate::lifecycle_guard::admit(&rule.program).map(|_| ())
        })();
        if let Err(error) = result {
            out.push(finding(
                codes::PREDICATE_TYPE,
                self.artifact,
                pointer,
                error,
            ));
        }
    }

    pub(super) fn law_program(
        &self,
        program: &norn_ir::v2::core::CoreProgram,
        subject_name: &str,
        settings: &[norn_ir::LawSettingBinding],
        pointer: &str,
        out: &mut Vec<Diagnostic>,
    ) {
        if let Err(error) = crate::law_core::admit_law_program(
            program,
            self.env,
            subject_name,
            settings,
            self.inherited,
        ) {
            out.push(finding(
                codes::PREDICATE_TYPE,
                self.artifact,
                pointer,
                error,
            ));
        }
    }

    /// A law's exception conditions and response are evaluated only when its
    /// condition holds, so they are checked with every read path the condition
    /// proves non-null as non-null (`when: self.link != null`, then `self.link.amount`).
    pub(super) fn guarded(
        &self,
        source: &str,
        condition: Option<&str>,
        pointer: &str,
        out: &mut Vec<Diagnostic>,
    ) {
        let guard = condition.and_then(|cond| Expression::compile(cond).ok());
        let result = Expression::compile(source)
            .map_err(|e| e.to_string())
            .and_then(|expr| {
                match (self.inherited, guard.as_ref()) {
                    (true, Some(cond)) => norn_expr::check_inherited_expression_under(
                        &expr,
                        cond,
                        self.env,
                        &Type::Bool,
                    ),
                    (true, None) => {
                        norn_expr::check_inherited_expression(&expr, self.env, &Type::Bool)
                    }
                    (false, Some(cond)) => {
                        norn_expr::check_expression_under(&expr, cond, self.env, &Type::Bool)
                    }
                    (false, None) => check_expression(&expr, self.env, &Type::Bool),
                }
                .map(|_| ())
                .map_err(|e| format!("{e:?}"))
            });
        if let Err(error) = result {
            out.push(finding(
                codes::PREDICATE_TYPE,
                self.artifact,
                pointer,
                error,
            ));
        }
    }
}
