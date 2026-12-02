//! A tenant's receipt handles: the question runtime of a cell that
//! publishes no questions.

use norn_api::authz::ReadCapability;
use norn_api::question_routes::{AdHocQuestions, QuestionRuntime, QuestionSnapshot};
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;
use norn_cell::engine::SqlEngine;
use norn_cell::{CellStore, ObjectRecord};
use norn_checker::EffectiveCatalog;
use norn_checker::metric::compute::QuestionPlan;
use norn_ir::MetricDefinition;

/// The receipt-disclosure authority of a cell that publishes no questions:
/// the handle key that keys its receipt coordinates, and nothing else.
pub(super) struct ReceiptHandles {
    pub(super) key: Vec<u8>,
    pub(super) catalog: EffectiveCatalog,
}

impl<E: SqlEngine> QuestionRuntime<E> for ReceiptHandles {
    fn plan(&self, _question: &str) -> Result<QuestionPlan, Refusal> {
        Err(norn_api::authz::read_denied())
    }
    fn snapshot(
        &self,
        _store: &CellStore<E>,
        _plan: &QuestionPlan,
        _actor: &str,
    ) -> Result<QuestionSnapshot, Refusal> {
        Err(norn_api::authz::read_denied())
    }
    fn access(
        &self,
        _scope: &CellScope,
        _actor: &str,
        _question: &str,
        _capability: ReadCapability,
        _row: Option<&ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        Err(norn_api::authz::read_denied())
    }
    fn min_disclosed_bucket(&self) -> usize {
        norn_api::question_routes::DEFAULT_MIN_DISCLOSED_BUCKET
    }
    fn handle_key(&self) -> &[u8] {
        &self.key
    }
}

impl<E: SqlEngine> AdHocQuestions<E> for ReceiptHandles {
    /// Receipt handles answer no question: a definition naming one is
    /// refused as unavailable, never as an authorization failure.
    fn publishes_questions(&self) -> bool {
        false
    }
    fn definitions(&self) -> &[MetricDefinition] {
        &[]
    }
    fn catalog(&self) -> &EffectiveCatalog {
        &self.catalog
    }
    fn max_rows(&self) -> u32 {
        0
    }
    fn max_buckets(&self) -> usize {
        0
    }
    fn admit(
        &self,
        question: &norn_ir::QuestionIR,
        max_rows: u32,
    ) -> Result<norn_checker::metric::compute::QuestionPlan, Vec<norn_checker::Diagnostic>> {
        norn_api::question_routes::admit_declared::<E>(self, question, max_rows)
    }
    fn unit_partition(&self, _metric: &str) -> Vec<String> {
        Vec::new()
    }
}
