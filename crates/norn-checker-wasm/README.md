# norn-checker-wasm

Core integer bounds, literals and typed evaluation results use JSON numbers from −9007199254740991 through 9007199254740991. Larger magnitudes use canonical signed decimal strings within the i64 range. Runtime input values retain their separate numeric contract. Pass the original JSON text to preserve wide integers when calling from JavaScript.

JSON-in/JSON-out WebAssembly ABI over the Rust checker. The expression-string `checkExpression` and `evaluateExpression` exports are retired; `checkCoreProgram` and `evaluateCoreProgram` accept typed Core IR and explicit typed inputs. Native and WASM outputs are compared through the [parity fixtures](tests/parity/cases.json). See the [exports](src/wasm.rs), [package build](scripts/build-pkg.ts) and [native/WASM receipt parity fixture](../../docs/authoring/runnable/README.md).

## Review a pack binding

1. Call `checkArtifactSet(artifactsJson, contextJson)` for the provider and consumer releases. After admission, take the exact `artifactId`, `version` and `sha256` for each instance from `receipt.artifactSet.artifacts`. Keep the same scope and installed base throughout the review.
2. Check the composition with its declared instances. A refusal may include `bindingObligations` alongside the receipt. Match the consumer, scope and import alias. Review the required effect against the candidate's capability, subject type, unit, effective date, authority, retry key and compensation. The list is bounded, so use `proposalCount` for the full count.
3. For an explicitly approved import, set `consumer.imports[alias]` to the chosen proposal's `provider` reference and recheck the complete set. Even a single candidate needs review. If a release changes, refresh the pins and review again.

The checker never installs the selection. Only an admitted result can proceed to the host's authorized installation path. The [browser ABI probe](tests/parity/parity.mjs) exercises proposal order, explicit selection and refusal after a unit change.
