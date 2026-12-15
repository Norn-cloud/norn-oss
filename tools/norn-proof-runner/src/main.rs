//! Retired legacy Quint/Veil proof runner tombstone.
//!
//! Legacy Quint/Veil proof execution has been retired in favor of Spock
//! (`norn-mc`) and Ring-0 Rust provers. This package remains as a minimal
//! tombstone solely so downstream workspace check scripts continue to pass
//! cleanly until the runner target is dropped from `tools/norn-ref/moon.yml`.

const RETIRED_MESSAGE: &str =
    "norn-proof-runner has been retired; use Spock (norn-mc) or Ring-0 Rust provers";

fn run() -> Result<(), &'static str> {
    Err(RETIRED_MESSAGE)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    run().map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::{RETIRED_MESSAGE, run};

    #[test]
    fn retired_runner_refuses_execution() {
        assert_eq!(run(), Err(RETIRED_MESSAGE));
    }
}
