use crate::workers;

use super::ExpansionBudget;

/// Lowers modules independently in bounded batches. Replays a module when
/// prior output affects its byte checks so partial charges and diagnostics
/// match the sequential compiler.
pub(super) fn compile_ordered<J: Sync, R: Send>(
    jobs: &[J],
    mut budget: ExpansionBudget,
    run: impl Fn(&J, &mut ExpansionBudget) -> R + Sync,
) -> Vec<R> {
    let workers = workers::count(jobs.len());
    if workers == 1 {
        return jobs.iter().map(|job| run(job, &mut budget)).collect();
    }

    let mut outcomes = Vec::with_capacity(jobs.len());
    for batch in jobs.chunks(workers) {
        let lowered = workers::ordered_map(batch, workers, |job| {
            let mut module_budget = budget.isolated_module();
            let outcome = run(job, &mut module_budget);
            (outcome, module_budget)
        });
        for (job, (outcome, module_budget)) in batch.iter().zip(lowered) {
            outcomes.push(if budget.merge_module(&module_budget) {
                outcome
            } else {
                run(job, &mut budget)
            });
        }
    }
    outcomes
}
