# norn-checker-wasm

Core integer bounds, literals and typed evaluation results use JSON numbers from −9007199254740991 through 9007199254740991. Larger magnitudes use canonical signed decimal strings within the i64 range. Runtime input values retain their separate numeric contract. Pass the original JSON text to preserve wide integers when calling from JavaScript.

JSON-in/JSON-out WebAssembly ABI over the Rust checker. The expression-string `checkExpression` and `evaluateExpression` exports are retired; `checkCoreProgram` and `evaluateCoreProgram` accept typed Core IR and explicit typed inputs. Native and WASM outputs are compared through the [parity fixtures](tests/parity/cases.json). See the [exports](src/wasm.rs), [package build](scripts/build-pkg.sh) and [native/WASM receipt parity fixture](../../docs/authoring/runnable/README.md).
