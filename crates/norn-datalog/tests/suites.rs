#[cfg(not(target_arch = "wasm32"))]
#[path = "contract.rs"]
mod contract;
#[path = "exec.rs"]
mod exec;
