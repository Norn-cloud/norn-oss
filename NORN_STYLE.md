# NornStyle — Mechanically Enforced Standard

Every item below is enforced by `rustc`, `clippy.toml`, `norn-guard`, `LAWS.toml`, or `size-budgets.toml`. Unenforceable prose is excluded.

## 1. Toolchain, Formatting, and Workspace Lints

- **Toolchain & format:** `RUSTUP_TOOLCHAIN=1.100.0`, `edition = "2024"`, `rustfmt.toml` (`style_edition = "2024"`, `newline_style = "Unix"`), checked by `cargo fmt --all -- --check`.
- **Release profile (`Cargo.toml` `[profile.release]`):** `overflow-checks = true`, `strip = "symbols"`, `lto = "thin"`.
- **`[workspace.lints.rust]`:** `unsafe_code = "forbid"`, `unsafe_op_in_unsafe_fn = "deny"`, `unreachable_pub = "warn"`, `unused_lifetimes = "warn"`, `unused_extern_crates = "warn"`, `rust_2018_idioms = "warn"`.
- **`[workspace.lints.rustdoc]`:** `broken_intra_doc_links`, `private_intra_doc_links`, `bare_urls`, `invalid_rust_codeblocks` (`deny`; CI runs `RUSTDOCFLAGS="-D warnings"`).
- **`[workspace.lints.clippy]` + `lint-pin.json` (`lint-pin`):**
  - Groups: `all`, `pedantic` (CI runs `-D warnings`).
  - Panic/slice/numeric denies: `unwrap_used`, `expect_used`, `panic`, `unwrap_in_result`, `indexing_slicing`, `string_slice`, `as_conversions`, `arithmetic_side_effects`, `fn_to_numeric_cast_any`, `lossy_float_literal`, `float_cmp_const`, `todo`, `unimplemented`, `dbg_macro`, `print_stdout`, `print_stderr`, `mem_forget`.
  - Match/error/ownership denies: `wildcard_enum_match_arm`, `match_wildcard_for_single_variants`, `allow_attributes_without_reason`, `map_err_ignore`, `let_underscore_must_use`, `let_underscore_future`, `await_holding_lock`, `clone_on_ref_ptr`, `redundant_clone`, `unnecessary_to_owned`, `needless_collect`, `or_fun_call`, `format_collect`, `format_push_string`, `inefficient_to_string`, `large_types_passed_by_value`, `needless_pass_by_value`, `large_enum_variant`, `large_futures`, `large_stack_frames`, `large_stack_arrays`, `box_collection`, `vec_box`, `rc_buffer`, `rest_pat_in_fully_bound_structs`, `unneeded_field_pattern`, `empty_drop`, `same_name_method`, `verbose_file_reads`, `suspicious_xor_used_as_pow`.
  - `lint-pin` guarantees workspace and crate-level lint floors only tighten relative to `NORN_CI_BASE`.
- **Determinism & capabilities (`clippy.toml` + `jiff-clock-bans`):**
  - `disallowed-types` (core crates): `std::collections::HashMap`, `std::collections::HashSet` (use `BTreeMap`/`BTreeSet` or `IndexMap`/`IndexSet`).
  - `disallowed-methods`: `std::process::exit`, `std::mem::forget`, `std::env::set_var`, `std::process::Command::new`, `std::time::SystemTime::now`, `jiff::Timestamp::now`, `jiff::Zoned::now`, `jiff::tz::TimeZone::system`, `jiff::tz::TimeZone::try_system`, `jiff::tz::db`.

## 2. Static AST and Workspace Guards (`norn-guard check`)

