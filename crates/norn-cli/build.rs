#[path = "../norn-api/foundation.rs"]
mod foundation;

fn main() -> Result<(), String> {
    foundation::pack_relocations();
    foundation::write_bundle("foundation_artifacts.json.zst", |bundle| {
        zstd::bulk::compress(&bundle, 19)
            .map_err(|err| format!("compress foundation_artifacts.json: {err}"))
    })
}
