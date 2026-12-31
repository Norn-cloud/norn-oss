[package]
name = "norn"
edition = "v0.13.3"
version = "0.1.0"

[dependencies]
ael = { path = ".gen/ael" }
packs = { path = ".gen/packs" }

[ael]
ignore = ["apps/studio/exact/studio-forma.d.ts", "apps/studio/src/record/record-islands.d.ts", "fixtures/**", "packages/norn-sdk/src/generated/**", "packages/norn-sdk/src/legacy/generated/**", "third_party/**", "tools/norn-ts/fixtures/**"]