| Guard / Rule ID | Enforced Rule |
| --- | --- |
| `no-wire-usize` | Forbids `usize`/`isize` fields (direct or nested) on `#[derive(Serialize)]`/`#[derive(Deserialize)]` structs and enums in `norn-ir` and `norn-canonical`. |
| `no-float-money` | Forbids `f32`/`f64` types and casts in monetary modules (`no-float-money-baseline.json`). |
| `raw-json` (`raw-json-bytes`) | Forbids raw `serde_json` byte serialization outside `norn-canonical`; use `canonical_json_of` / `domain_hash_hex`. |
| `perf-antipatterns` | Flags `loop-linear-scan`, `loop-heavy-work`, and `loop-sql` inside loops (`perf-antipattern-baseline.json`). |
| `disclosure-boundary` | Requires sealed `Disclosed` types for `ObjectRecord`, `QueryResult`, and `NumericTrace` at boundary crates (`disclosure-boundary-baseline.json`). |
| `no-stub-boundary-args` | Forbids hardcoded `&[]`, empty collections, or `*::Unknown` passed to verification, grading, or policy boundary calls. |
| `dead-enum-variants` / `production-constructed-variants` | Rejects unreferenced or never-constructed production domain enum variants (`dead-variant-baseline.json`). |
| `non-doc-comments` | Forbids non-doc `//` and `/* */` comments in Rust sources (doc comments and `// norn-guard:` directives only). |
| `loc-cap` / `test-loc` | Caps non-test Rust files at `1,000` LOC (`loc-baseline.json`) and test LOC per package (`test-loc-baseline.json`). |
| `fixture-byte-budget` | Enforces shrink-only total byte ceilings on `crates/*/tests/fixtures` (`size-budgets.toml`). |
| `markdown-budget` | Enforces tracked Markdown allowlist and byte ceilings (`md-doc-baseline.json`). |
| `quality` | Tracks per-crate complexity, length, and ambient-world hotspots (`quality-baseline.json`). |
| `skeleton-dependencies` / `ring0-boundary` / `ring0-io` / `ir-validators` | Enforces `boundary.toml` ring edges, IO-free Ring 0 (`wasm32`), single-owner crates, and zero `validate_*` functions in `norn-ir`. |
| `route-authz-coverage` / `actor-link-read-boundary` / `no-precondition-error-coercion` / `obligations-subtype-writer-match` / `verus-manifest` | Enforces route authz table coverage, actor-link read boundaries, typed precondition errors, obligation writer matching, and Verus manifest hygiene. |
| `tzdb-pin` / `zen-pin` / `zen-provenance` / `ascent-no-clock` / `script-hygiene` / `toml-first` | Pins offline TZif bundles, vendored `zen-expression` (`zen-pin.json`), scripts (`script-allowlist.json`), and TOML-first config (`non-toml-allowlist.toml`). |

## 3. Datalog Architectural and Wiring Laws (`LAWS.toml`)

Evaluated by `norn-guard check --only datalog-laws` via `datafox`; every `*_waived(..)` fact is shrink-only (`baseline-shrink-only`):

- **Graph & reachability:** `crate-acyclic` (`datalog-crate-cycle`), `ring0-isolation` (`datalog-ring-inversion`), `boundary-allowed-norn` (`datalog-undeclared-dep`), `unused-crate-dep` (`datalog-unused-dep`), `engine-crate-live-reachable` (`datalog-unreachable-engine-crate`), `no-shelfware-bypass` (`datalog-shelfware-bypass`).
- **State machines:** `state-machine-no-unreachable` (`datalog-sm-unreachable`), `state-machine-no-deadlock` (`datalog-sm-deadlock`).
- **Boundaries:** `outbox-write-boundary` (`datalog-outbox-write-boundary`), `no-ambient-env` (`datalog-ambient-env`).
- **Wiring & fail-closed:** `extension-slot-consumed` (`datalog-orphan-extension-slot`), `trait-hook-live-override` (`datalog-dead-trait-hook`), `v2-consumer-matrix` (`datalog-v2-consumer-matrix`, 0 waivers), `kernel-record-registry-sync` (`datalog-kernel-record-registry-sync`), `no-silent-policy-degrade` (`datalog-silent-policy-degrade`).

## 4. Behavioral Laws, Size Budgets, and Shrink-Only Baselines

- **Behavioral laws (`LAWS.toml` `[[law]]` + `laws`):** Require live `production_symbol`, enabled test/proof witnesses, `max_escapes = 0` (`assume`/`admit`/`verifier::external_body`), and zero `Policy`/`Authorizer` mocks (including function-local definitions) in `norn-cell-do` witness files.
- **Size budgets (`crates/norn-skeleton-guard/size-budgets.toml` + `norn-guard size-budget`):** Shrink-only byte ceilings for release binaries (`norn`, `norn-cell-rivet`, `norn-guard`), WASM bundles (`norn_checker_wasm_bg.wasm`, `norn_cell_wasm_bg.wasm`), and `crate-test-fixtures` (`crates/*/tests/fixtures`). Removing entries/paths or raising ceilings fails `baseline-shrink-only`.
- **Monotonic baselines (`baseline-shrink-only`):** Compares all baseline files and `LAWS.toml` waivers against `NORN_CI_BASE` (`oss/main`).

## 5. Verification Tiers & `norn-vopr` Roadmap

- **Enforced tiers (`norn-guard report --tests`):** Checked proofs (Verus / `verus-manifest`), exhaustive finite model checking (`norn-mc` / Stateright), DPOR, property tests (Hegel / `proptest`), snapshots (`insta`), and table-driven tests.
- **`norn-vopr` (planned):** Seed-driven deterministic fault-injection runner built on Ring-0 `norn-kernel`'s sans-IO `CellHost` and injected `Clock`, driving storage faults, crash/reopen recovery, timer wakeups, and outbox replay against `LAWS.toml`.
