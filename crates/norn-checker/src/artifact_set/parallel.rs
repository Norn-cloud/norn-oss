/// Bound fan-out for one admission. Small artifact sets use the caller's thread.
pub(crate) fn workers(limit: usize) -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    if limit > 1 {
        return std::thread::available_parallelism().map_or(1, |count| count.get().min(limit));
    }

    let _ = limit;
    1
}

pub(super) fn join<A, B: Send>(
    parallel: bool,
    left: impl FnOnce() -> A,
    right: impl Fn() -> B + Sync,
) -> (A, B) {
    #[cfg(not(target_arch = "wasm32"))]
    if parallel {
        return std::thread::scope(|scope| {
            let task = std::thread::Builder::new().spawn_scoped(scope, &right);
            let result = left();
            (result, task.map_or_else(|_| right(), joined))
        });
    }

    let _ = parallel;
    (left(), right())
}

/// Apply independent jobs in input order. The caller bounds the batch size.
pub(crate) fn ordered_map<T: Sync, R: Send>(batch: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some((first, rest)) = batch.split_first()
        && !rest.is_empty()
    {
        return std::thread::scope(|scope| {
            let tasks: Vec<_> = rest
                .iter()
                .map(|item| {
                    std::thread::Builder::new()
                        .spawn_scoped(scope, || f(item))
                        .map_err(|_spawn_error| f(item))
                })
                .collect();
            let first = f(first);
            std::iter::once(first)
                .chain(
                    tasks
                        .into_iter()
                        .map(|task| task.map_or_else(|result| result, joined)),
                )
                .collect()
        });
    }

    batch.iter().map(f).collect()
}

#[cfg(not(target_arch = "wasm32"))]
fn joined<T>(task: std::thread::ScopedJoinHandle<'_, T>) -> T {
    task.join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}
