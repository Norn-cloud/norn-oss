# norn-checker-wasm

JSON-in/JSON-out WebAssembly ABI over the Rust checker. The expression-string `checkExpression` and `evaluateExpression` exports are retired; `checkCoreProgram` and `evaluateCoreProgram` accept typed Core IR and explicit typed inputs. Native and WASM outputs are compared through the [parity fixtures](tests/parity/cases.json). See the [exports](src/wasm.rs), [package build](scripts/build-pkg.sh) and [native/WASM receipt parity fixture](../../docs/authoring/runnable/README.md).
