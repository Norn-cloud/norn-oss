#![doc = " Minimal compatibility shim for retired v1 SMT translation batches (`norn-api`)."]

use super::Challenge;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Unsat,
    Sat,
    Unknown,
}

#[derive(Debug)]
pub struct Batch {
    pub challenge: Challenge,
    pub queries: Vec<Result<String, String>>,
}

#[must_use]
pub fn classify(output: &str) -> Answer {
    match output.trim() {
        "unsat" => Answer::Unsat,
        "sat" => Answer::Sat,
        _ => Answer::Unknown,
    }
}
