//! Legacy expression caches for unmigrated `action_commit` callers.
//! `decision_commit` and `governing_laws` execute on admitted typed Core.

use std::sync::PoisonError;

use super::{Arc, Expression, ObjectTypeName, TypeCatalog};

impl TypeCatalog<'_> {
    /// VAL-EXACT-1: derive invariant operand types from the same catalog as values.
    pub(crate) fn expression_environment(
        &self,
        object_type: &ObjectTypeName,
    ) -> Result<norn_expr::ZenTypeEnv, String> {
        self.shared_expression_environment(object_type)
            .map(|environment| (*environment).clone())
    }

    /// [`Self::expression_environment`], derived once per catalog and type.
    pub(crate) fn shared_expression_environment(
        &self,
        object_type: &ObjectTypeName,
    ) -> Result<Arc<norn_expr::ZenTypeEnv>, String> {
        let mut environments = self
            .work
            .environments
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        environments
            .entry(object_type.clone())
            .or_insert_with(|| {
                self.shared_base_expression_environment()
                    .and_then(|base| {
                        (*base)
                            .clone()
                            .bind_self(object_type)
                            .map_err(|error| error.to_string())
                    })
                    .map(Arc::new)
            })
            .clone()
    }

    pub(crate) fn base_expression_environment(&self) -> Result<norn_expr::ZenTypeEnv, String> {
        self.shared_base_expression_environment()
            .map(|environment| (*environment).clone())
    }

    fn shared_base_expression_environment(&self) -> Result<Arc<norn_expr::ZenTypeEnv>, String> {
        self.work
            .base_environment
            .get_or_init(|| self.derive_base_expression_environment().map(Arc::new))
            .clone()
    }

    /// The compiled form of `source`, compiled once per catalog. The error is
    /// the compile error's display text.
    pub(crate) fn compiled_expression(&self, source: &str) -> Result<Arc<Expression>, String> {
        let mut expressions = self
            .work
            .expressions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(compiled) = expressions.get(source) {
            return compiled.clone();
        }
        let compiled = Expression::compile(source)
            .map(Arc::new)
            .map_err(|error| error.to_string());
        expressions.insert(source.to_owned(), compiled.clone());
        compiled
    }
}
