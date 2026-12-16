#[doc = " Bound fan-out for one admission. Small artifact sets use the caller's thread."]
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

#[cfg(not(target_arch = "wasm32"))]
fn joined<T>(task: std::thread::ScopedJoinHandle<'_, T>) -> T {
    task.join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}
