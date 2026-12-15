#[path = "media.rs"]
mod media;
#[path = "parsers.rs"]
mod parsers;
#[path = "utilities.rs"]
mod utilities;
fn hegel_cases(cases: u64) -> hegel::Settings {
    norn_testkit::hegel_settings(cases)
}
fn ints<T: hegel::generators::Integer>(lo: T, hi: T) -> hegel::generators::IntegerGenerator<T> {
    hegel::generators::integers().min_value(lo).max_value(hi)
}
