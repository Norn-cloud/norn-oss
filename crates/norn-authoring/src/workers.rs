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
