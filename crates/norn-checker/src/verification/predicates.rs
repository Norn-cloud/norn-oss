//! Admission for typed invariant rules and law predicates.
use super::{Diagnostic, PredicateCheck, codes, finding};

impl PredicateCheck<'_> {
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

    pub(super) fn until_program(
        &self,
        program: &norn_ir::v2::core::CoreProgram,
        subject_name: &str,
        pointer: &str,
        out: &mut Vec<Diagnostic>,
    ) {
        if let Err(error) =
            crate::law_core::admit_until_program(program, self.env, subject_name, self.inherited)
        {
            out.push(finding(
                codes::PREDICATE_TYPE,
                self.artifact,
                pointer,
                error,
            ));
        }
    }
}
