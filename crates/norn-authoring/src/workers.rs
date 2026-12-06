/// Bounds worker count and the number of TypeScript type caches kept live.
pub(crate) fn count(jobs: usize) -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    if jobs > 1 {
        return std::thread::available_parallelism()
            .map_or(1, std::num::NonZeroUsize::get)
            .min(jobs)
            .min(8);
    }
    let _ = jobs;
    1
}

pub(crate) fn ordered_map<T: Sync, R: Send>(
    items: &[T],
    workers: usize,
    run: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    #[cfg(not(target_arch = "wasm32"))]
    if workers > 1 && items.len() > 1 {
        let chunk_size = items.len().div_ceil(workers);
        return std::thread::scope(|scope| {
            let run = &run;
            let handles: Vec<_> = items
                .chunks(chunk_size)
                .map(|chunk| {
                    let handle = std::thread::Builder::new()
                        .stack_size(8 << 20)
                        .spawn_scoped(scope, move || chunk.iter().map(run).collect::<Vec<_>>());
                    (chunk, handle)
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|(chunk, handle)| match handle {
                    Ok(handle) => handle
                        .join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                    Err(_) => chunk.iter().map(run).collect(),
                })
                .collect()
        });
    }
    let _ = workers;
    items.iter().map(run).collect()
}
