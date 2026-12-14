use super::Budget;

pub(super) const ARTIFACTS: &[Budget] = &[
    Budget {
        name: "norn",
        max_bytes: 220_000_000,
        paths: &["target/release/norn"],
    },
    Budget {
        name: "norn-cell-rivet",
        max_bytes: 120_000_000,
        paths: &[
            "crates/norn-cell-rivet/target/release/norn-cell-rivet",
            "target/rivet/release/norn-cell-rivet",
        ],
    },
    Budget {
        name: "norn_checker_wasm_bg.wasm",
        max_bytes: 20_000_000,
        paths: &[
            "target/moon/wasm/checker/norn_checker_wasm_bg.wasm",
            "target/norn-checker-wasm/pkg/norn_checker_wasm_bg.wasm",
        ],
    },
    Budget {
        name: "norn_cell_wasm_bg.wasm",
        max_bytes: 12_000_000,
        paths: &[
            "target/moon/wasm/cell/norn_cell_wasm_bg.wasm",
            "target/norn-cell-wasm/pkg/norn_cell_wasm_bg.wasm",
        ],
    },
    Budget {
        name: "norn-guard",
        max_bytes: 20_000_000,
        paths: &[
            "crates/norn-skeleton-guard/target/release/norn-guard",
            "crates/norn-skeleton-guard/target/release/norn-gate",
        ],
    },
];

pub(super) const DIRECTORIES: &[Budget] = &[Budget {
    name: "crate-test-fixtures",
    max_bytes: 3_760_000,
    paths: &["crates/*/tests/fixtures"],
}];
