//! The export journal's immutable representation of a model.

use super::{Arc, CellError, Model};

impl Model {
    pub(crate) fn canonical_export_ddl(&self) -> &str {
        self.inner.export_ddl.get_or_init(|| {
            let mut quoted = String::new();
            norn_ir::canonical::write_canonical_string(self.ddl_sql(), &mut quoted);
            quoted
        })
    }

    pub(crate) fn prepare_export_context(
        &self,
        record: &crate::export_journal::ExportRecordRef<'_>,
    ) -> Result<Arc<crate::export_journal_residue::PreparedContext>, CellError> {
        let mut cached = self
            .inner
            .export_context
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(context) = cached.as_ref().filter(|context| context.matches(record)) {
            return Ok(Arc::clone(context));
        }
        let context = Arc::new(crate::export_journal_residue::PreparedContext::new(record)?);
        *cached = Some(Arc::clone(&context));
        Ok(context)
    }
}
