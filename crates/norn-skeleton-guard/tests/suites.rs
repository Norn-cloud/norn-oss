//! `norn-skeleton-guard`'s integration tests, built as one test binary.

mod common;

#[path = "lint_pin.rs"]
mod lint_pin;
#[path = "loc_cap.rs"]
mod loc_cap;
#[path = "ratchet.rs"]
mod ratchet;
#[path = "ring0_boundary.rs"]
mod ring0_boundary;
#[path = "skeleton.rs"]
mod skeleton;
#[path = "test_loc.rs"]
mod test_loc;
