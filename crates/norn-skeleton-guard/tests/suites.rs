#![doc = " `norn-skeleton-guard`'s integration tests, built as one test binary."]

mod common;

#[path = "ring0_boundary.rs"]
mod ring0_boundary;
#[path = "skeleton.rs"]
mod skeleton;
