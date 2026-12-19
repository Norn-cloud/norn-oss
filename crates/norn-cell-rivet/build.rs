#![doc = module_path!()]

#[path = "../norn-api/foundation.rs"]
mod foundation;

fn main() -> Result<(), String> {
    foundation::write_bundle("foundation_artifacts.json", Ok)
}
