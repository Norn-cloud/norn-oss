#[cfg(target_arch = "wasm32")]
pub const fn lap(_step: &str) {}

#[cfg(not(target_arch = "wasm32"))]
pub fn lap(step: &str) {
    use std::cell::Cell;
    use std::time::Instant;
    thread_local! { static LAST: Cell<Option<Instant>> = const { Cell::new(None) }; }
    let micros = LAST.get().map_or(0, |last| last.elapsed().as_micros());
    let resident = std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|text| text.split(' ').nth(1)?.parse::<u64>().ok())
        .unwrap_or(0)
        .saturating_mul(4);
    eprintln!("lap\t{step}\t{micros}\t{resident}");
    LAST.set(Some(Instant::now()));
}

#[cfg(target_arch = "wasm32")]
pub fn phase<T>(_name: &dyn std::fmt::Debug, work: impl FnOnce() -> T) -> T {
    work()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn phase<T>(name: &dyn std::fmt::Debug, work: impl FnOnce() -> T) -> T {
    let begun = std::time::Instant::now();
    let done = work();
    eprintln!("phase\t{name:?}\t{}", begun.elapsed().as_micros());
    done
}
